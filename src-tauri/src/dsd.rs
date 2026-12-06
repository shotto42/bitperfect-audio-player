use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use dsd_dst::Decoder;
use dsd_file::{Container, DSD_SILENCE, DsdReader, dff::DST_FRAMES_PER_SECOND, dsf::DATA_OFFSET};
use dsd_pcm::dop::{DopPacker, MARKERS};
use serde::{Deserialize, Serialize};

use crate::media::{Block, Format};

mod pcm;
use pcm::Pcm;
pub use pcm::PcmRate;

const PCM_DEPTH: u32 = 24;
const MAX_ID3_BYTES: u64 = 16 * 1024 * 1024;
const READ_BYTES_PER_CHANNEL: u64 = 4096;

fn frames_at_rate(samples: u64, input_rate: u32, output_rate: u32) -> u64 {
    (u128::from(samples) * u128::from(output_rate)).div_ceil(u128::from(input_rate)) as u64
}

// Give the receiver valid DoP markers while it acquires lock before the first
// audio frame. An even number of frames preserves the packer's starting phase.
pub fn dop_lead_in(format: Format) -> Vec<i32> {
    let pairs = format.rate.div_ceil(100) as usize;
    let channels = format.channels as usize;
    let mut silence = Vec::with_capacity(pairs * 2 * channels);
    for _ in 0..pairs {
        for marker in MARKERS {
            let word = i32::from_be_bytes([marker, DSD_SILENCE, DSD_SILENCE, 0]);
            silence.extend(std::iter::repeat_n(word, channels));
        }
    }
    silence
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Pcm,
    Dop,
    Native,
}

impl Mode {
    pub fn bypasses_plugins(self) -> bool {
        self != Self::Pcm
    }
}

pub fn is_dsd(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dsf") || ext.eq_ignore_ascii_case("dff"))
}

pub struct DsdFile {
    reader: BufReader<File>,
    container: Container,
    pub rate: u32,
    pub samples: u64,
    pub channels: usize,
    mask: u32,
    reorder: Option<Vec<usize>>,
}

impl DsdFile {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
        let info = file.metadata()?;
        ensure!(info.is_file(), "Select an audio file");
        let mut reader = BufReader::new(file);
        let header = DsdReader::new(&mut reader).context("Could not read the DSD container")?;
        let container = *header.container();
        let (rate, channels) = (header.sample_rate(), header.channels());
        ensure!(
            [44_100, 48_000].iter().any(|base| {
                rate.is_multiple_of(*base) && matches!(rate / base, 64 | 128 | 256 | 512 | 1024)
            }),
            "Unsupported DSD sample rate ({rate} Hz)"
        );
        let (samples, mask, reorder) = match container {
            Container::Dsf(header) => {
                let block = u64::from(header.block_size);
                let payload = header
                    .payload_bytes_per_channel()
                    .div_ceil(block)
                    .checked_mul(block * channels as u64);
                ensure!(
                    block.is_multiple_of(2)
                        && payload.is_some_and(|size| size <= header.data_size)
                        && header.data_size <= info.len() - DATA_OFFSET,
                    "Invalid or truncated DSF audio data"
                );
                reader.seek(SeekFrom::Start(48))?;
                let mut layout = [0; 4];
                reader.read_exact(&mut layout)?;
                let mask = match (u32::from_le_bytes(layout), channels) {
                    (1, 1) => 0x04, // Center
                    (2, 2) => 0x03, // Left, right
                    (3, 3) => 0x07, // Left, right, center
                    (4, 4) => 0x33, // Quad
                    (5, 4) => 0x0f, // Front three with LFE
                    (6, 5) => 0x37, // 5.0
                    (7, 6) => 0x3f, // 5.1
                    _ => default_mask(channels),
                };
                (header.sample_count, mask, None)
            }
            Container::Dff(header) => {
                ensure!(
                    header.data_size <= info.len().saturating_sub(header.data_offset)
                        && header
                            .dst_frames
                            .is_none_or(|frames| u64::from(frames) <= header.data_size / 12),
                    "Invalid or truncated DFF audio data"
                );
                let samples = if header.dst_frames.is_some() {
                    header.sample_count()
                } else {
                    (header.data_size / channels as u64)
                        .checked_mul(8)
                        .context("DFF sample count is too large")?
                };
                let (mask, reorder) =
                    dff_channel_layout(&mut reader, header.data_offset, channels)?;
                (samples, mask, reorder)
            }
        };
        ensure!(samples > 0, "This track contains no audio samples");
        Ok(Self {
            reader,
            container,
            rate,
            samples,
            channels,
            mask,
            reorder,
        })
    }

    pub fn format(&self, rate: u32) -> Format {
        Format {
            rate,
            channels: self.channels as u32,
            mask: self.mask,
            depth: PCM_DEPTH,
            floating: false,
        }
    }

    pub fn native_format(&self) -> Format {
        Format {
            depth: 1,
            ..self.format(self.rate / 8)
        }
    }

    pub fn id3(&mut self) -> Result<Option<Vec<u8>>> {
        match self.container {
            Container::Dsf(header) if header.metadata_offset != 0 => {
                self.reader.seek(SeekFrom::Start(header.metadata_offset))?;
                let mut tag = Vec::new();
                (&mut self.reader)
                    .take(MAX_ID3_BYTES)
                    .read_to_end(&mut tag)?;
                Ok(Some(tag))
            }
            Container::Dsf(_) => Ok(None),
            Container::Dff(_) => Ok(dsd_file::dff::find_id3(&mut self.reader, MAX_ID3_BYTES)?),
        }
    }
}

fn default_mask(channels: usize) -> u32 {
    [0x04, 0x03, 0x07, 0x33, 0x37, 0x3f][channels - 1]
}

struct Chunk {
    id: [u8; 4],
    size: u64,
    body: u64,
    next: u64,
}

impl Chunk {
    fn read(reader: &mut BufReader<File>, at: u64, limit: u64) -> Result<Self> {
        ensure!(
            limit.saturating_sub(at) >= 12,
            "Incomplete DFF chunk header"
        );
        reader.seek(SeekFrom::Start(at))?;
        let mut id = [0; 4];
        let mut size = [0; 8];
        reader.read_exact(&mut id)?;
        reader.read_exact(&mut size)?;
        let size = u64::from_be_bytes(size);
        let body = at + 12;
        ensure!(size <= limit - body, "Incomplete DFF chunk");
        Ok(Self {
            id,
            size,
            body,
            next: body + size + size % 2,
        })
    }
}

fn dff_channel_layout(
    reader: &mut BufReader<File>,
    end: u64,
    channels: usize,
) -> Result<(u32, Option<Vec<usize>>)> {
    let mut at = 16; // FRM8 header and DSD form type
    while at < end {
        let chunk = Chunk::read(reader, at, end)?;
        at = chunk.next;
        if matches!(&chunk.id, b"DSD " | b"DST ") {
            break;
        }
        if &chunk.id != b"PROP" {
            continue;
        }
        let limit = chunk.body + chunk.size;
        let mut property = chunk.body + 4; // SND property type
        while property < limit {
            let chunk = Chunk::read(reader, property, limit)?;
            property = chunk.next;
            if &chunk.id != b"CHNL" || chunk.size < 2 + 4 * channels as u64 {
                continue;
            }
            reader.seek(SeekFrom::Start(chunk.body + 2))?;
            let mut speakers = Vec::with_capacity(channels);
            for index in 0..channels {
                let mut id = [0; 4];
                reader.read_exact(&mut id)?;
                let bit = match &id {
                    b"SLFT" | b"MLFT" => 0x01,
                    b"SRGT" | b"MRGT" => 0x02,
                    b"C   " => 0x04,
                    b"LFE " => 0x08,
                    b"LS  " => 0x10,
                    b"RS  " => 0x20,
                    _ => return Ok((default_mask(channels), None)),
                };
                speakers.push((bit, index));
            }
            let mask = speakers.iter().fold(0u32, |mask, (bit, _)| mask | bit);
            ensure!(
                mask.count_ones() as usize == channels,
                "Duplicate DFF speaker IDs"
            );
            speakers.sort_unstable();
            let order: Vec<_> = speakers.into_iter().map(|(_, index)| index).collect();
            let reorder = order.iter().copied().ne(0..channels).then_some(order);
            return Ok((mask, reorder));
        }
        break;
    }
    Ok((default_mask(channels), None))
}

struct DstStream {
    decoder: Decoder,
    frame: u64,
    at: u64,
    compressed: Vec<u8>,
    decoded: Vec<u8>,
}

impl DstStream {
    fn new(file: &DsdFile) -> Result<Option<Self>> {
        let Container::Dff(header) = file.container else {
            return Ok(None);
        };
        if header.dst_frames.is_none() {
            return Ok(None);
        }
        let decoder = Decoder::new(file.rate, file.channels)?;
        let decoded = vec![0; decoder.frame_bytes()];
        Ok(Some(Self {
            decoder,
            frame: 0,
            at: header.data_offset,
            compressed: Vec::new(),
            decoded,
        }))
    }

    fn read(&mut self, file: &mut DsdFile, first: u64, bytes: &mut Vec<u8>) -> Result<usize> {
        let Container::Dff(header) = file.container else {
            unreachable!()
        };
        let stride = u64::from(file.rate / DST_FRAMES_PER_SECOND / 8);
        let wanted = first / stride;
        if wanted < self.frame {
            self.frame = 0;
            self.at = header.data_offset;
        }
        loop {
            let chunk = Chunk::read(
                &mut file.reader,
                self.at,
                header.data_offset + header.data_size,
            )
            .context("Could not read the DST frame")?;
            self.at = chunk.next;
            if &chunk.id != b"DSTF" {
                continue;
            }
            let frame = self.frame;
            self.frame += 1;
            if frame != wanted {
                continue;
            }
            ensure!(
                chunk.size <= (2 * self.decoded.len() + 64) as u64,
                "DST frame is larger than its audio format permits"
            );
            self.compressed.resize(chunk.size as usize, 0);
            file.reader.read_exact(&mut self.compressed)?;
            self.decoder.decode(&self.compressed, &mut self.decoded)?;
            let offset = (first % stride) as usize * file.channels;
            bytes.extend_from_slice(&self.decoded[offset..]);
            return Ok(bytes.len() / file.channels);
        }
    }
}

enum Signal {
    Pcm(Box<Pcm>),
    Dop { packer: DopPacker, words: Vec<u32> },
    Native,
}

pub struct Source {
    file: DsdFile,
    dst: Option<DstStream>,
    signal: Signal,
    pub format: Format,
    frame_bytes: u64,
    byte: u64,
    bytes: Vec<u8>,
    planar: Vec<u8>,
    finished: bool,
}

impl Source {
    pub fn new(file: DsdFile, mode: Mode, pcm_rate: PcmRate) -> Result<Self> {
        let (signal, rate, frame_bytes) = match mode {
            Mode::Pcm => {
                let pcm = Pcm::new(file.rate, file.samples, file.channels, pcm_rate)?;
                let (rate, frame_bytes) = (pcm.rate, pcm.bytes_per_frame());
                (Signal::Pcm(Box::new(pcm)), rate, frame_bytes)
            }
            Mode::Dop => (
                Signal::Dop {
                    packer: DopPacker::new(file.channels)?,
                    words: Vec::new(),
                },
                file.rate / 16,
                2,
            ),
            Mode::Native => (Signal::Native, file.rate / 8, 1),
        };
        let format = if mode == Mode::Native {
            file.native_format()
        } else {
            file.format(rate)
        };
        let dst = DstStream::new(&file)?;
        Ok(Self {
            file,
            dst,
            signal,
            format,
            frame_bytes,
            byte: 0,
            bytes: Vec::new(),
            planar: Vec::new(),
            finished: false,
        })
    }

    pub fn frames(&self) -> u64 {
        frames_at_rate(self.file.samples, self.file.rate, self.format.rate)
    }

    // Prime the conversion filters with preceding audio when resuming or seeking.
    pub fn seek(&mut self, target: u64) -> u64 {
        let frames = self.frames();
        let target = target.min(frames);
        let (first, input) = match &mut self.signal {
            Signal::Pcm(pcm) => pcm.seek(target, frames),
            Signal::Dop { packer, .. } => {
                packer.reset();
                (target, target)
            }
            Signal::Native => (target, target),
        };
        self.byte = input * self.frame_bytes;
        self.finished = false;
        first
    }

    pub fn next(&mut self, block: &mut Block) -> Result<Option<Format>> {
        block.0.clear();
        while !self.finished && block.0.is_empty() {
            self.read_bytes()?;
            match &mut self.signal {
                Signal::Pcm(pcm) => pcm.convert(&self.bytes, self.finished, &mut block.0)?,
                Signal::Dop { packer, words } => {
                    words.clear();
                    packer.pack_interleaved(&self.bytes, words)?;
                    block.0.extend(words.iter().map(|word| (word << 8) as i32));
                }
                Signal::Native => {
                    block
                        .0
                        .extend(self.bytes.iter().map(|&byte| i32::from(byte) << 24));
                }
            }
        }
        Ok((!block.0.is_empty()).then_some(self.format))
    }

    fn read_bytes(&mut self) -> Result<()> {
        let channels = self.file.channels;
        let total = self.file.samples.div_ceil(8);
        self.bytes.clear();
        if self.byte >= total {
            self.finished = true;
            return Ok(());
        }
        let count = match self.file.container {
            Container::Dsf(header) => {
                let stride = u64::from(header.block_size);
                let within = (self.byte % stride) as usize;
                let count = (total - self.byte).min(stride - within as u64) as usize;
                self.planar.resize(stride as usize * channels, 0);
                self.file.reader.seek(SeekFrom::Start(
                    DATA_OFFSET + (self.byte / stride * stride) * channels as u64,
                ))?;
                self.file.reader.read_exact(&mut self.planar)?;
                self.bytes.resize(count * channels, 0);
                for (channel, plane) in self.planar.chunks_exact(stride as usize).enumerate() {
                    for (dst, &byte) in self.bytes[channel..]
                        .iter_mut()
                        .step_by(channels)
                        .zip(&plane[within..within + count])
                    {
                        *dst = if header.bits_per_sample == 1 {
                            byte.reverse_bits()
                        } else {
                            byte
                        };
                    }
                }
                count
            }
            Container::Dff(_) if let Some(dst) = &mut self.dst => {
                dst.read(&mut self.file, self.byte, &mut self.bytes)?
            }
            Container::Dff(header) => {
                let count = (total - self.byte).min(READ_BYTES_PER_CHANNEL) as usize;
                self.bytes.resize(count * channels, 0);
                self.file.reader.seek(SeekFrom::Start(
                    header.data_offset + self.byte * channels as u64,
                ))?;
                self.file.reader.read_exact(&mut self.bytes)?;
                count
            }
        };
        self.byte += count as u64;
        if let Some(order) = &self.file.reorder {
            let mut ordered = [0; dsd_file::MAX_CHANNELS];
            for frame in self.bytes.chunks_exact_mut(channels) {
                for (sample, &index) in ordered.iter_mut().zip(order) {
                    *sample = frame[index];
                }
                frame.copy_from_slice(&ordered[..channels]);
            }
        }
        if self.byte == total {
            let remaining_bits = self.file.samples % 8;
            if remaining_bits > 0 {
                let mask = 0xffu8 << (8 - remaining_bits);
                for byte in &mut self.bytes[(count - 1) * channels..] {
                    *byte = (*byte & mask) | (DSD_SILENCE & !mask);
                }
            }
            let padding = total.next_multiple_of(self.frame_bytes) - total;
            self.bytes
                .resize(self.bytes.len() + padding as usize * channels, DSD_SILENCE);
            self.finished = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        f64::consts::TAU,
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use dsd_file::{
        dff::{build_dff, build_dst_dff},
        dsf::build_dsf,
    };

    use super::*;
    use crate::output::Encoding;

    const RATE: u32 = 2_822_400;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(extension: &str, data: &[u8]) -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "bitstream-dsd-{}-{id}.{extension}",
                std::process::id()
            ));
            fs::write(&path, data).unwrap();
            Self(path)
        }

        fn source(&self, mode: Mode) -> Source {
            self.source_at_rate(mode, PcmRate::default())
        }

        fn source_at_rate(&self, mode: Mode, rate: PcmRate) -> Source {
            Source::new(DsdFile::open(&self.0).unwrap(), mode, rate).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn decode(mut source: Source) -> Vec<i32> {
        let mut block = Block::default();
        let mut output = Vec::new();
        while source.next(&mut block).unwrap().is_some() {
            output.extend_from_slice(&block.0);
        }
        assert_eq!(
            output.len() as u64,
            source.frames() * u64::from(source.format.channels)
        );
        output
    }

    fn dsf_from_msb(rate: u32, channels: &[Vec<u8>]) -> Vec<u8> {
        let lsb: Vec<_> = channels
            .iter()
            .map(|channel| channel.iter().map(|byte| byte.reverse_bits()).collect())
            .collect();
        build_dsf(rate, &lsb, None)
    }

    fn dsd_tone(rate: u32, hz: f64) -> Vec<u8> {
        let mut first_integrator = 0.0;
        let mut second_integrator = 0.0;
        (0..rate / 200)
            .map(|byte| {
                let mut bits = 0;
                for bit in 0..8 {
                    let phase = TAU * hz * f64::from(byte * 8 + bit) / f64::from(rate);
                    let high = second_integrator >= 0.0;
                    let feedback = if high { 1.0 } else { -1.0 };
                    first_integrator += 0.3 * phase.sin() - feedback;
                    second_integrator += first_integrator - feedback;
                    if high {
                        bits |= 0x80 >> bit;
                    }
                }
                bits
            })
            .collect()
    }

    #[test]
    fn dsd_pcm_preserves_audio_and_rejects_ultrasound_at_each_rate() {
        for rate in [RATE, RATE * 2, RATE * 4] {
            let channels = [dsd_tone(rate, 1_000.0), dsd_tone(rate, 30_000.0)];
            let dff = Fixture::new("dff", &build_dff(rate, &channels, None));
            let dsf = Fixture::new("dsf", &dsf_from_msb(rate, &channels));
            let source = dff.source(Mode::Pcm);
            let pcm_rate = source.format.rate as usize;
            let samples = decode(source);
            assert!(
                samples == decode(dsf.source(Mode::Pcm)),
                "DSF and DFF differ at {rate} Hz"
            );

            // Measure 20 complete cycles away from the first and last filter transients.
            let frames = &samples.as_chunks::<2>().0[pcm_rate / 100..3 * pcm_rate / 100];
            let scale = f64::from(i32::MAX) + 1.0;
            let mut in_phase = 0.0;
            let mut quadrature = 0.0;
            let mut audio_power = 0.0;
            let mut ultrasonic_power = 0.0;
            for (index, &[left, right]) in frames.iter().enumerate() {
                let phase = TAU * index as f64 * 1_000.0 / pcm_rate as f64;
                let sample = f64::from(left) / scale;
                in_phase += sample * phase.cos();
                quadrature += sample * phase.sin();
                audio_power += sample * sample;
                ultrasonic_power += (f64::from(right) / scale).powi(2);
            }
            let count = frames.len() as f64;
            let amplitude = 2.0 * in_phase.hypot(quadrature) / count;
            let residual = (audio_power / count - amplitude.powi(2) / 2.0)
                .max(0.0)
                .sqrt();
            let ultrasound = (ultrasonic_power / count).sqrt();
            assert!(
                (amplitude - 0.3).abs() < 0.001,
                "{rate} Hz: amplitude {amplitude}"
            );
            assert!(residual < 0.001, "{rate} Hz: audio residual {residual}");
            assert!(
                ultrasound < 0.001,
                "{rate} Hz: ultrasonic residual {ultrasound}"
            );
        }
    }

    #[test]
    fn selected_pcm_rates_preserve_pitch_in_both_dsd_rate_families() {
        for dsd_rate in [RATE, 3_072_000] {
            let channels = [dsd_tone(dsd_rate, 1_000.0), dsd_tone(dsd_rate, 30_000.0)];
            let fixture = Fixture::new("dsf", &dsf_from_msb(dsd_rate, &channels));
            for (selection, rate) in [
                (PcmRate::Hz44100, 44_100),
                (PcmRate::Hz48000, 48_000),
                (PcmRate::Hz88200, 88_200),
                (PcmRate::Hz96000, 96_000),
                (PcmRate::Hz176400, 176_400),
                (PcmRate::Hz192000, 192_000),
            ] {
                let source = fixture.source_at_rate(Mode::Pcm, selection);
                assert_eq!((source.format.rate, source.format.depth), (rate, 24));
                let samples = decode(source);
                assert_eq!(samples.len(), rate as usize * 2 / 25);
                let frames =
                    &samples.as_chunks::<2>().0[rate as usize / 100..3 * rate as usize / 100];
                let mut in_phase = 0.0;
                let mut quadrature = 0.0;
                let mut rejected = 0.0;
                for (index, &[left, right]) in frames.iter().enumerate() {
                    let phase = TAU * index as f64 * 1_000.0 / f64::from(rate);
                    let scale = 2_147_483_648.0;
                    in_phase += f64::from(left) / scale * phase.cos();
                    quadrature += f64::from(left) / scale * phase.sin();
                    rejected += (f64::from(right) / scale).powi(2);
                }
                let amplitude = 2.0 * in_phase.hypot(quadrature) / frames.len() as f64;
                assert!(
                    (amplitude - 0.3).abs() < 0.001,
                    "DSD {dsd_rate} to PCM {rate}: amplitude {amplitude}"
                );
                assert!(
                    (rejected / frames.len() as f64).sqrt() < 0.002,
                    "DSD {dsd_rate} to PCM {rate}: ultrasonic leakage"
                );
            }
        }
    }

    #[test]
    fn cross_family_pcm_seek_preserves_frame_alignment_and_drains_a_short_track() {
        let fixture = Fixture::new("dff", &build_dff(RATE, &[dsd_tone(RATE, 1_000.0)], None));
        let selection = PcmRate::Hz48000;
        let full = decode(fixture.source_at_rate(Mode::Pcm, selection));
        let mut source = fixture.source_at_rate(Mode::Pcm, selection);
        let target = 1_333u64;
        let first = source.seek(target);
        let mut block = Block::default();
        let mut rest = Vec::new();
        while source.next(&mut block).unwrap().is_some() {
            rest.extend_from_slice(&block.0);
        }
        assert_eq!(rest.len(), full.len() - first as usize);
        let offset = (target - first) as usize;
        for (resumed, from_start) in rest[offset..].iter().zip(&full[target as usize..]) {
            assert!(
                resumed.abs_diff(*from_start) <= 1024,
                "seek misaligned the converted PCM"
            );
        }

        let tiny = Fixture::new("dsf", &dsf_from_msb(RATE, &[vec![0x69]]));
        assert_eq!(decode(tiny.source_at_rate(Mode::Pcm, selection)).len(), 1);
    }

    #[test]
    fn dop_silence_and_first_audio_frames_keep_markers_in_the_carrier_msb() {
        let file = Fixture::new(
            "dff",
            &build_dff(
                RATE,
                &[vec![0xab, 0xcd, 0x89, 0xef], vec![0x01, 0x23, 0x45, 0x67]],
                None,
            ),
        );
        let source = file.source(Mode::Dop);
        let format = source.format;
        let mut samples = dop_lead_in(format);
        let lead_in_samples = samples.len();
        assert_eq!(format.rate, 176_400);
        assert_eq!(lead_in_samples, 3_528 * 2);
        samples.extend(decode(source));
        let mut bytes = Vec::new();
        for encoding in [Encoding::I24Packed, Encoding::I32] {
            encoding.encode(&samples, format, &mut bytes);
            let size = encoding.bytes();
            for (index, frame) in bytes.chunks_exact(2 * size).enumerate() {
                let expected = [0x05, 0xfa][index % 2];
                assert_eq!([frame[size - 1], frame[2 * size - 1]], [expected; 2]);
            }
            let first = lead_in_samples * size;
            assert_eq!(bytes[first - 3..first], [0x69, 0x69, 0xfa]);
            assert_eq!(bytes[first + size - 3..first + size], [0xcd, 0xab, 0x05]);
            assert_eq!(
                bytes[first + 2 * size - 3..first + 2 * size],
                [0x23, 0x01, 0x05]
            );
        }
    }

    #[test]
    fn dsf_and_dff_preserve_dop_bits_and_marker_phase_across_blocks() {
        let mut channels = [vec![0x80; 4099], vec![0x01; 4099]];
        channels[0][1] = 0xfe;
        channels[1][4098] = 0x9a;
        let dsf = Fixture::new("DSF", &dsf_from_msb(RATE, &channels));
        let dff = Fixture::new("dff", &build_dff(RATE, &channels, None));
        let words = decode(dsf.source(Mode::Dop));
        assert!(
            words == decode(dff.source(Mode::Dop)),
            "DSF and DFF payloads differ"
        );
        assert_eq!(
            &words[..4],
            &[
                0x0580_fe00,
                0x0501_0100,
                0xfa80_8000u32 as i32,
                0xfa01_0100u32 as i32
            ]
        );
        assert_eq!(&words[4096..4098], &[0x0580_8000, 0x0501_0100]);
        assert_eq!(
            &words[4098..],
            &[0xfa80_6900u32 as i32, 0xfa9a_6900u32 as i32]
        );

        let mut dsf_msb = dsf_from_msb(RATE, &channels);
        dsf_msb[60..64].copy_from_slice(&8u32.to_le_bytes());
        for byte in &mut dsf_msb[DATA_OFFSET as usize..] {
            *byte = byte.reverse_bits();
        }
        assert!(
            words == decode(Fixture::new("dsf", &dsf_msb).source(Mode::Dop)),
            "DSF bit orders differ"
        );

        let mut source = dsf.source(Mode::Dop);
        assert_eq!(source.seek(2049), 2049);
        let mut block = Block::default();
        assert!(source.next(&mut block).unwrap().is_some());
        assert_eq!(block.0, [0x0580_6900, 0x059a_6900]);
    }

    #[test]
    fn partial_dsf_byte_preserves_the_audio_bits_and_ignores_padding() {
        let mut data = dsf_from_msb(RATE * 2, &[vec![0x93, 0xe0]]);
        data[64..72].copy_from_slice(&11u64.to_le_bytes());
        let file = Fixture::new("dsf", &data);
        let source = file.source(Mode::Dop);
        assert_eq!(source.format.rate, 352_800);
        assert_eq!(decode(source), [0x0593_e900]);
    }

    #[test]
    fn native_dsd_sends_the_source_bitstream_without_dop_markers() {
        let mut data = dsf_from_msb(RATE * 2, &[vec![0x93, 0xe0], vec![0x82, 0xa0]]);
        data[64..72].copy_from_slice(&11u64.to_le_bytes());
        let fixture = Fixture::new("dsf", &data);
        let source = fixture.source(Mode::Native);
        let format = source.format;
        assert_eq!((format.rate, format.depth), (705_600, 1));
        let samples = decode(source);
        let mut bytes = Vec::new();
        Encoding::DsdBytes.encode(&samples, format, &mut bytes);
        assert_eq!(bytes, [0x93, 0x82, 0xe9, 0xa9]);
    }

    #[test]
    fn dst_frame_seek_keeps_channel_bytes_and_skips_crc_chunks() {
        let fixture = Fixture::new(
            "dff",
            &build_dst_dff(
                RATE,
                2,
                &[
                    vec![0, 0x12, 0x34, 0x56, 0x78],
                    vec![0, 0x9a, 0xbc, 0xde, 0xf0],
                ],
                None,
            ),
        );
        let full = decode(fixture.source(Mode::Dop));
        let second = u64::from(RATE / DST_FRAMES_PER_SECOND / 16);
        assert_eq!(&full[..2], &[0x0512_5600, 0x0534_7800]);
        assert_eq!(
            &full[second as usize * 2..][..2],
            &[0x059a_de00, 0x05bc_f000]
        );
        let mut source = fixture.source(Mode::Dop);
        assert_eq!(source.seek(second), second);
        let mut block = Block::default();
        assert!(source.next(&mut block).unwrap().is_some());
        assert_eq!(block.0, full[second as usize * 2..]);
    }

    #[test]
    fn conversion_keeps_channels_and_drains_to_the_expected_duration() {
        let channels = [vec![0x69; 4099], vec![0x77; 4099]];
        let dsf = Fixture::new("dsf", &build_dsf(RATE, &channels, None));
        let source = dsf.source(Mode::Pcm);
        assert_eq!((source.format.rate, source.format.depth), (96_000, 24));
        let words = decode(source);
        assert!(words.iter().all(|word| word & 0xff == 0));
        for frame in words.as_chunks::<2>().0.iter().skip(256).take(512) {
            assert!(frame[0].abs() < 1 << 14, "silence leaked into PCM");
            assert!((frame[1] - (1 << 30)).abs() < 1 << 14, "wrong PCM level");
        }
    }

    #[test]
    fn import_keeps_dsd_format_and_embedded_title() {
        let title = b"\x00DSD fixture";
        let mut id3 = b"ID3\x03\x00\x00\x00\x00\x00".to_vec();
        id3.push((10 + title.len()) as u8);
        id3.extend_from_slice(b"TIT2");
        id3.extend_from_slice(&(title.len() as u32).to_be_bytes());
        id3.extend_from_slice(&[0, 0]);
        id3.extend_from_slice(title);
        let samples = [vec![0x69; 4096]];
        let dsf = Fixture::new("dsf", &build_dsf(RATE, &samples, Some(&id3)));
        let dff = Fixture::new("dff", &build_dff(RATE, &samples, Some(&id3)));
        for file in [dsf, dff] {
            let track = serde_json::to_value(crate::media::inspect(&file.0).unwrap()).unwrap();
            assert_eq!(track["title"], "DSD fixture");
            assert_eq!(track["codec"], "DSD64");
            assert_eq!(track["bitDepth"], 1);
            assert_eq!(track["sampleRate"], RATE);
        }
    }
}
