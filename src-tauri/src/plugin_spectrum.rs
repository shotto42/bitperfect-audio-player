use std::{
    collections::VecDeque,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use wasmi::{Memory, Store, StoreLimits, TypedFunc};

use super::{BLOCK_FRAMES, MAX_CHANNELS, PluginFormat, PluginInstance, PluginView};
use crate::media::Format;

pub(super) const SPECTRUM_BINS: usize = 1024;
pub(super) const MAX_AVERAGING: usize = 50;
const MAX_SPECTRUM_BINS: usize = 8192;
const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
const PCM_BUFFERS: usize = 16;
const STOPPED: u64 = u64::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumFormat {
    pub(super) sample_rate: u32,
    pub(super) bit_depth: Option<u32>,
}

impl From<Format> for SpectrumFormat {
    fn from(format: Format) -> Self {
        Self {
            sample_rate: format.rate,
            bit_depth: (!format.floating).then_some(format.depth),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumFrame {
    #[serde(flatten)]
    pub(super) format: SpectrumFormat,
    pub(super) bin_count: usize,
    pub(super) bins: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) channel_bins: Option<String>,
}

impl SpectrumFrame {
    fn encode(format: SpectrumFormat, bin_count: usize, bytes: &[u8]) -> Arc<Self> {
        let (bins, channels) = bytes.split_at(bin_count * size_of::<f32>());
        Arc::new(Self {
            format,
            bin_count,
            bins: STANDARD.encode(bins),
            channel_bins: (!channels.is_empty()).then(|| STANDARD.encode(channels)),
        })
    }
}

struct SpectrumSamples {
    bin_count: usize,
    amplitudes: Vec<f32>,
}

pub(super) type SpectrumPeaks = Arc<Mutex<Option<(String, Arc<SpectrumFrame>)>>>;

#[derive(Default)]
struct SpectrumPeakHold {
    capture: Option<String>,
    maxima: Vec<f32>,
    frame: Option<Arc<SpectrumFrame>>,
}

impl SpectrumPeakHold {
    fn set_capture(&mut self, capture: Option<String>, peaks: &SpectrumPeaks) {
        if self.capture != capture {
            *self = Self {
                capture,
                ..Self::default()
            };
            *peaks.lock().expect("spectrum peaks mutex") = None;
        }
    }

    fn observe(
        &mut self,
        format: SpectrumFormat,
        spectrum: &SpectrumSamples,
        peaks: &SpectrumPeaks,
    ) {
        let Some(capture) = &self.capture else {
            return;
        };
        let new_grid = self.frame.as_ref().is_none_or(|frame| {
            frame.format.sample_rate != format.sample_rate || frame.bin_count != spectrum.bin_count
        });
        if new_grid {
            self.maxima.clear();
            self.maxima.resize(spectrum.amplitudes.len(), 0.0);
        }
        let mut changed = new_grid
            || self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.format != format);
        for (maximum, &amplitude) in self.maxima.iter_mut().zip(&spectrum.amplitudes) {
            let amplitude = valid_amplitude(amplitude);
            if amplitude > *maximum {
                *maximum = amplitude;
                changed = true;
            }
        }
        if changed {
            let bytes: Vec<_> = self
                .maxima
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect();
            let frame = SpectrumFrame::encode(format, spectrum.bin_count, &bytes);
            *peaks.lock().expect("spectrum peaks mutex") = Some((capture.clone(), frame.clone()));
            self.frame = Some(frame);
        }
    }
}

#[derive(Default)]
struct SpectrumAverage {
    window: usize,
    history: VecDeque<SpectrumSamples>,
    sums: Vec<f64>,
}

fn valid_amplitude(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

impl SpectrumAverage {
    fn clear(&mut self) {
        self.history.clear();
        self.sums.clear();
    }

    fn set_window(&mut self, window: usize) {
        self.window = window;
        self.sums.clear();
        if window > 1
            && let Some(latest) = self.history.back()
        {
            self.sums.resize(latest.amplitudes.len(), 0.0);
            for frame in self.history.iter().rev().take(window) {
                for (sum, &amplitude) in self.sums.iter_mut().zip(&frame.amplitudes) {
                    *sum += f64::from(valid_amplitude(amplitude));
                }
            }
        }
    }

    fn push(&mut self, frame: SpectrumSamples) {
        if self
            .history
            .back()
            .is_some_and(|latest| latest.bin_count != frame.bin_count)
        {
            self.clear();
        }
        if self.window > 1 {
            self.sums.resize(frame.amplitudes.len(), 0.0);
            if self.history.len() >= self.window {
                let expired = &self.history[self.history.len() - self.window];
                for (sum, &amplitude) in self.sums.iter_mut().zip(&expired.amplitudes) {
                    *sum -= f64::from(valid_amplitude(amplitude));
                }
            }
            for (sum, &amplitude) in self.sums.iter_mut().zip(&frame.amplitudes) {
                *sum += f64::from(valid_amplitude(amplitude));
            }
        }
        if self.history.len() == MAX_AVERAGING {
            self.history.pop_front();
        }
        self.history.push_back(frame);
    }

    fn frame(&self, format: Format) -> Option<Arc<SpectrumFrame>> {
        let latest = self.history.back()?;
        let count = self.window.min(self.history.len());
        let bytes: Vec<_> = if count > 1 {
            self.sums
                .iter()
                .flat_map(|&sum| ((sum / count as f64) as f32).to_le_bytes())
                .collect()
        } else {
            latest
                .amplitudes
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        Some(SpectrumFrame::encode(
            format.into(),
            latest.bin_count,
            &bytes,
        ))
    }
}

pub(super) struct Spectrum {
    bins: Range<usize>,
    channels: Option<Range<usize>>,
    max_bins: Option<usize>,
    read: TypedFunc<(), i32>,
}

fn spectrum_range(ptr: usize, bytes: usize, memory_size: usize) -> Result<Range<usize>> {
    let end = ptr
        .checked_add(bytes)
        .filter(|&end| end <= memory_size)
        .context("Spectrum buffer must fit in plugin memory")?;
    ensure!(
        ptr.is_multiple_of(4),
        "Spectrum buffer must be four-byte aligned"
    );
    Ok(ptr..end)
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Spectrum {
    pub(super) fn new(
        ptr: usize,
        channels_ptr: Option<usize>,
        max_bins: Option<usize>,
        pcm: Range<usize>,
        memory_size: usize,
        read: TypedFunc<(), i32>,
    ) -> Result<Self> {
        let capacity = max_bins.unwrap_or(SPECTRUM_BINS);
        ensure!(
            (SPECTRUM_BINS..=MAX_SPECTRUM_BINS).contains(&capacity),
            "Invalid spectrum bin capacity"
        );
        let bytes = capacity * size_of::<f32>();
        let bins = spectrum_range(ptr, bytes, memory_size)?;
        ensure!(!overlaps(&bins, &pcm), "Spectrum buffer overlaps PCM");
        let channels = channels_ptr
            .map(|ptr| spectrum_range(ptr, 2 * bytes, memory_size))
            .transpose()?;
        if let Some(channels) = &channels {
            ensure!(
                !overlaps(channels, &pcm) && !overlaps(channels, &bins),
                "Channel spectrum buffer overlaps PCM or spectrum"
            );
        }
        Ok(Self {
            bins,
            channels,
            max_bins,
            read,
        })
    }

    fn read(
        &self,
        store: &mut Store<StoreLimits>,
        memory: Memory,
    ) -> Result<Option<SpectrumSamples>> {
        let fuel = match self.max_bins {
            Some(capacity) if capacity > 4096 => 12_000_000,
            Some(_) => 5_000_000,
            None => 1_000_000,
        };
        store.set_fuel(fuel)?;
        let bin_count = match self.read.call(&mut *store, ())? {
            0 => return Ok(None),
            1 => SPECTRUM_BINS,
            code if self
                .max_bins
                .is_some_and(|max| (2..=max).contains(&(code as usize))) =>
            {
                code as usize
            }
            code => bail!("Plugin spectrum returned error {code}"),
        };
        let bytes = bin_count * size_of::<f32>();
        let data = memory.data(store);
        let channels = self
            .channels
            .as_ref()
            .map(|range| &data[range.start..range.start + 2 * bytes])
            .unwrap_or_default();
        let (bins, _) = data[self.bins.start..self.bins.start + bytes].as_chunks();
        let (channels, _) = channels.as_chunks();
        let amplitudes = bins
            .iter()
            .chain(channels)
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        Ok(Some(SpectrumSamples {
            bin_count,
            amplitudes,
        }))
    }
}

#[derive(Clone, Copy)]
struct Position {
    generation: u64,
    block: u64,
    format: PluginFormat,
}

enum Work {
    Pcm(Position, Vec<i32>),
    Param(usize, f32),
    Averaging(usize),
    PeakHold(Option<String>),
    Reset,
}

struct Update {
    generation: u64,
    spectrum: Option<Arc<SpectrumFrame>>,
    meters: Vec<Option<f32>>,
}

#[derive(Default)]
struct Shared {
    generation: AtomicU64,
    latest: Mutex<Option<Result<Update>>>,
    peaks: SpectrumPeaks,
}

pub(super) struct SpectrumWorker {
    work: Sender<Work>,
    free: Receiver<Vec<i32>>,
    shared: Arc<Shared>,
    block: u64,
    format: Option<PluginFormat>,
}

impl SpectrumWorker {
    pub(super) fn spawn(instance: PluginInstance, view: PluginView) -> Result<Self> {
        let (work, pending) = mpsc::channel();
        let (recycle, free) = mpsc::sync_channel(PCM_BUFFERS);
        for _ in 0..PCM_BUFFERS {
            recycle.send(Vec::with_capacity(BLOCK_FRAMES * MAX_CHANNELS))?;
        }
        let shared = Arc::new(Shared::default());
        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("bitstream-spectrum".into())
            .spawn(move || {
                if let Err(error) = analyze(instance, view, pending, recycle, &worker_shared) {
                    *worker_shared.latest.lock().expect("spectrum update mutex") = Some(Err(error));
                }
            })
            .context("Could not start spectrum analyzer")?;
        Ok(Self {
            work,
            free,
            shared,
            block: 0,
            format: None,
        })
    }

    pub(super) fn reset(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        self.format = None;
        let _ = self.work.send(Work::Reset);
    }

    pub(super) fn capture(&mut self, input: &[i32], format: PluginFormat, view: &mut PluginView) {
        if input.is_empty() {
            return;
        }
        if self.format.is_some_and(|last| last != format) {
            self.reset();
            view.clear_measurements();
        }
        self.format = Some(format);
        self.block = self.block.wrapping_add(1);
        // The pool bounds all PCM in flight. If analysis falls behind, the
        // audio worker skips that block and the analyzer sees a sequence gap.
        if let Ok(mut buffer) = self.free.try_recv() {
            buffer.clear();
            buffer.extend_from_slice(input);
            let position = Position {
                generation: self.shared.generation.load(Ordering::Relaxed),
                block: self.block,
                format,
            };
            let _ = self.work.send(Work::Pcm(position, buffer));
        }
    }

    pub(super) fn set_param(&self, index: usize, value: f32) -> Result<()> {
        self.work
            .send(Work::Param(index, value))
            .context("Spectrum analyzer stopped")
    }

    pub(super) fn set_averaging(&self, frames: usize) -> Result<()> {
        self.work
            .send(Work::Averaging(frames))
            .context("Spectrum analyzer stopped")
    }

    pub(super) fn set_peak_hold(&self, capture: Option<String>) -> Result<()> {
        self.work
            .send(Work::PeakHold(capture))
            .context("Spectrum analyzer stopped")
    }

    pub(super) fn peaks(&self) -> SpectrumPeaks {
        self.shared.peaks.clone()
    }

    pub(super) fn publish(&self, view: &mut PluginView) -> Result<()> {
        // A window can keep its previous frame while a newer one is published.
        let update = self
            .shared
            .latest
            .try_lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(update) = update {
            let update = update?;
            if update.generation == self.shared.generation.load(Ordering::Relaxed) {
                view.spectrum_data = update.spectrum;
                for (meter, reading) in view.meters.iter_mut().zip(update.meters) {
                    meter.value = reading;
                }
            }
        }
        Ok(())
    }
}

impl Drop for SpectrumWorker {
    fn drop(&mut self) {
        self.shared.generation.store(STOPPED, Ordering::Relaxed);
    }
}

fn analyze(
    mut instance: PluginInstance,
    mut view: PluginView,
    pending: Receiver<Work>,
    recycle: SyncSender<Vec<i32>>,
    shared: &Shared,
) -> Result<()> {
    let mut previous: Option<Position> = None;
    let mut dirty = false;
    let mut next_update = Instant::now() + UPDATE_INTERVAL;
    let mut output = Vec::new();
    let mut average = SpectrumAverage::default();
    let mut peak_hold = SpectrumPeakHold::default();
    loop {
        if shared.generation.load(Ordering::Relaxed) == STOPPED {
            return Ok(());
        }
        let work = if dirty {
            let now = Instant::now();
            let delay = next_update.saturating_duration_since(now);
            if delay.is_zero() {
                // Keep the cadence through short delays and skip missed intervals.
                next_update += UPDATE_INTERVAL;
                if next_update <= now {
                    next_update = now + UPDATE_INTERVAL;
                }
                if let Some(position) = previous
                    .filter(|last| last.generation == shared.generation.load(Ordering::Relaxed))
                {
                    let spectrum = instance
                        .spectrum
                        .as_ref()
                        .expect("spectrum exports validated");
                    if let Some(frame) = spectrum.read(&mut instance.store, instance.memory)? {
                        peak_hold.observe(position.format.source.into(), &frame, &shared.peaks);
                        average.push(frame);
                        view.spectrum_data = average.frame(position.format.source);
                    }
                    publish(&view, position, shared);
                }
                dirty = false;
                continue;
            }
            match pending.recv_timeout(delay) {
                Ok(work) => work,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        } else {
            let Ok(work) = pending.recv() else {
                return Ok(());
            };
            work
        };
        match work {
            Work::Param(index, value) => {
                instance.set_param(index, value)?;
                if instance
                    .spectrum
                    .as_ref()
                    .is_some_and(|spectrum| spectrum.max_bins.is_some())
                {
                    average.clear();
                    view.spectrum_data = None;
                    dirty |= previous.is_some();
                }
            }
            Work::Averaging(frames) => {
                average.set_window(frames);
                if let Some(position) = previous
                    .filter(|last| last.generation == shared.generation.load(Ordering::Relaxed))
                {
                    view.spectrum_data = average.frame(position.format.source);
                    publish(&view, position, shared);
                }
            }
            Work::PeakHold(capture) => peak_hold.set_capture(capture, &shared.peaks),
            Work::Reset => {
                instance.reset()?;
                average.clear();
                view.clear_measurements();
                previous = None;
                dirty = false;
            }
            Work::Pcm(position, buffer) => {
                if position.generation == shared.generation.load(Ordering::Relaxed) {
                    if previous.is_some_and(|last| last.block.wrapping_add(1) != position.block) {
                        instance.reset()?;
                        average.clear();
                        view.clear_measurements();
                    }
                    instance.run(&buffer, position.format.pcm, &mut output, &mut view)?;
                    previous = Some(position);
                    dirty = true;
                }
                if recycle.try_send(buffer).is_err() {
                    return Ok(());
                }
            }
        }
    }
}

fn publish(view: &PluginView, position: Position, shared: &Shared) {
    *shared.latest.lock().expect("spectrum update mutex") = Some(Ok(Update {
        generation: position.generation,
        spectrum: view.spectrum_data.clone(),
        meters: view.meters.iter().map(|meter| meter.value).collect(),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::PluginDefinition;

    #[test]
    fn spectrum_average_uses_the_most_recent_frames_for_each_bin_and_channel() {
        let format = Format {
            rate: 48_000,
            channels: 2,
            mask: 3,
            depth: 24,
            floating: false,
        };
        let mut average = SpectrumAverage::default();
        let samples = |value| SpectrumSamples {
            bin_count: 2,
            amplitudes: vec![value, value * 2.0, value * 3.0, 0.0, 0.0, value * 4.0],
        };
        let assert_frame = |average: &SpectrumAverage, expected: f32| {
            let frame = average.frame(format).unwrap();
            let decode = |bins: &str| {
                let bytes = STANDARD.decode(bins).unwrap();
                bytes
                    .as_chunks()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes)
                    .collect::<Vec<_>>()
            };
            assert_eq!(decode(&frame.bins), [expected, expected * 2.0]);
            assert_eq!(
                decode(frame.channel_bins.as_deref().unwrap()),
                [expected * 3.0, 0.0, 0.0, expected * 4.0]
            );
        };

        average.set_window(50);
        average.push(samples(1.0));
        assert_frame(&average, 1.0);
        average.push(samples(2.0));
        assert_frame(&average, 1.5);
        for value in 3..=52 {
            average.push(samples(value as f32));
        }
        assert_frame(&average, 27.5); // Frames 3 through 52.
        average.set_window(2);
        average.push(samples(52.0));
        assert_frame(&average, 52.0); // Identical consecutive spectra both count.
        average.set_window(0);
        average.push(samples(100.0));
        assert_frame(&average, 100.0);
        average.set_window(3);
        assert_frame(&average, 68.0);

        average.push(SpectrumSamples {
            bin_count: 3,
            amplitudes: vec![0.25, 0.5, 0.75],
        });
        assert_eq!(average.history.len(), 1);
        assert_eq!(average.sums, [0.25, 0.5, 0.75]);
        average.clear();
        assert!(average.frame(format).is_none());
        average.push(samples(6.0));
        average.push(samples(8.0));
        assert_frame(&average, 7.0);
    }

    #[test]
    fn peak_hold_keeps_independent_bin_maxima_and_clears_on_a_new_capture() {
        let format = SpectrumFormat {
            sample_rate: 48_000,
            bit_depth: Some(24),
        };
        let peaks = SpectrumPeaks::default();
        let mut hold = SpectrumPeakHold::default();
        let first = SpectrumSamples {
            bin_count: 2,
            amplitudes: vec![0.5, 0.1, 0.7, 0.2, 0.3, 0.4],
        };
        let next = SpectrumSamples {
            bin_count: 2,
            amplitudes: vec![0.2, 0.6, 0.5, 0.8, f32::NAN, 0.0],
        };

        hold.observe(format, &first, &peaks);
        assert!(peaks.lock().unwrap().is_none());
        hold.set_capture(Some("first".into()), &peaks);
        hold.observe(format, &first, &peaks);
        hold.observe(format, &next, &peaks);
        assert_eq!(hold.maxima, [0.5, 0.6, 0.7, 0.8, 0.3, 0.4]);
        let held = peaks.lock().unwrap().clone().unwrap();
        hold.observe(format, &first, &peaks);
        assert!(Arc::ptr_eq(
            &held.1,
            &peaks.lock().unwrap().as_ref().unwrap().1
        ));

        hold.set_capture(None, &peaks);
        hold.set_capture(Some("second".into()), &peaks);
        assert!(peaks.lock().unwrap().is_none());
        hold.observe(format, &next, &peaks);
        assert_eq!(hold.maxima, [0.2, 0.6, 0.5, 0.8, 0.0, 0.0]);

        hold.observe(
            SpectrumFormat {
                sample_rate: 96_000,
                ..format
            },
            &first,
            &peaks,
        );
        assert_eq!(hold.maxima, first.amplitudes);
    }

    #[test]
    fn stalled_spectrum_worker_drops_pcm_and_ignores_stale_frames() {
        let mut view = PluginDefinition::from_bytes(
            &wat::parse_str(include_str!("../../plugins/fft.wat")).unwrap(),
            "fft",
        )
        .unwrap()
        .view;
        let (work, pending) = mpsc::channel();
        let (recycle, free) = mpsc::sync_channel(1);
        recycle.send(Vec::with_capacity(BLOCK_FRAMES)).unwrap();
        let mut worker = SpectrumWorker {
            work,
            free,
            shared: Arc::new(Shared::default()),
            block: 0,
            format: None,
        };
        let format = Format {
            rate: 192_000,
            channels: 1,
            mask: 1,
            depth: 24,
            floating: false,
        };
        for sample in [11, 12] {
            worker.capture(&[sample], format.into(), &mut view);
        }
        let Work::Pcm(first, buffer) = pending.try_recv().unwrap() else {
            panic!("expected a PCM block");
        };
        assert_eq!(buffer, [11]);
        assert!(pending.try_recv().is_err());
        recycle.send(buffer).unwrap();
        worker.capture(&[13], format.into(), &mut view);
        let Work::Pcm(after_gap, buffer) = pending.try_recv().unwrap() else {
            panic!("expected another PCM block");
        };
        assert_eq!(after_gap.block, first.block + 2);
        assert_eq!(buffer, [13]);

        worker.reset();
        assert!(matches!(pending.try_recv(), Ok(Work::Reset)));
        *worker.shared.latest.lock().unwrap() = Some(Ok(Update {
            generation: after_gap.generation,
            spectrum: Some(Arc::new(SpectrumFrame {
                format: format.into(),
                bin_count: SPECTRUM_BINS,
                bins: String::new(),
                channel_bins: None,
            })),
            meters: Vec::new(),
        }));
        worker.publish(&mut view).unwrap();
        assert!(view.spectrum_data.is_none());
    }
}
