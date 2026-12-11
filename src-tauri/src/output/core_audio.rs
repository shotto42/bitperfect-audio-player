use std::{
    ffi::{CStr, c_char, c_void},
    ptr::{self, NonNull},
};

use anyhow::{Context, Result, bail, ensure};
use dsd_file::DSD_SILENCE;
use dsd_pcm::dop::MARKERS;

use super::{Device, Encoding, Output, Route, Sink, StreamKind};
use crate::media::Format;

unsafe extern "C" {
    fn bitstream_audio_devices(
        append: unsafe extern "C" fn(*mut c_void, u32, *const c_char, *const c_char),
        context: *mut c_void,
    ) -> i32;
    fn bitstream_audio_default(device: *mut u32) -> i32;
    fn bitstream_audio_direct_transport(device: u32, supported: *mut u32) -> i32;
    fn bitstream_audio_open(
        device: u32,
        rate: u32,
        channels: u32,
        depth: u32,
        floating: u32,
        exclusive: u32,
        dop_silence: *const u8,
        output: *mut *mut c_void,
        error: *mut *const c_char,
    ) -> i32;
    fn bitstream_audio_write(
        output: *mut c_void,
        data: *const u8,
        frames: usize,
        written: *mut usize,
    ) -> i32;
    fn bitstream_audio_padding(output: *mut c_void, frames: *mut u64) -> i32;
    fn bitstream_audio_finish(output: *mut c_void) -> i32;
    fn bitstream_audio_reuse(output: *mut c_void, follows_default: u32) -> i32;
    fn bitstream_audio_close(output: *mut c_void);
}

fn check(status: i32, action: &str) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    let code = status.to_be_bytes();
    if code.iter().all(|byte| matches!(byte, b' '..=b'~')) {
        bail!(
            "{action} (Core Audio status '{}').",
            std::str::from_utf8(&code)?
        );
    }
    bail!("{action} (Core Audio status {status}).");
}

struct Endpoint {
    object: u32,
    device: Device,
}

unsafe extern "C" fn append_device(
    context: *mut c_void,
    object: u32,
    uid: *const c_char,
    name: *const c_char,
) {
    // Enumeration is synchronous. The context and both strings are live for this call.
    let endpoints = unsafe { &mut *context.cast::<Vec<Endpoint>>() };
    let uid = unsafe { CStr::from_ptr(uid) };
    let name = unsafe { CStr::from_ptr(name) };
    if let Ok(id) = uid.to_str() {
        endpoints.push(Endpoint {
            object,
            device: Device {
                id: id.into(),
                name: name.to_string_lossy().into_owned(),
            },
        });
    }
}

fn endpoints() -> Result<Vec<Endpoint>> {
    let mut list = Vec::<Endpoint>::new();
    let status = unsafe { bitstream_audio_devices(append_device, ptr::from_mut(&mut list).cast()) };
    check(status, "Could not list Core Audio outputs")?;
    list.sort_by(|a, b| a.device.name.cmp(&b.device.name));
    Ok(list)
}

pub fn devices() -> Result<Vec<Device>> {
    Ok(endpoints()?
        .into_iter()
        .map(|endpoint| endpoint.device)
        .collect())
}

fn resolve<'a>(endpoints: &'a [Endpoint], uid: &str) -> Result<&'a Endpoint> {
    if uid.is_empty() {
        let mut object = 0;
        let status = unsafe { bitstream_audio_default(&mut object) };
        check(status, "Could not find the default Core Audio output")?;
        return endpoints
            .iter()
            .find(|endpoint| endpoint.object == object)
            .context("No default Core Audio output is available");
    }
    endpoints
        .iter()
        .find(|endpoint| endpoint.device.id == uid)
        .context("The selected Core Audio output is unavailable")
}

pub fn open(format: Format, device_id: &str, stream: StreamKind) -> Result<Output> {
    let dop = stream == StreamKind::Dop;
    ensure!(
        !dop || !device_id.is_empty(),
        "DoP requires a named Core Audio output"
    );
    let endpoints = endpoints()?;
    let endpoint = resolve(&endpoints, device_id)?;
    let mut direct_transport = 0;
    let status =
        unsafe { bitstream_audio_direct_transport(endpoint.object, &mut direct_transport) };
    check(status, "Could not identify the Core Audio device transport")?;
    if direct_transport == 0 {
        ensure!(!dop, "DoP requires exclusive Core Audio output");
        let mut output = open_endpoint(endpoint, format, false, false, false)?;
        output.route.reason = Some("This Core Audio device uses shared playback.".into());
        return Ok(output);
    }

    let output = open_endpoint(endpoint, format, true, device_id.is_empty(), dop);
    if dop {
        return output;
    }
    output.with_context(|| {
        format!(
            "{} could not play {}-bit / {} Hz PCM directly. Choose OS audio mixer for shared playback.",
            endpoint.device.name, format.depth, format.rate
        )
    })
}

pub fn open_mixer(format: Format, device_id: &str, stream: StreamKind) -> Result<Output> {
    ensure!(stream != StreamKind::Dop, "DoP requires direct output");
    open_endpoint(
        resolve(&endpoints()?, device_id)?,
        format,
        false,
        false,
        false,
    )
}

fn open_endpoint(
    endpoint: &Endpoint,
    format: Format,
    exclusive: bool,
    follows_default: bool,
    dop: bool,
) -> Result<Output> {
    let encoding = if exclusive {
        ensure!(
            !format.floating && (format.direct() || format.depth == 32),
            "Direct Core Audio requires 16-, 24-, or 32-bit integer PCM"
        );
        ensure!(
            (1..=2).contains(&format.channels),
            "Direct Core Audio requires mono or stereo PCM"
        );
        match format.depth {
            16 => Encoding::I16,
            24 => Encoding::I24Packed,
            _ => Encoding::I32,
        }
    } else if format.floating {
        Encoding::F32
    } else {
        Encoding::I32
    };
    let mut raw = ptr::null_mut();
    let mut error = ptr::null();
    let dop_silence = dop.then(|| MARKERS.map(|marker| [DSD_SILENCE, DSD_SILENCE, marker]));
    // The shim copies the silence samples and owns partial opens.
    let status = unsafe {
        bitstream_audio_open(
            endpoint.object,
            format.rate,
            format.channels,
            format.depth,
            u32::from(format.floating),
            u32::from(exclusive),
            dop_silence
                .as_ref()
                .map_or(ptr::null(), |samples| samples.as_ptr().cast()),
            &mut raw,
            &mut error,
        )
    };
    if status != 0 {
        let action = unsafe { CStr::from_ptr(error) }.to_string_lossy();
        check(status, &action)?;
    }
    let sink = CoreAudioSink {
        raw: NonNull::new(raw).context("Core Audio returned no playback stream")?,
        frame_bytes: format.channels as usize * encoding.bytes(),
        reusable: exclusive && !dop,
        follows_default,
    };
    Ok(Output {
        sink: Box::new(sink),
        encoding,
        route: Route {
            backend: if exclusive {
                "Core Audio exclusive"
            } else {
                "Core Audio shared"
            },
            device: endpoint.device.name.clone(),
            direct: exclusive,
            reason: None,
            dsd: None,
        },
    })
}

struct CoreAudioSink {
    raw: NonNull<c_void>,
    frame_bytes: usize,
    reusable: bool,
    follows_default: bool,
}

impl Sink for CoreAudioSink {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let mut written = 0;
        // The worker is the sole writer and the shim copies whole frames before returning.
        let status = unsafe {
            bitstream_audio_write(
                self.raw.as_ptr(),
                data.as_ptr(),
                data.len() / self.frame_bytes,
                &mut written,
            )
        };
        check(status, "Could not queue Core Audio samples")?;
        Ok(written)
    }

    fn padding(&self) -> Result<u64> {
        let mut frames = 0;
        let status = unsafe { bitstream_audio_padding(self.raw.as_ptr(), &mut frames) };
        check(
            status,
            "The Core Audio output stopped or changed format. Restart playback to reopen it",
        )?;
        Ok(frames)
    }

    fn finish(&mut self) -> Result<()> {
        let status = unsafe { bitstream_audio_finish(self.raw.as_ptr()) };
        check(status, "Could not drain Core Audio playback")
    }

    fn can_reuse(&self) -> bool {
        self.reusable
    }

    fn prepare_reuse(&mut self) -> bool {
        self.reusable
            && unsafe { bitstream_audio_reuse(self.raw.as_ptr(), u32::from(self.follows_default)) }
                == 0
    }
}

impl Drop for CoreAudioSink {
    fn drop(&mut self) {
        // Closing stops native callbacks before releasing their buffers and state.
        unsafe { bitstream_audio_close(self.raw.as_ptr()) };
    }
}
