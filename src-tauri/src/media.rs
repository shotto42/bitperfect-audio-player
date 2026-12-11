use std::{
    fs::File,
    io::{Cursor, ErrorKind},
    path::Path,
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lofty::{
    config::ParseOptions, file::TaggedFileExt, picture::PictureType, probe::Probe, tag::Accessor,
};
use serde::Serialize;
use symphonia::{
    core::{
        audio::{AudioBufferRef, SampleBuffer},
        codecs::{CODEC_TYPE_ALAC, CODEC_TYPE_NULL, CodecParameters, Decoder, DecoderOptions},
        errors::Error,
        formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
        io::MediaSourceStream,
        meta::{
            MetadataOptions, MetadataReader, MetadataRevision, StandardTagKey, StandardVisualKey,
        },
        probe::Hint,
        units::Time,
    },
    default::{get_codecs, get_probe},
};
use symphonia_metadata::id3v2::Id3v2Reader;

use crate::dsd::{self, DsdFile};

pub const EXTENSIONS: &[&str] = &[
    "flac",
    "m4a",
    "alac",
    "wav",
    "wave",
    "aiff",
    "aif",
    "aifc",
    "mp3",
    "ogg",
    "oga",
    "mp4",
    "dsf",
    "dff",
    #[cfg(feature = "aac")]
    "aac",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u32,
    pub mask: u32,
    pub depth: u32,
    pub floating: bool,
}

impl Format {
    pub fn direct(self) -> bool {
        !self.floating && matches!(self.depth, 16 | 24)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    path: String,
    filename: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    codec: String,
    duration: Option<f64>,
    sample_rate: u32,
    bit_depth: Option<u32>,
    channels: u32,
}

#[derive(Default)]
struct Tags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover: Option<String>,
}

impl Tags {
    fn from_dsd(file: &mut DsdFile, read_cover: bool) -> Self {
        let mut tags = Self::default();
        if let Ok(Some(bytes)) = file.id3() {
            let mut stream =
                MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
            if let Ok(revision) =
                Id3v2Reader::new(&MetadataOptions::default()).read_all(&mut stream)
            {
                tags.read(&revision, read_cover);
            }
        }
        tags
    }

    fn read(&mut self, metadata: &MetadataRevision, read_cover: bool) {
        for tag in metadata.tags() {
            let slot = match tag.std_key {
                Some(StandardTagKey::TrackTitle) => &mut self.title,
                Some(StandardTagKey::Artist) => &mut self.artist,
                Some(StandardTagKey::Album) => &mut self.album,
                _ => continue,
            };
            if slot.is_none() {
                let value = tag.value.to_string();
                if !value.trim().is_empty() {
                    *slot = Some(value);
                }
            }
        }

        if read_cover && self.cover.is_none() {
            let visual = metadata
                .visuals()
                .iter()
                .filter(|v| {
                    matches!(
                        v.media_type.as_str(),
                        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
                    )
                })
                .filter(|v| v.data.len() <= 8 * 1024 * 1024)
                .max_by_key(|v| v.usage == Some(StandardVisualKey::FrontCover));
            if let Some(visual) = visual {
                self.cover = Some(format!(
                    "data:{};base64,{}",
                    visual.media_type,
                    STANDARD.encode(&visual.data)
                ));
            }
        }
    }

    fn read_pcm_tags(&mut self, path: &Path, read_cover: bool) {
        let extension = path.extension().and_then(|value| value.to_str());
        if !extension.is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "wave" | "aiff" | "aif" | "aifc"
            )
        }) {
            return;
        }
        let options = ParseOptions::new()
            .read_properties(false)
            .read_cover_art(read_cover);
        let Ok(probe) = Probe::open(path) else { return };
        let Ok(probe) = probe.guess_file_type() else {
            return;
        };
        let Ok(tagged) = probe.options(options).read() else {
            return;
        };
        for tag in tagged.tags() {
            if self.title.is_none() {
                self.title = tag.title().map(|value| value.into_owned());
            }
            if self.artist.is_none() {
                self.artist = tag.artist().map(|value| value.into_owned());
            }
            if self.album.is_none() {
                self.album = tag.album().map(|value| value.into_owned());
            }
        }
        if read_cover && self.cover.is_none() {
            let picture = tagged
                .tags()
                .iter()
                .flat_map(|tag| tag.pictures())
                .filter_map(|picture| Some((picture, picture.mime_type()?.as_str())))
                .filter(|(picture, mime)| {
                    picture.data().len() <= 8 * 1024 * 1024
                        && matches!(
                            *mime,
                            "image/jpeg" | "image/png" | "image/webp" | "image/gif"
                        )
                })
                .max_by_key(|(picture, _)| picture.pic_type() == PictureType::CoverFront);
            if let Some((picture, mime)) = picture {
                self.cover = Some(format!(
                    "data:{mime};base64,{}",
                    STANDARD.encode(picture.data())
                ));
            }
        }
    }
}

// Integer PCM words are signed and left-aligned. Float words are raw f32 bits.
// Native DSD uses only the top byte of each word, in MSB-first order.
#[derive(Default)]
pub struct Block(pub Vec<i32>);

pub struct Source {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    params: CodecParameters,
    track_id: u32,
    tags: Tags,
    integer: Option<SampleBuffer<i32>>,
    float: Option<SampleBuffer<f32>>,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_cover(path, false)
    }

    fn open_with_cover(path: &Path, read_cover: bool) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
        if !file.metadata()?.is_file() {
            bail!("Select an audio file");
        }
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
            hint.with_extension(extension);
        }
        let mut probe = get_probe()
            .format(
                &hint,
                stream,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .context("Could not recognize the audio container")?;

        let track = probe
            .format
            .default_track()
            .filter(|track| track.codec_params.codec != CODEC_TYPE_NULL)
            .or_else(|| {
                probe
                    .format
                    .tracks()
                    .iter()
                    .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
            })
            .context("No audio track found")?;
        let track_id = track.id;
        let container = track.codec_params.clone();
        let decoder = get_codecs()
            .make(&container, &DecoderOptions::default())
            .context("Unsupported audio codec")?;
        // Some containers leave the exact PCM depth in codec-specific headers.
        let mut params = decoder.codec_params().clone();
        if params.codec == CODEC_TYPE_ALAC {
            // Apple Lossless stores the source depth in byte 5 of ALACSpecificConfig.
            params.bits_per_sample = params
                .extra_data
                .as_deref()
                .and_then(|config| config.get(5))
                .copied()
                .map(u32::from);
        }
        let mut tags = Tags::default();
        if let Some(revision) = probe.format.metadata().skip_to_latest() {
            tags.read(revision, read_cover);
        }
        if let Some(mut metadata) = probe.metadata.get()
            && let Some(revision) = metadata.skip_to_latest()
        {
            tags.read(revision, read_cover);
        }
        // The container is authoritative for timing and seek offsets.
        params.n_frames = container.n_frames.or(params.n_frames);
        params.time_base = container.time_base.or(params.time_base);
        params.start_ts = container.start_ts;

        Ok(Self {
            reader: probe.format,
            decoder,
            params,
            track_id,
            tags,
            integer: None,
            float: None,
        })
    }

    pub fn next(&mut self, block: &mut Block) -> Result<Option<Format>> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) => return Err(error).context("Failed to read audio"),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = self
                .decoder
                .decode(&packet)
                .context("Failed to decode audio")?;
            if decoded.frames() == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let (width, floating) = match &decoded {
                AudioBufferRef::U8(_) | AudioBufferRef::S8(_) => (8, false),
                AudioBufferRef::U16(_) | AudioBufferRef::S16(_) => (16, false),
                AudioBufferRef::U24(_) | AudioBufferRef::S24(_) => (24, false),
                AudioBufferRef::U32(_) | AudioBufferRef::S32(_) => (32, false),
                AudioBufferRef::F32(_) => (32, true),
                AudioBufferRef::F64(_) => bail!("64-bit floating-point PCM is unsupported"),
            };
            if spec.rate == 0 || spec.channels.is_empty() {
                bail!("The track has an invalid PCM format");
            }
            let format = Format {
                rate: spec.rate,
                channels: spec.channels.count() as u32,
                mask: spec.channels.bits(),
                depth: if floating {
                    width
                } else {
                    self.params
                        .bits_per_sample
                        .filter(|&n| n <= width && n > 0)
                        .unwrap_or(width)
                },
                floating,
            };

            block.0.clear();
            if floating {
                let buffer = self
                    .float
                    .get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
                if buffer.capacity() < decoded.frames() * spec.channels.count() {
                    *buffer = SampleBuffer::new(decoded.capacity() as u64, spec);
                }
                buffer.copy_interleaved_ref(decoded);
                block
                    .0
                    .extend(buffer.samples().iter().map(|value| value.to_bits() as i32));
            } else {
                let buffer = self
                    .integer
                    .get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
                if buffer.capacity() < decoded.frames() * spec.channels.count() {
                    *buffer = SampleBuffer::new(decoded.capacity() as u64, spec);
                }
                buffer.copy_interleaved_ref(decoded);
                block.0.extend_from_slice(buffer.samples());
            }
            return Ok(Some(format));
        }
    }

    pub fn seek(&mut self, target: u64, rate: u32) -> Result<u64> {
        // Decode a short lead-in to restore codec history before the target.
        let lead = target.saturating_sub(u64::from(rate) / 5);
        if lead == 0 {
            return Ok(0);
        }
        let seconds = lead / u64::from(rate);
        let frac = (lead % u64::from(rate)) as f64 / f64::from(rate);
        let seek = self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::new(seconds, frac),
                track_id: Some(self.track_id),
            },
        )?;
        self.decoder.reset();
        let units = seek.actual_ts.saturating_sub(self.params.start_ts);
        Ok(if let Some(base) = self.params.time_base {
            let time = base.calc_time(units);
            time.seconds * u64::from(rate) + (time.frac * f64::from(rate)).round() as u64
        } else {
            units
        })
    }
}

pub fn inspect(path: &Path) -> Result<Track> {
    if dsd::is_dsd(path) {
        let mut file = DsdFile::open(path)?;
        let tags = Tags::from_dsd(&mut file, false);
        let base = if file.rate.is_multiple_of(44_100) {
            44_100
        } else {
            48_000
        };
        return Ok(Track::new(
            path,
            tags,
            format!("DSD{}", file.rate / base),
            Some(file.samples as f64 / f64::from(file.rate)),
            file.format(file.rate),
            Some(1),
        ));
    }
    let mut source = Source::open(path)?;
    let format = source
        .next(&mut Block::default())?
        .context("This track contains no audio samples")?;
    source.tags.read_pcm_tags(path, false);
    let duration = source.params.n_frames.map(|n| {
        if let Some(base) = source.params.time_base {
            let time = base.calc_time(n);
            time.seconds as f64 + time.frac
        } else {
            n as f64 / f64::from(format.rate)
        }
    });
    let codec = match get_codecs()
        .get_codec(source.params.codec)
        .map(|codec| codec.short_name)
        .unwrap_or("audio")
    {
        name if name.starts_with("pcm") => "PCM".to_owned(),
        name => name.to_ascii_uppercase(),
    };
    Ok(Track::new(
        path,
        source.tags,
        codec,
        duration,
        format,
        if format.floating {
            source.params.bits_per_sample
        } else {
            Some(format.depth)
        },
    ))
}

impl Track {
    fn new(
        path: &Path,
        tags: Tags,
        codec: String,
        duration: Option<f64>,
        format: Format,
        bit_depth: Option<u32>,
    ) -> Self {
        let filename = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let title = tags
            .title
            .or_else(|| {
                path.file_stem()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| filename.clone());
        Self {
            path: path.to_string_lossy().into_owned(),
            filename,
            title,
            artist: tags.artist,
            album: tags.album,
            codec,
            duration,
            sample_rate: format.rate,
            channels: format.channels,
            bit_depth,
        }
    }
}

pub fn artwork(path: &Path) -> Result<Option<String>> {
    if dsd::is_dsd(path) {
        return Ok(Tags::from_dsd(&mut DsdFile::open(path)?, true).cover);
    }
    let mut tags = Source::open_with_cover(path, true)?.tags;
    if tags.cover.is_none() {
        tags.read_pcm_tags(path, true);
    }
    Ok(tags.cover)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(path: &Path) -> (Format, Vec<i32>) {
        let mut reader =
            Source::open(path).unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
        let mut block = Block::default();
        let format = reader.next(&mut block).unwrap().unwrap();
        let mut samples = block.0.clone();
        while let Some(next) = reader.next(&mut block).unwrap() {
            assert_eq!(next, format);
            samples.extend_from_slice(&block.0);
        }
        (format, samples)
    }

    #[test]
    #[ignore = "requires generated FFmpeg fixtures in BITSTREAM_FIXTURES"]
    fn codec_fixtures() {
        let root = std::path::PathBuf::from(
            std::env::var_os("BITSTREAM_FIXTURES").expect("BITSTREAM_FIXTURES"),
        );
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            for bits in [16, 24] {
                let path = root.join(format!("test-{rate}-{bits}.wav"));
                let (format, decoded) = decode(&path);
                assert_eq!(
                    (format.rate, format.depth, format.channels),
                    (rate, bits, 2)
                );
                let wav = std::fs::read(path).unwrap();
                let expected = wav[44..]
                    .chunks_exact(bits as usize / 8)
                    .map(|word| {
                        if bits == 16 {
                            i32::from(i16::from_le_bytes(word.try_into().unwrap())) << 16
                        } else {
                            i32::from_le_bytes([0, word[0], word[1], word[2]])
                        }
                    })
                    .collect::<Vec<_>>();
                assert!(
                    expected == decoded,
                    "WAV samples differ at {rate} Hz / {bits} bits"
                );

                if rate == 48_000 {
                    for extension in ["aiff", "m4a", "flac"] {
                        let converted = root.join(format!("lossless-{bits}.{extension}"));
                        let (converted_format, converted_samples) = decode(&converted);
                        assert_eq!(converted_format, format, "{}", converted.display());
                        assert!(
                            converted_samples == expected,
                            "PCM differs for {}",
                            converted.display()
                        );
                        let mut reader = Source::open(&converted).unwrap();
                        let offset = reader.seek(u64::from(rate) * 3 / 4, rate).unwrap();
                        let mut block = Block::default();
                        assert_eq!(reader.next(&mut block).unwrap(), Some(format));
                        let offset = offset as usize * format.channels as usize;
                        assert!(
                            block.0 == expected[offset..offset + block.0.len()],
                            "Seek PCM differs for {}",
                            converted.display()
                        );
                    }
                }
            }
        }
        for extension in [
            "mp3",
            "ogg",
            #[cfg(feature = "aac")]
            "aac",
        ] {
            let (format, decoded) = decode(&root.join(format!("lossy.{extension}")));
            assert!(format.floating && format.rate == 48_000 && !decoded.is_empty());
        }

        assert_eq!(EXTENSIONS.contains(&"aac"), cfg!(feature = "aac"));
        #[cfg(feature = "aac")]
        {
            let aac_m4a = root.join("aac-lc.m4a");
            let (format, decoded) = decode(&aac_m4a);
            assert!(format.floating && format.rate == 48_000 && !decoded.is_empty());
            assert_eq!(inspect(&aac_m4a).unwrap().codec, "AAC");
        }
        #[cfg(not(feature = "aac"))]
        for name in ["lossy.aac", "aac-lc.m4a"] {
            let path = root.join(name);
            assert!(path.is_file(), "Missing fixture {name}");
            assert!(
                inspect(&path).is_err(),
                "Imported unsupported AAC file {name}"
            );
        }

        for name in [
            "lossless-24.flac",
            "lossless-24.m4a",
            "tagged.wav",
            "tagged.aiff",
            #[cfg(feature = "aac")]
            "aac-lc.m4a",
        ] {
            let tagged = root.join(name);
            let metadata = inspect(&tagged).unwrap();
            assert_eq!(metadata.title, "Fixture title", "{name}");
            assert_eq!(metadata.artist.as_deref(), Some("Fixture artist"), "{name}");
            assert_eq!(metadata.album.as_deref(), Some("Fixture album"), "{name}");
            assert!(
                artwork(&tagged)
                    .unwrap()
                    .unwrap()
                    .starts_with("data:image/png;base64,"),
                "{name}"
            );
        }
    }
}
