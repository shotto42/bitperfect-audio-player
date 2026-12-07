use std::{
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

use super::{BLOCK_FRAMES, MAX_CHANNELS, PluginInstance, PluginView};
use crate::media::Format;

pub(super) const SPECTRUM_BINS: usize = 1024;
const MAX_SPECTRUM_BINS: usize = 4096;
const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
const HIGH_RESOLUTION_INTERVAL: Duration = Duration::from_millis(100);
const PCM_BUFFERS: usize = 16;
const STOPPED: u64 = u64::MAX;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumFrame {
    pub(super) sample_rate: u32,
    pub(super) bit_depth: Option<u32>,
    pub(super) bin_count: usize,
    pub(super) bins: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) channel_bins: Option<String>,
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
        format: Format,
    ) -> Result<Option<Arc<SpectrumFrame>>> {
        let fuel = if self.max_bins.is_some() {
            5_000_000
        } else {
            1_000_000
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
        Ok(Some(Arc::new(SpectrumFrame {
            sample_rate: format.rate,
            bit_depth: (!format.floating).then_some(format.depth),
            bin_count,
            bins: STANDARD.encode(&data[self.bins.start..self.bins.start + bytes]),
            channel_bins: self
                .channels
                .as_ref()
                .map(|range| STANDARD.encode(&data[range.start..range.start + 2 * bytes])),
        })))
    }
}

#[derive(Clone, Copy)]
struct Position {
    generation: u64,
    block: u64,
    format: Format,
}

enum Work {
    Pcm(Position, Vec<i32>),
    Param(usize, f32),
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
}

pub(super) struct SpectrumWorker {
    work: Sender<Work>,
    free: Receiver<Vec<i32>>,
    shared: Arc<Shared>,
    block: u64,
    format: Option<Format>,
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

    pub(super) fn capture(&mut self, input: &[i32], format: Format, view: &mut PluginView) {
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
    loop {
        if shared.generation.load(Ordering::Relaxed) == STOPPED {
            return Ok(());
        }
        let work = if dirty {
            let delay = next_update.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                if let Some(position) = previous
                    .filter(|last| last.generation == shared.generation.load(Ordering::Relaxed))
                {
                    publish(&mut instance, &mut view, position, shared)?;
                }
                dirty = false;
                let interval = match &view.spectrum_data {
                    Some(frame) if frame.bin_count > SPECTRUM_BINS => HIGH_RESOLUTION_INTERVAL,
                    _ => UPDATE_INTERVAL,
                };
                next_update = Instant::now() + interval;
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
                    view.spectrum_data = None;
                    dirty |= previous.is_some();
                }
            }
            Work::Reset => {
                instance.reset()?;
                view.clear_measurements();
                previous = None;
                dirty = false;
            }
            Work::Pcm(position, buffer) => {
                if position.generation == shared.generation.load(Ordering::Relaxed) {
                    if previous.is_some_and(|last| last.block.wrapping_add(1) != position.block) {
                        instance.reset()?;
                        view.clear_measurements();
                    }
                    instance.run(&buffer, position.format, &mut output, &mut view)?;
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

fn publish(
    instance: &mut PluginInstance,
    view: &mut PluginView,
    position: Position,
    shared: &Shared,
) -> Result<()> {
    let spectrum = instance
        .spectrum
        .as_ref()
        .expect("spectrum exports validated");
    if let Some(frame) = spectrum.read(&mut instance.store, instance.memory, position.format)? {
        view.spectrum_data = Some(frame);
    }
    *shared.latest.lock().expect("spectrum update mutex") = Some(Ok(Update {
        generation: position.generation,
        spectrum: view.spectrum_data.clone(),
        meters: view.meters.iter().map(|meter| meter.value).collect(),
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::PluginDefinition;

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
            worker.capture(&[sample], format, &mut view);
        }
        let Work::Pcm(first, buffer) = pending.try_recv().unwrap() else {
            panic!("expected a PCM block");
        };
        assert_eq!(buffer, [11]);
        assert!(pending.try_recv().is_err());
        recycle.send(buffer).unwrap();
        worker.capture(&[13], format, &mut view);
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
                sample_rate: format.rate,
                bit_depth: Some(format.depth),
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
