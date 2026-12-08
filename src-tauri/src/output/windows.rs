use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wasapi::{
    AudioClient, AudioRenderClient, DeviceEnumerator, Direction, SampleType, ShareMode, StreamMode,
    WaveFormat,
};

use super::{Device, Encoding, Output, Route, Sink, StreamKind, unavailable_format};
use crate::media::Format;

const DSD_BUFFER_HNS: i64 = 1_000_000; // 100 ms

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self> {
        wasapi::initialize_mta().ok()?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // This thread successfully initialized COM before constructing the guard.
        unsafe { wasapi::deinitialize() }
    }
}

pub fn devices() -> Result<Vec<Device>> {
    let _apartment = Apartment::enter()?;
    let enumerator = DeviceEnumerator::new()?;
    let collection = enumerator.get_device_collection(Direction::Render)?;
    Ok((&collection)
        .into_iter()
        .filter_map(|device| {
            let device = device.ok()?;
            Some(Device {
                id: device.get_id().ok()?,
                name: device.get_friendlyname().ok()?,
            })
        })
        .collect())
}

pub fn open(format: Format, device_id: &str, stream: StreamKind) -> Result<Output> {
    open_output(format, device_id, stream, false)
}

pub fn open_mixer(format: Format, device_id: &str, stream: StreamKind) -> Result<Output> {
    open_output(format, device_id, stream, true)
}

fn open_output(format: Format, device_id: &str, stream: StreamKind, mixer: bool) -> Result<Output> {
    let apartment = Apartment::enter()?;
    let enumerator = DeviceEnumerator::new()?;
    let device = if device_id.is_empty() {
        enumerator.get_default_device(Direction::Render)
    } else {
        enumerator.get_device(device_id)
    }
    .context("The selected Windows audio output is unavailable")?;
    let name = device.get_friendlyname()?;
    let reason = if mixer {
        None
    } else if format.direct() {
        match open_exclusive(&device, format, stream) {
            Ok((sink, encoding)) => {
                return Ok(Output {
                    sink: Box::new(sink.with_apartment(apartment)),
                    encoding,
                    route: Route {
                        backend: "WASAPI exclusive",
                        device: name,
                        direct: true,
                        reason: None,
                        dsd: None,
                    },
                });
            }
            Err(error) => Some(format!(
                "Exclusive output rejected {}-bit / {} Hz PCM or is unavailable. {error}",
                format.depth, format.rate
            )),
        }
    } else {
        Some(unavailable_format(format))
    };
    if stream == StreamKind::Dop {
        bail!(
            "{}",
            reason
                .as_deref()
                .unwrap_or("DoP requires exclusive output.")
        );
    }

    let encoding = if format.floating {
        Encoding::F32
    } else {
        Encoding::I32
    };
    let wave = wave_format(format, 32, 32);
    let mut client = device.get_iaudioclient()?;
    client
        .initialize_client(
            &wave,
            Direction::Render,
            StreamMode::PollingShared {
                autoconvert: true,
                buffer_duration_hns: 1_000_000,
            },
            None,
        )
        .with_context(|| match &reason {
            Some(reason) => format!("Cannot open WASAPI shared output. {reason}"),
            None => "Cannot open WASAPI shared output".into(),
        })?;

    Ok(Output {
        sink: Box::new(
            WindowsSink::new(client, &wave, format.rate, stream)?.with_apartment(apartment),
        ),
        encoding,
        route: Route {
            backend: "WASAPI shared",
            device: name,
            direct: false,
            reason,
            dsd: None,
        },
    })
}

fn open_exclusive(
    device: &wasapi::Device,
    format: Format,
    stream: StreamKind,
) -> Result<(WindowsSink, Encoding)> {
    let candidates: &[(usize, usize, Encoding)] = if format.depth == 16 {
        &[(16, 16, Encoding::I16), (32, 16, Encoding::I32)]
    } else if stream == StreamKind::Dop {
        &[
            (24, 24, Encoding::I24Packed),
            (32, 24, Encoding::I32),
            (32, 32, Encoding::I32),
        ]
    } else {
        &[(24, 24, Encoding::I24Packed), (32, 24, Encoding::I32)]
    };
    let mut failure = None;
    for &(bits, valid, encoding) in candidates {
        let wave = wave_format(format, bits, valid);
        let mut variants = vec![wave.clone()];
        if format.channels <= 2
            && let Ok(legacy) = wave.to_waveformatex()
        {
            variants.push(legacy);
        }
        for wave in variants {
            let mut client = device.get_iaudioclient()?;
            if let Err(error) = client.is_supported(&wave, ShareMode::Exclusive) {
                failure = Some(error);
                continue;
            }
            let (default, _) = client.get_device_period()?;
            let period = client.calculate_aligned_period_near(default, Some(128), &wave)?;
            let standard_buffer = period * 4;
            // A deeper DSD buffer gives conversion and USB scheduling more headroom.
            // Keep the normal period configuration available for stricter drivers.
            let mut duration = standard_buffer;
            if stream != StreamKind::Pcm && duration < DSD_BUFFER_HNS {
                duration = ((DSD_BUFFER_HNS + period - 1) / period) * period;
            }
            loop {
                let mode = StreamMode::PollingExclusive {
                    period_hns: period,
                    buffer_duration_hns: duration,
                };
                match client.initialize_client(&wave, Direction::Render, mode, None) {
                    Ok(()) => {
                        return Ok((
                            WindowsSink::new(client, &wave, format.rate, stream)?,
                            encoding,
                        ));
                    }
                    Err(error) => failure = Some(error),
                }
                if duration == standard_buffer {
                    break;
                }
                duration = standard_buffer;
                client = device.get_iaudioclient()?;
            }
        }
    }
    bail!(
        "{}",
        failure
            .map(|error| error.to_string())
            .unwrap_or_else(|| "No compatible PCM format.".into())
    )
}

fn wave_format(format: Format, stored_bits: usize, valid_bits: usize) -> WaveFormat {
    WaveFormat::new(
        stored_bits,
        valid_bits,
        if format.floating {
            SampleType::Float
        } else {
            SampleType::Int
        },
        format.rate as usize,
        format.channels as usize,
        Some(format.mask),
    )
}

struct WindowsSink {
    render: AudioRenderClient,
    client: AudioClient,
    bytes_per_frame: usize,
    prefill: usize,
    queued: usize,
    started: bool,
    diagnostics: Option<Diagnostics>,
    _apartment: Option<Apartment>,
}

struct Diagnostics {
    capacity: usize,
    rate: u32,
    min_padding: usize,
    empty_writes: usize,
    longest_gap: Duration,
    last_write: Option<Instant>,
}

impl WindowsSink {
    fn new(client: AudioClient, wave: &WaveFormat, rate: u32, stream: StreamKind) -> Result<Self> {
        let render = client.get_audiorenderclient()?;
        let buffer = client.get_buffer_size()? as usize;
        Ok(Self {
            render,
            client,
            bytes_per_frame: wave.get_blockalign() as usize,
            prefill: if stream == StreamKind::Pcm {
                buffer.min(rate as usize / 40).max(1)
            } else {
                buffer
            },
            queued: 0,
            started: false,
            diagnostics: std::env::var_os("BITSTREAM_AUDIO_DIAGNOSTICS").map(|_| Diagnostics {
                capacity: buffer,
                rate,
                min_padding: buffer,
                empty_writes: 0,
                longest_gap: Duration::ZERO,
                last_write: None,
            }),
            _apartment: None,
        })
    }

    fn with_apartment(mut self, apartment: Apartment) -> Self {
        self._apartment = Some(apartment);
        self
    }
}

impl Sink for WindowsSink {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let available = self.client.get_available_space_in_frames()? as usize;
        let frames = available.min(bytes.len() / self.bytes_per_frame);
        if frames > 0 {
            if self.started
                && let Some(diag) = &mut self.diagnostics
            {
                let padding = diag.capacity.saturating_sub(available);
                diag.min_padding = diag.min_padding.min(padding);
                diag.empty_writes += usize::from(padding == 0);
                let now = Instant::now();
                if let Some(last) = diag.last_write.replace(now) {
                    diag.longest_gap = diag.longest_gap.max(now.duration_since(last));
                }
            }
            self.render
                .write_to_device(&bytes[..frames * self.bytes_per_frame], None)?;
            if !self.started {
                self.queued += frames;
                if self.queued >= self.prefill {
                    self.finish()?;
                }
            }
        }
        Ok(frames)
    }

    fn padding(&self) -> Result<u64> {
        if !self.started {
            return Ok(self.queued as u64);
        }
        Ok(u64::from(self.client.get_current_padding()?))
    }

    fn finish(&mut self) -> Result<()> {
        if !self.started && self.queued > 0 {
            self.client.start_stream()?;
            self.started = true;
        }
        Ok(())
    }
}

impl Drop for WindowsSink {
    fn drop(&mut self) {
        if self.started {
            let _ = self.client.stop_stream();
        }
        if let Some(diag) = &self.diagnostics {
            eprintln!(
                "WASAPI {} Hz: buffer={}, min padding={}, empty writes={}, longest write gap={:?}",
                diag.rate, diag.capacity, diag.min_padding, diag.empty_writes, diag.longest_gap
            );
        }
    }
}
