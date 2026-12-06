use std::{ffi::CString, io, ptr};

use alsa::{
    Direction, card,
    ctl::{Ctl, DeviceIter},
    pcm::PCM,
};
use alsa_sys as sys;
use anyhow::{Context, Result, bail};

use super::{Device, Encoding, Output, Route, Sink, StreamKind, unavailable_format};
use crate::media::Format;

pub fn devices() -> Result<Vec<Device>> {
    let mut devices = Vec::new();
    for card in card::Iter::new() {
        let card = card?;
        let Ok(control) = Ctl::new(&format!("hw:{}", card.get_index()), true) else {
            continue;
        };
        let info = control.card_info()?;
        for index in DeviceIter::new(&control) {
            if let Ok(pcm) = control.pcm_info(index as u32, 0, Direction::Playback) {
                devices.push(Device {
                    id: format!("hw:{},{}", info.get_id()?, index),
                    name: format!("{} · {}", info.get_name()?, pcm.get_name()?),
                });
            }
        }
    }
    Ok(devices)
}

fn default_hardware(devices: &[Device]) -> Option<&Device> {
    if devices.len() == 1 {
        return devices.first();
    }
    let default = PCM::new("default", Direction::Playback, true).ok()?;
    let info = default.info().ok()?;
    let ctl = Ctl::new(&format!("hw:{}", info.get_card()), true).ok()?;
    let card = ctl.card_info().ok()?;
    let id = format!("hw:{},{}", card.get_id().ok()?, info.get_device());
    devices.iter().find(|device| device.id == id)
}

pub fn open(format: Format, device_id: &str, stream: StreamKind) -> Result<Output> {
    let reason = if !format.direct() {
        unavailable_format(format)
    } else if format.channels > 2 {
        "Direct ALSA playback currently supports mono and stereo channel layouts.".into()
    } else {
        let devices = devices().unwrap_or_default();
        let hardware = if device_id.is_empty() {
            default_hardware(&devices)
        } else {
            devices.iter().find(|device| device.id == device_id)
        };
        if let Some(device) = hardware {
            match open_hardware(device, format) {
                Ok(output) => return Ok(output),
                Err(error) => format!(
                    "{} could not open {}-bit / {} Hz PCM directly. {error}",
                    device.name, format.depth, format.rate
                ),
            }
        } else if device_id.is_empty() {
            "Choose a hardware output to request direct ALSA playback.".into()
        } else {
            "The selected ALSA hardware output is unavailable.".into()
        }
    };
    if stream == StreamKind::Dop {
        bail!("{reason}");
    }

    let encoding = if format.floating {
        Encoding::F32
    } else {
        Encoding::I32
    };
    for (device, backend) in [
        ("plug:pipewire", "PipeWire"),
        ("plug:pulse", "PulseAudio"),
        ("plug:default", "ALSA default"),
    ] {
        if let Ok(sink) = LinuxSink::open(device, format, encoding, false) {
            return Ok(Output {
                sink: Box::new(sink),
                encoding,
                route: Route {
                    backend,
                    device: "System default".into(),
                    direct: false,
                    reason: Some(reason),
                    dsd: None,
                },
            });
        }
    }
    bail!("Cannot open the Linux desktop audio output. {reason}")
}

fn open_hardware(device: &Device, format: Format) -> Result<Output> {
    let candidates: &[Encoding] = if format.depth == 16 {
        &[
            Encoding::I16,
            Encoding::I24Packed,
            Encoding::I24RightAligned,
            Encoding::I32,
        ]
    } else {
        &[
            Encoding::I24Packed,
            Encoding::I24RightAligned,
            Encoding::I32,
        ]
    };
    let mut result = None;
    for &encoding in candidates {
        match LinuxSink::open(&device.id, format, encoding, true) {
            Ok(sink) => {
                return Ok(Output {
                    sink: Box::new(sink),
                    encoding,
                    route: Route {
                        backend: "ALSA hardware",
                        device: device.name.clone(),
                        direct: true,
                        reason: None,
                        dsd: None,
                    },
                });
            }
            Err(error) => result = Some(error),
        }
    }
    Err(result.expect("at least one PCM encoding"))
}

// Each handle lives on one playback thread. The wrappers close successfully opened
// handles and free snapshots even when negotiation fails.
struct LinuxSink {
    pcm: *mut sys::snd_pcm_t,
    frame_bytes: usize,
    submitted: bool,
}

struct Params(*mut sys::snd_pcm_hw_params_t);

fn check(code: i32) -> io::Result<()> {
    if code < 0 {
        Err(io::Error::from_raw_os_error(-code))
    } else {
        Ok(())
    }
}

impl LinuxSink {
    fn open(name: &str, format: Format, encoding: Encoding, direct: bool) -> Result<Self> {
        let name = CString::new(name)?;
        let mut pcm = ptr::null_mut();
        let representation = match encoding {
            #[cfg(test)]
            Encoding::DsdBytes => bail!("ALSA PCM output requires PCM frames"),
            Encoding::I16 => sys::SND_PCM_FORMAT_S16_LE,
            Encoding::I24Packed => sys::SND_PCM_FORMAT_S24_3LE,
            Encoding::I24RightAligned => sys::SND_PCM_FORMAT_S24_LE,
            Encoding::I32 => sys::SND_PCM_FORMAT_S32_LE,
            Encoding::F32 => sys::SND_PCM_FORMAT_FLOAT_LE,
        };
        // ALSA initializes pcm on success. All subsequent operations use a live handle.
        unsafe {
            check(sys::snd_pcm_open(
                &mut pcm,
                name.as_ptr(),
                sys::SND_PCM_STREAM_PLAYBACK,
                sys::SND_PCM_NONBLOCK,
            ))?;
            let sink = Self {
                pcm,
                frame_bytes: encoding.bytes() * format.channels as usize,
                submitted: false,
            };
            if direct && sys::snd_pcm_type(pcm) != sys::SND_PCM_TYPE_HW {
                bail!("The ALSA endpoint did not resolve to a kernel hardware PCM.");
            }
            check(sys::snd_pcm_set_params(
                pcm,
                representation,
                sys::SND_PCM_ACCESS_RW_INTERLEAVED,
                format.channels,
                format.rate,
                i32::from(!direct),
                100_000,
            ))
            .context("PCM configuration failed")?;
            if direct {
                sink.verify(format, representation)?;
            }
            Ok(sink)
        }
    }

    fn verify(&self, format: Format, expected: sys::snd_pcm_format_t) -> Result<()> {
        let mut raw = ptr::null_mut();
        // Read the applied settings, including the driver's reported significant bits.
        unsafe {
            check(sys::snd_pcm_hw_params_malloc(&mut raw))?;
            let params = Params(raw);
            check(sys::snd_pcm_hw_params_current(self.pcm, params.0))?;
            let (mut rate, mut channels, mut direction) = (0, 0, 0);
            let mut encoding = sys::SND_PCM_FORMAT_UNKNOWN;
            check(sys::snd_pcm_hw_params_get_rate(
                params.0,
                &mut rate,
                &mut direction,
            ))?;
            check(sys::snd_pcm_hw_params_get_channels(params.0, &mut channels))?;
            check(sys::snd_pcm_hw_params_get_format(params.0, &mut encoding))?;
            let bits = sys::snd_pcm_hw_params_get_sbits(params.0);
            if rate != format.rate
                || channels != format.channels
                || encoding != expected
                || bits < format.depth as i32
            {
                bail!("The endpoint did not accept the requested PCM parameters.");
            }
        }
        Ok(())
    }
}

impl Sink for LinuxSink {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        // The frame count is bounded by the provided interleaved byte slice.
        let frames = unsafe {
            sys::snd_pcm_writei(
                self.pcm,
                data.as_ptr().cast(),
                (data.len() / self.frame_bytes) as _,
            )
        };
        match frames {
            n if n >= 0 => {
                self.submitted |= n > 0;
                Ok(n as usize)
            }
            n if n == -sys::snd_pcm_sframes_t::from(libc::EAGAIN) => Ok(0),
            n => {
                // ALSA discards queued samples on underrun. Retry this unwritten slice.
                unsafe { check(sys::snd_pcm_recover(self.pcm, n as i32, 1))? };
                Ok(0)
            }
        }
    }

    fn padding(&self) -> Result<u64> {
        let mut delay = 0;
        // The driver writes a frame count to the stack slot on success.
        let code = unsafe { sys::snd_pcm_delay(self.pcm, &mut delay) };
        if code == -libc::EPIPE {
            return Ok(0);
        }
        check(code)?;
        Ok(delay.max(0) as u64)
    }

    fn finish(&mut self) -> Result<()> {
        // Short tracks may never reach ALSA's automatic start threshold.
        unsafe {
            if self.submitted && sys::snd_pcm_state(self.pcm) == sys::SND_PCM_STATE_PREPARED {
                check(sys::snd_pcm_start(self.pcm))?;
            }
        }
        Ok(())
    }
}

impl Drop for LinuxSink {
    fn drop(&mut self) {
        // Drop queued audio immediately on stop, seek, or a track change.
        unsafe {
            sys::snd_pcm_drop(self.pcm);
            sys::snd_pcm_close(self.pcm);
        }
    }
}

impl Drop for Params {
    fn drop(&mut self) {
        unsafe { sys::snd_pcm_hw_params_free(self.0) };
    }
}
