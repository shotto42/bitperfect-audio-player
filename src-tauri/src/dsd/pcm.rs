use anyhow::Result;
use dsd_pcm::{Decimator, Filter, Quantizer};
use rubato::{Fft, FixedSync, Resampler, audioadapter_buffers::direct::InterleavedSlice};
use serde::Deserialize;

use super::{PCM_DEPTH, frames_at_rate};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PcmRate {
    #[serde(rename = "44100")]
    Hz44100,
    #[serde(rename = "48000")]
    Hz48000,
    #[serde(rename = "88200")]
    Hz88200,
    #[default]
    #[serde(rename = "96000", alias = "auto")]
    Hz96000,
    #[serde(rename = "176400")]
    Hz176400,
    #[serde(rename = "192000")]
    Hz192000,
}

impl PcmRate {
    fn rates(self, dsd_rate: u32) -> (u32, u32) {
        let family = if dsd_rate.is_multiple_of(44_100) {
            44_100
        } else {
            48_000
        };
        let target = match self {
            Self::Hz44100 => 44_100,
            Self::Hz48000 => 48_000,
            Self::Hz88200 => 88_200,
            Self::Hz96000 => 96_000,
            Self::Hz176400 => 176_400,
            Self::Hz192000 => 192_000,
        };
        // Decimate at the requested tier in the source family before resampling.
        let factor = if target >= 176_400 {
            4
        } else if target >= 88_200 {
            2
        } else {
            1
        };
        (family * factor, target)
    }
}

pub(super) struct Pcm {
    decimator: Decimator,
    resampler: Option<RateConverter>,
    quantizer: Quantizer,
    decoded: Vec<f64>,
    converted: Vec<f64>,
    pub rate: u32,
}

impl Pcm {
    pub fn new(
        dsd_rate: u32,
        dsd_samples: u64,
        channels: usize,
        selection: PcmRate,
    ) -> Result<Self> {
        let (intermediate, rate) = selection.rates(dsd_rate);
        let decimator = Decimator::with_max_output_rate(dsd_rate, channels, intermediate)?
            .with_filter(Filter::Audio);
        let input_rate = decimator.output_rate();
        let resampler = if rate == input_rate {
            None
        } else {
            Some(RateConverter::new(
                input_rate,
                rate,
                channels,
                frames_at_rate(dsd_samples, dsd_rate, rate),
            )?)
        };
        Ok(Self {
            decimator,
            resampler,
            quantizer: Quantizer::new(PCM_DEPTH)?,
            decoded: Vec::new(),
            converted: Vec::new(),
            rate,
        })
    }

    pub fn bytes_per_frame(&self) -> u64 {
        u64::from(self.decimator.factor() / 8)
    }

    pub fn seek(&mut self, target: u64, frames: u64) -> (u64, u64) {
        self.decimator.reset();
        let preroll = 2 * self.decimator.latency() as u64;
        if let Some(resampler) = &mut self.resampler {
            let preroll = frames_at_rate(preroll, self.decimator.output_rate(), self.rate);
            return resampler.seek(target, frames, preroll);
        }
        let first = target.saturating_sub(preroll);
        (first, first)
    }

    pub fn convert(&mut self, bytes: &[u8], finished: bool, words: &mut Vec<i32>) -> Result<()> {
        self.decoded.clear();
        self.decimator
            .process_interleaved(bytes, &mut self.decoded)?;
        if finished {
            self.decimator.finish(&mut self.decoded);
        }
        let samples = if let Some(resampler) = &mut self.resampler {
            resampler.process(&self.decoded, finished, &mut self.converted)?;
            &self.converted
        } else {
            &self.decoded
        };
        self.quantizer.quantize(samples, words);
        words.iter_mut().for_each(|word| *word <<= 32 - PCM_DEPTH);
        Ok(())
    }
}

struct RateConverter {
    resampler: Fft<f64>,
    input: Vec<f64>,
    output: Vec<f64>,
    channels: usize,
    input_frames: usize,
    output_frames: usize,
    delay: usize,
    remaining: u64,
}

impl RateConverter {
    fn new(input_rate: u32, output_rate: u32, channels: usize, frames: u64) -> Result<Self> {
        let resampler = Fft::new(
            input_rate as usize,
            output_rate as usize,
            512,
            channels,
            FixedSync::Both,
        )?;
        let input_frames = resampler.input_frames_next();
        let output_frames = resampler.output_frames_next();
        let delay = resampler.output_delay();
        Ok(Self {
            resampler,
            input: Vec::with_capacity(input_frames * channels),
            output: vec![0.0; output_frames * channels],
            channels,
            input_frames,
            output_frames,
            delay,
            remaining: frames,
        })
    }

    fn seek(&mut self, target: u64, frames: u64, preroll: u64) -> (u64, u64) {
        let output_stride = self.output_frames as u64;
        // Align both clocks to the same exact rational boundary used when playing from zero.
        let chunk = target.saturating_sub(preroll + output_stride) / output_stride;
        let first = chunk * output_stride;
        self.resampler.reset();
        self.input.clear();
        self.delay = self.resampler.output_delay();
        self.remaining = frames - first;
        (first, chunk * self.input_frames as u64)
    }

    fn process(
        &mut self,
        mut samples: &[f64],
        finished: bool,
        converted: &mut Vec<f64>,
    ) -> Result<()> {
        converted.clear();
        let input_len = self.input_frames * self.channels;
        while !samples.is_empty() {
            let count = (input_len - self.input.len()).min(samples.len());
            let (next, rest) = samples.split_at(count);
            self.input.extend_from_slice(next);
            samples = rest;
            if self.input.len() == input_len {
                self.process_chunk(converted)?;
            }
        }
        if finished {
            // Pad the partial input block and flush the filter, keeping only audio-duration frames.
            while self.remaining > 0 {
                self.input.resize(input_len, 0.0);
                self.process_chunk(converted)?;
            }
        }
        Ok(())
    }

    fn process_chunk(&mut self, converted: &mut Vec<f64>) -> Result<()> {
        let input = InterleavedSlice::new(&self.input, self.channels, self.input_frames)?;
        let mut output =
            InterleavedSlice::new_mut(&mut self.output, self.channels, self.output_frames)?;
        let (_, produced) = self
            .resampler
            .process_into_buffer(&input, &mut output, None)?;
        self.input.clear();
        let skip = self.delay.min(produced);
        self.delay -= skip;
        let count = ((produced - skip) as u64).min(self.remaining) as usize;
        converted
            .extend_from_slice(&self.output[skip * self.channels..(skip + count) * self.channels]);
        self.remaining -= count as u64;
        Ok(())
    }
}
