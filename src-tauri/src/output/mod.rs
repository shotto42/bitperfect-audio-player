use crate::{dsd, media::Format};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[cfg(all(windows, target_pointer_width = "64"))]
mod asio;
#[cfg(all(windows, target_pointer_width = "64"))]
pub use asio::{control_panel as asio_control_panel, devices as asio_devices, open as open_asio};

pub const ASIO_AVAILABLE: bool = cfg!(all(windows, target_pointer_width = "64"));
pub const DOP_AVAILABLE: bool = cfg!(any(windows, target_os = "linux", target_os = "macos"));

#[cfg(windows)]
pub const DIRECT_BACKEND: &str = "WASAPI";
#[cfg(target_os = "linux")]
pub const DIRECT_BACKEND: &str = "ALSA";
#[cfg(target_os = "macos")]
pub const DIRECT_BACKEND: &str = "Core Audio";

#[cfg(not(all(windows, target_pointer_width = "64")))]
pub fn asio_devices() -> Result<Vec<Device>> {
    Ok(Vec::new())
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
pub fn open_asio(_: Format, _: &str, _: bool) -> Result<Output> {
    anyhow::bail!("ASIO output requires 64-bit Windows.")
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
pub fn asio_control_panel(_: &str) -> Result<()> {
    anyhow::bail!("ASIO settings require 64-bit Windows.")
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{devices, mixer_devices, open, open_mixer};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{devices, devices as mixer_devices, open, open_mixer};
#[cfg(target_os = "macos")]
mod core_audio;
#[cfg(target_os = "macos")]
pub use core_audio::{devices, devices as mixer_devices, open, open_mixer};

#[derive(Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub backend: &'static str,
    pub device: String,
    pub direct: bool,
    pub reason: Option<String>,
    pub dsd: Option<DsdRoute>,
}

impl Route {
    pub fn is_dop(&self) -> bool {
        self.dsd
            .as_ref()
            .is_some_and(|dsd| dsd.mode == dsd::Mode::Dop)
    }

    pub fn bypasses_plugins(&self) -> bool {
        self.dsd
            .as_ref()
            .is_some_and(|dsd| dsd.mode.bypasses_plugins())
    }
}

#[derive(Clone, Serialize)]
pub struct DsdRoute {
    pub mode: dsd::Mode,
    pub rate: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Pcm,
    DsdPcm,
    Dop,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PcmBackend {
    #[default]
    System,
    Asio,
    Mixer,
}

impl PcmBackend {
    pub fn dsd_mode(self, mode: dsd::Mode) -> dsd::Mode {
        if self == Self::Mixer {
            dsd::Mode::Pcm
        } else {
            mode
        }
    }
}

pub trait Sink {
    fn write(&mut self, data: &[u8]) -> Result<usize>;
    fn padding(&self) -> Result<u64>;
    fn finish(&mut self) -> Result<()>;

    fn can_reuse(&self) -> bool {
        false
    }

    fn prepare_reuse(&mut self) -> bool {
        false
    }
}

pub struct Output {
    pub sink: Box<dyn Sink>,
    pub encoding: Encoding,
    pub route: Route,
}

#[derive(Clone, Copy, Debug)]
pub enum Encoding {
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    DsdBytes,
    #[cfg(all(windows, target_pointer_width = "64"))]
    AsioPcm(asio::PcmSample),
    I16,
    I24Packed,
    #[cfg(target_os = "linux")]
    I24RightAligned,
    I32,
    F32,
}

impl Encoding {
    pub fn bytes(self) -> usize {
        match self {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            Self::DsdBytes => 1,
            #[cfg(all(windows, target_pointer_width = "64"))]
            Self::AsioPcm(sample) => sample.bytes(),
            Self::I16 => 2,
            Self::I24Packed => 3,
            _ => 4,
        }
    }

    pub fn encode(self, samples: &[i32], format: Format, output: &mut Vec<u8>) {
        output.clear();
        output.reserve(samples.len() * self.bytes());
        match self {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            Self::DsdBytes => output.extend(samples.iter().map(|word| word.to_be_bytes()[0])),
            #[cfg(all(windows, target_pointer_width = "64"))]
            Self::AsioPcm(sample) => {
                sample.encode(samples, format, output);
                return;
            }
            Self::I16 => samples
                .iter()
                .for_each(|&word| output.extend_from_slice(&((word >> 16) as i16).to_le_bytes())),
            Self::I24Packed => samples
                .iter()
                .for_each(|word| output.extend_from_slice(&word.to_le_bytes()[1..])),
            #[cfg(target_os = "linux")]
            Self::I24RightAligned => samples
                .iter()
                .for_each(|word| output.extend_from_slice(&(word >> 8).to_le_bytes())),
            _ => samples
                .iter()
                .for_each(|word| output.extend_from_slice(&word.to_le_bytes())),
        }
        debug_assert_eq!(format.floating, matches!(self, Self::F32));
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn unavailable_format(format: Format) -> String {
    if format.floating {
        "This track decodes to floating-point PCM.".into()
    } else {
        format!(
            "Direct playback supports 16-bit and 24-bit PCM. This track is {}-bit.",
            format.depth
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_pcm_packing_preserves_sign_and_useful_bits() {
        let mut bytes = Vec::new();
        let mut format = Format {
            rate: 192_000,
            channels: 2,
            mask: 3,
            depth: 24,
            floating: false,
        };
        let words = [i32::MIN, 0x7f_ff_ff_00, -256, 0x12_34_56_00];
        Encoding::I24Packed.encode(&words, format, &mut bytes);
        assert_eq!(
            bytes,
            [0, 0, 128, 255, 255, 127, 255, 255, 255, 0x56, 0x34, 0x12]
        );
        Encoding::I32.encode(&words, format, &mut bytes);
        assert_eq!(
            bytes,
            [
                0, 0, 0, 128, 0, 255, 255, 127, 0, 255, 255, 255, 0, 0x56, 0x34, 0x12
            ]
        );
        #[cfg(target_os = "linux")]
        {
            Encoding::I24RightAligned.encode(&words, format, &mut bytes);
            assert_eq!(
                bytes,
                [
                    0, 0, 128, 255, 255, 255, 127, 0, 255, 255, 255, 255, 0x56, 0x34, 0x12, 0
                ]
            );
        }
        format.depth = 16;
        Encoding::I16.encode(
            &[i32::MIN, 0x7fff_0000, -65536, 0x1234_0000],
            format,
            &mut bytes,
        );
        assert_eq!(bytes, [0, 128, 255, 127, 255, 255, 0x34, 0x12]);
    }
}
