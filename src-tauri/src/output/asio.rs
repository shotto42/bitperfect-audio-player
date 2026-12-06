use std::{
    cell::Cell,
    ffi::c_void,
    ops::Range,
    ptr::{self, NonNull},
    slice,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use dsd_file::DSD_SILENCE;
use rtrb::{Consumer, Producer, RingBuffer};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, GetDesktopWindow, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        },
    },
    core::{GUID, HRESULT},
};

use super::{Device, Encoding, Output, Route, Sink};
use crate::media::Format;

const ASIO_OK: i32 = 0;
const ASIO_FUTURE_OK: i32 = 0x3f48_47a0;
const SET_IO_FORMAT: i32 = 0x2311_1961;
const IO_FORMAT_PCM: i32 = 0;
const IO_FORMAT_DSD: i32 = 1;
const SAMPLE_DSD_LSB: i32 = 32;
const SAMPLE_DSD_MSB: i32 = 33;

const SELECTOR_SUPPORTED: i32 = 1;
const ENGINE_VERSION: i32 = 2;
const RESET_REQUEST: i32 = 3;
const BUFFER_SIZE_CHANGE: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcmSample {
    Signed {
        bits: u8,
        bytes: u8,
        big_endian: bool,
    },
    Float {
        bytes: u8,
        big_endian: bool,
    },
}

impl PcmSample {
    fn from_driver(sample_type: i32) -> Result<Self> {
        let big_endian = sample_type < 16;
        let sample = match sample_type {
            0 | 16 => Self::Signed {
                bits: 16,
                bytes: 2,
                big_endian,
            },
            1 | 17 => Self::Signed {
                bits: 24,
                bytes: 3,
                big_endian,
            },
            2 | 18 => Self::Signed {
                bits: 32,
                bytes: 4,
                big_endian,
            },
            3 | 19 => Self::Float {
                bytes: 4,
                big_endian,
            },
            4 | 20 => Self::Float {
                bytes: 8,
                big_endian,
            },
            8..=11 | 24..=27 => Self::Signed {
                bits: [16, 18, 20, 24][(sample_type % 8) as usize],
                bytes: 4,
                big_endian,
            },
            other => bail!(
                "The ASIO driver did not provide a supported PCM format (sample format {other})"
            ),
        };
        Ok(sample)
    }

    pub fn bytes(self) -> usize {
        match self {
            Self::Signed { bytes, .. } | Self::Float { bytes, .. } => usize::from(bytes),
        }
    }

    fn preserves(self, source: Format) -> bool {
        match self {
            Self::Signed { bits, .. } => !source.floating && u32::from(bits) >= source.depth,
            Self::Float { bytes, .. } => source.floating || bytes == 8 || source.depth <= 24,
        }
    }

    pub fn encode(self, samples: &[i32], source: Format, output: &mut Vec<u8>) {
        const SCALE: f64 = 2_147_483_648.0;
        match self {
            Self::Signed {
                bits,
                bytes,
                big_endian,
            } => {
                for &word in samples {
                    let word = if source.floating {
                        (f64::from(f32::from_bits(word as u32)) * SCALE).round() as i32
                    } else {
                        word
                    };
                    let sample = word >> (32 - bits);
                    let bytes = usize::from(bytes);
                    if big_endian {
                        output.extend_from_slice(&sample.to_be_bytes()[4 - bytes..]);
                    } else {
                        output.extend_from_slice(&sample.to_le_bytes()[..bytes]);
                    }
                }
            }
            Self::Float { bytes, big_endian } => {
                for &word in samples {
                    let sample = if source.floating {
                        f64::from(f32::from_bits(word as u32))
                    } else {
                        f64::from(word) / SCALE
                    };
                    let bits = if bytes == 4 {
                        u64::from((sample as f32).to_bits())
                    } else {
                        sample.to_bits()
                    };
                    let bytes = usize::from(bytes);
                    if big_endian {
                        output.extend_from_slice(&bits.to_be_bytes()[8 - bytes..]);
                    } else {
                        output.extend_from_slice(&bits.to_le_bytes()[..bytes]);
                    }
                }
            }
        }
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    // An ASIO driver's runtime class identifier also serves as its interface identifier.
    fn CoCreateInstance(
        class: *const GUID,
        outer: *mut c_void,
        context: u32,
        interface: *const GUID,
        instance: *mut *mut DriverObject,
    ) -> HRESULT;
}

#[repr(C)]
struct DriverObject {
    vtable: *const DriverVtable,
}

type DriverCall = unsafe extern "system" fn(*mut DriverObject) -> i32;

// ASIO's C++ methods use the Windows ABI on 64-bit Windows. Unused slots
// retain their positions after the three IUnknown methods.
#[repr(C)]
struct DriverVtable {
    _query_interface: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(*mut DriverObject) -> u32,
    init: unsafe extern "system" fn(*mut DriverObject, *mut c_void) -> i32,
    _get_name: usize,
    _get_version: usize,
    _get_error_message: usize,
    start: DriverCall,
    stop: DriverCall,
    channels: unsafe extern "system" fn(*mut DriverObject, *mut i32, *mut i32) -> i32,
    _get_latencies: usize,
    buffer_size:
        unsafe extern "system" fn(*mut DriverObject, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    _can_sample_rate: usize,
    get_sample_rate: unsafe extern "system" fn(*mut DriverObject, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut DriverObject, f64) -> i32,
    _get_clock_sources: usize,
    _set_clock_source: usize,
    _get_sample_position: usize,
    channel_info: unsafe extern "system" fn(*mut DriverObject, *mut ChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(
        *mut DriverObject,
        *mut BufferInfo,
        i32,
        i32,
        *mut Callbacks,
    ) -> i32,
    dispose_buffers: DriverCall,
    control_panel: DriverCall,
    future: unsafe extern "system" fn(*mut DriverObject, i32, *mut c_void) -> i32,
    output_ready: DriverCall,
}

#[repr(C)]
struct ChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    group: i32,
    sample_type: i32,
    name: [u8; 32],
}

#[repr(C)]
struct BufferInfo {
    is_input: i32,
    channel: i32,
    buffers: [*mut u8; 2],
}

#[repr(C)]
struct Callbacks {
    buffer_switch: extern "C" fn(i32, i32),
    sample_rate_changed: extern "C" fn(f64),
    message: extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time_info: extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

#[repr(C)]
struct IoFormat {
    format_type: i32,
    reserved: [u8; 508],
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // Only constructed after COM initializes on the playback thread.
        unsafe { CoUninitialize() };
    }
}

struct Session;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static STREAM_RATE: AtomicU32 = AtomicU32::new(0);
static RESET: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static SWITCHES: AtomicU64 = AtomicU64::new(0);
static CALLBACK: Mutex<Option<CallbackState>> = Mutex::new(None);

impl Session {
    fn acquire() -> Result<Self> {
        ensure!(
            ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok(),
            "An ASIO stream is already open"
        );
        Ok(Self)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

struct Driver {
    object: NonNull<DriverObject>,
    buffers: Vec<BufferInfo>,
    callbacks: Box<Callbacks>,
    prepared: bool,
    started: bool,
    _apartment: Apartment,
    _session: Session,
}

impl Driver {
    fn open(clsid: GUID) -> Result<Self> {
        let session = Session::acquire()?;
        // ASIO drivers can require their creating thread to be a COM STA.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let apartment = Apartment;
        let mut object = ptr::null_mut();
        // The driver pointer and the vtable remain valid until Release on this thread.
        unsafe {
            CoCreateInstance(
                &clsid,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER.0,
                &clsid,
                &mut object,
            )
            .ok()
            .context("Could not load the ASIO driver")?;
        }
        let driver = Self {
            object: NonNull::new(object).context("The ASIO driver returned no interface")?,
            buffers: Vec::new(),
            callbacks: Box::new(Callbacks {
                buffer_switch,
                sample_rate_changed,
                message,
                buffer_switch_time_info,
            }),
            prepared: false,
            started: false,
            _apartment: apartment,
            _session: session,
        };
        // No driver window is used by Bitstream. Supply a valid Windows system window.
        ensure!(
            unsafe { (driver.api().init)(object, GetDesktopWindow().0) } != 0,
            "The ASIO driver could not initialize. Check that the DAC is connected and restart Windows if the driver was just installed."
        );
        Ok(driver)
    }

    fn api(&self) -> &DriverVtable {
        // COM returned a valid reference to this interface.
        unsafe { &*self.object.as_ref().vtable }
    }

    fn prepare(
        &mut self,
        format: Format,
        native_dsd: bool,
    ) -> Result<(usize, Vec<Channel>, Encoding)> {
        let object = self.object.as_ptr();
        let stream_rate = if native_dsd {
            format.rate * 8
        } else {
            format.rate
        };
        let channels = format.channels;
        let format_type = if native_dsd {
            IO_FORMAT_DSD
        } else {
            IO_FORMAT_PCM
        };
        let mut mode = IoFormat {
            format_type,
            reserved: [0; 508],
        };
        let mut rate = 0.0;
        let (mut inputs, mut outputs) = (0, 0);
        let (mut minimum, mut maximum, mut preferred, mut granularity) = (0, 0, 0, 0);
        // All out parameters use the ASIO ABI and remain writable until the call returns.
        unsafe {
            let result =
                (self.api().future)(object, SET_IO_FORMAT, ptr::from_mut(&mut mode).cast());
            if native_dsd {
                ensure!(
                    result == ASIO_FUTURE_OK && mode.format_type == IO_FORMAT_DSD,
                    "The selected ASIO driver did not enable native DSD (ASIO {result})."
                );
            }
            // PCM-only drivers can omit the format switch. Their prepared channel
            // types are checked below before touching any output buffer.
            let set = (self.api().set_sample_rate)(object, f64::from(stream_rate));
            check(
                set,
                &format!("The ASIO driver rejected {stream_rate} Hz playback"),
            )?;
            check(
                (self.api().get_sample_rate)(object, &mut rate),
                "Could not read the ASIO sample rate",
            )?;
            ensure!(
                (rate - f64::from(stream_rate)).abs() < 0.5,
                "The ASIO driver reported {rate} Hz for a {stream_rate} Hz stream"
            );
            check(
                (self.api().channels)(object, &mut inputs, &mut outputs),
                "Could not read the ASIO channel layout",
            )?;
            check(
                (self.api().buffer_size)(
                    object,
                    &mut minimum,
                    &mut maximum,
                    &mut preferred,
                    &mut granularity,
                ),
                "Could not read the ASIO buffer size",
            )?;
        }
        ensure!(
            outputs >= channels as i32,
            "The ASIO driver has only {outputs} output channels for this {channels}-channel track"
        );
        ensure!(
            preferred > 0 && preferred <= stream_rate as i32 && (!native_dsd || preferred % 8 == 0),
            "The ASIO driver returned an invalid buffer size ({preferred})"
        );
        self.buffers = (0..channels as i32)
            .map(|channel| BufferInfo {
                is_input: 0,
                channel,
                buffers: [ptr::null_mut(); 2],
            })
            .collect();
        STREAM_RATE.store(stream_rate, Ordering::Release);
        RESET.store(false, Ordering::Release);
        let create_buffers = self.api().create_buffers;
        // Both argument arrays live until after DisposeBuffers.
        check(
            unsafe {
                create_buffers(
                    object,
                    self.buffers.as_mut_ptr(),
                    channels as i32,
                    preferred,
                    self.callbacks.as_mut(),
                )
            },
            "Could not create ASIO output buffers",
        )?;
        self.prepared = true;
        // The ASIO size and rate count individual bits. The two supported
        // DSD sample formats store eight consecutive samples in each byte.
        let period = if native_dsd {
            preferred as usize / 8
        } else {
            preferred as usize
        };
        let mut planes = Vec::with_capacity(channels as usize);
        let mut pcm_sample = None;
        for buffer in &self.buffers {
            let mut info = ChannelInfo {
                channel: buffer.channel,
                is_input: 0,
                is_active: 0,
                group: 0,
                sample_type: -1,
                name: [0; 32],
            };
            // Ask after creation because some drivers expose the final format only when prepared.
            check(
                unsafe { (self.api().channel_info)(object, &mut info) },
                "Could not read the ASIO sample format",
            )?;
            let (reverse_dsd_bits, silence, sample_bytes) = if native_dsd {
                match info.sample_type {
                    SAMPLE_DSD_LSB => (true, DSD_SILENCE.reverse_bits(), 1),
                    SAMPLE_DSD_MSB => (false, DSD_SILENCE, 1),
                    other => bail!(
                        "The ASIO driver did not provide packed one-bit DSD (sample format {other})"
                    ),
                }
            } else {
                let sample = PcmSample::from_driver(info.sample_type)?;
                ensure!(
                    pcm_sample.is_none_or(|current| current == sample),
                    "The ASIO output channels use different PCM formats"
                );
                pcm_sample = Some(sample);
                (false, 0, sample.bytes())
            };
            ensure!(
                buffer.buffers.iter().all(|ptr| !ptr.is_null()),
                "The ASIO driver returned an incomplete output buffer"
            );
            let channel = Channel {
                buffers: buffer.buffers,
                reverse_dsd_bits,
                silence,
            };
            // These are the newly allocated, stopped driver's buffers for this channel.
            unsafe {
                for plane in channel.buffers {
                    plane.write_bytes(channel.silence, period * sample_bytes);
                }
            }
            planes.push(channel);
        }
        Ok((
            period,
            planes,
            pcm_sample.map_or(Encoding::DsdBytes, Encoding::AsioPcm),
        ))
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let object = self.object.as_ptr();
        // Stop the callback before removing its access to the driver-owned planes.
        unsafe {
            if self.started {
                (self.api().stop)(object);
            }
            *CALLBACK.lock().unwrap_or_else(|error| error.into_inner()) = None;
            if self.prepared {
                (self.api().dispose_buffers)(object);
            }
            (self.api().release)(object);
        }
        STREAM_RATE.store(0, Ordering::Release);
    }
}

fn check(code: i32, operation: &str) -> Result<()> {
    ensure!(code == ASIO_OK, "{operation} (ASIO {code})");
    Ok(())
}

pub fn devices() -> Result<Vec<Device>> {
    let root = match windows_registry::LOCAL_MACHINE.open("SOFTWARE\\ASIO") {
        Ok(root) => root,
        Err(error) if error.code() == HRESULT::from_win32(2) => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not list the installed ASIO drivers"),
    };
    let mut list: Vec<_> = root
        .keys()?
        .filter_map(|name| {
            let key = root.open(&name).ok()?;
            let id = key.get_string("CLSID").ok()?;
            GUID::try_from(id.trim_matches(['{', '}'])).ok()?;
            Some(Device { id, name })
        })
        .collect();
    list.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

fn registered_driver(device_id: &str) -> Result<(Driver, String)> {
    ensure!(
        !device_id.is_empty(),
        "Choose an ASIO driver under Audio output."
    );
    let device = devices()?
        .into_iter()
        .find(|device| device.id == device_id)
        .context("The selected ASIO driver is unavailable")?;
    let clsid = GUID::try_from(device.id.trim_matches(['{', '}']))?;
    Ok((Driver::open(clsid)?, device.name))
}

pub fn control_panel(device_id: &str) -> Result<()> {
    let (driver, _) = registered_driver(device_id)?;
    // The driver opens its own settings window on the audio thread's COM apartment.
    check(
        unsafe { (driver.api().control_panel)(driver.object.as_ptr()) },
        "Could not open the ASIO driver's settings",
    )
}

pub fn open(format: Format, device_id: &str, native_dsd: bool) -> Result<Output> {
    let (mut driver, name) = registered_driver(device_id)?;
    let (period, planes, encoding) = driver.prepare(format, native_dsd)?;
    let sample_bytes = encoding.bytes();
    let frame_bytes = format.channels as usize * sample_bytes;
    let capacity = (format.rate as usize / 10).max(3 * period) * frame_bytes;
    let (producer, consumer) = RingBuffer::new(capacity);
    // OutputReady is an optional ASIO notification issued from the callback.
    let ready = unsafe { (driver.api().output_ready)(driver.object.as_ptr()) } == ASIO_OK;
    IN_FLIGHT.store(0, Ordering::Release);
    SWITCHES.store(0, Ordering::Release);
    *CALLBACK.lock().unwrap_or_else(|error| error.into_inner()) = Some(CallbackState {
        consumer,
        planes,
        period,
        sample_bytes,
        queued: [0; 2],
        last_index: None,
        output_ready: ready.then(|| (driver.object.as_ptr(), driver.api().output_ready)),
    });
    let reason = match encoding {
        Encoding::AsioPcm(sample) if !sample.preserves(format) => Some(match sample {
            PcmSample::Signed { bits, .. } => format!("ASIO driver output is {bits}-bit PCM."),
            PcmSample::Float { .. } => "The ASIO driver requires floating-point PCM.".into(),
        }),
        _ => None,
    };
    Ok(Output {
        sink: Box::new(AsioSink {
            driver,
            producer,
            capacity,
            frame_bytes,
            activity: Cell::new((0, Instant::now())),
        }),
        encoding,
        route: Route {
            backend: "ASIO",
            device: name,
            direct: reason.is_none(),
            reason,
            dsd: None,
        },
    })
}

struct AsioSink {
    driver: Driver,
    producer: Producer<u8>,
    capacity: usize,
    frame_bytes: usize,
    activity: Cell<(u64, Instant)>,
}

impl Sink for AsioSink {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let free = self.producer.slots();
        let bytes = (free.min(data.len()) / self.frame_bytes) * self.frame_bytes;
        self.producer
            .push_entire_slice(&data[..bytes])
            .context("Could not queue ASIO audio")?;
        if !self.driver.started && bytes == free {
            self.finish()?;
        }
        Ok(bytes / self.frame_bytes)
    }

    fn padding(&self) -> Result<u64> {
        // Some ASIO drivers use a hidden window on their creating thread.
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        ensure!(
            !RESET.load(Ordering::Acquire),
            "The ASIO driver changed its settings. Restart playback to reopen it."
        );
        if self.driver.started {
            let (last, when) = self.activity.get();
            let switches = SWITCHES.load(Ordering::Acquire);
            if switches != last {
                self.activity.set((switches, Instant::now()));
            } else {
                ensure!(
                    when.elapsed() < Duration::from_secs(2),
                    "The ASIO driver stopped requesting audio"
                );
            }
        }
        let waiting = (self.capacity - self.producer.slots()) / self.frame_bytes;
        Ok((waiting + IN_FLIGHT.load(Ordering::Acquire)) as u64)
    }

    fn finish(&mut self) -> Result<()> {
        if !self.driver.started && self.producer.slots() != self.capacity {
            self.activity.set((0, Instant::now()));
            // The ring and callback state are installed before Start, which can call back inline.
            check(
                unsafe { (self.driver.api().start)(self.driver.object.as_ptr()) },
                "Could not start ASIO playback",
            )?;
            self.driver.started = true;
        }
        Ok(())
    }
}

struct Channel {
    buffers: [*mut u8; 2],
    reverse_dsd_bits: bool,
    silence: u8,
}

struct CallbackState {
    consumer: Consumer<u8>,
    planes: Vec<Channel>,
    period: usize,
    sample_bytes: usize,
    queued: [usize; 2],
    last_index: Option<usize>,
    output_ready: Option<(*mut DriverObject, DriverCall)>,
}

// The driver supplies the buffers for use by this callback. The callback
// mutex serializes access and Driver stops the stream before freeing them.
unsafe impl Send for CallbackState {}

impl CallbackState {
    fn render(&mut self, index: usize) {
        if self.last_index == Some(index) {
            return;
        }
        self.last_index = Some(index);
        let frame_bytes = self.planes.len() * self.sample_bytes;
        let frames = (self.consumer.slots() / frame_bytes).min(self.period);
        let Ok(chunk) = self.consumer.read_chunk(frames * frame_bytes) else {
            return;
        };
        let (first, second) = chunk.as_slices();
        for (i, channel) in self.planes.iter().enumerate() {
            // ASIO gives this callback exclusive access to the indicated plane.
            let dest = unsafe {
                slice::from_raw_parts_mut(channel.buffers[index], self.period * self.sample_bytes)
            };
            let offset = i * self.sample_bytes;
            copy_channel(
                dest,
                channel,
                offset..offset + self.sample_bytes,
                frame_bytes,
                first,
                second,
            );
        }
        self.queued[index] = frames;
        IN_FLIGHT.store(self.queued.iter().sum(), Ordering::Release);
        chunk.commit_all();
        SWITCHES.fetch_add(1, Ordering::Release);
        if let Some((driver, output_ready)) = self.output_ready {
            // The driver advertised this notification and remains alive for the callback.
            unsafe { output_ready(driver) };
        }
    }
}

fn copy_channel(
    dest: &mut [u8],
    channel: &Channel,
    lane: Range<usize>,
    frame_bytes: usize,
    first: &[u8],
    second: &[u8],
) {
    let width = lane.len();
    let frames = first
        .chunks_exact(frame_bytes)
        .chain(second.chunks_exact(frame_bytes));
    let audio_len = (first.len() + second.len()) / frame_bytes * width;
    for (out, frame) in dest[..audio_len].chunks_exact_mut(width).zip(frames) {
        out.copy_from_slice(&frame[lane.clone()]);
    }
    if channel.reverse_dsd_bits {
        for byte in &mut dest[..audio_len] {
            *byte = byte.reverse_bits();
        }
    }
    dest[audio_len..].fill(channel.silence);
}

extern "C" fn buffer_switch(index: i32, _: i32) {
    if matches!(index, 0 | 1)
        && let Ok(mut state) = CALLBACK.try_lock()
        && let Some(state) = state.as_mut()
    {
        state.render(index as usize);
    }
}

extern "C" fn buffer_switch_time_info(time: *mut c_void, index: i32, direct: i32) -> *mut c_void {
    buffer_switch(index, direct);
    time
}

extern "C" fn sample_rate_changed(rate: f64) {
    let expected = STREAM_RATE.load(Ordering::Acquire);
    if expected != 0 && rate != 0.0 && (rate - f64::from(expected)).abs() >= 0.5 {
        RESET.store(true, Ordering::Release);
    }
}

extern "C" fn message(selector: i32, value: i32, _: *mut c_void, _: *mut f64) -> i32 {
    match selector {
        SELECTOR_SUPPORTED => i32::from(matches!(
            value,
            ENGINE_VERSION | RESET_REQUEST | BUFFER_SIZE_CHANGE
        )),
        ENGINE_VERSION => 2,
        RESET_REQUEST | BUFFER_SIZE_CHANGE => {
            RESET.store(true, Ordering::Release);
            1
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asio_planes_keep_dsd_channel_order_and_fill_with_dsd_silence() {
        let first = [0x80, 0x13, 0x34, 0x56];
        let second = [0xab, 0x01];
        let mut left = [0; 5];
        let mut right = [0; 5];
        let mut channel = Channel {
            buffers: [ptr::null_mut(); 2],
            reverse_dsd_bits: true,
            silence: 0x96,
        };
        copy_channel(&mut left, &channel, 0..1, 2, &first, &second);
        channel.reverse_dsd_bits = false;
        channel.silence = 0x69;
        copy_channel(&mut right, &channel, 1..2, 2, &first, &second);
        assert_eq!(left, [0x01, 0x2c, 0xd5, 0x96, 0x96]);
        assert_eq!(right, [0x13, 0x56, 0x01, 0x69, 0x69]);
    }

    #[test]
    fn asio_pcm_preserves_24_bits_across_the_ring_wrap_and_fills_silence() {
        let format = Format {
            rate: 192_000,
            channels: 2,
            mask: 3,
            depth: 24,
            floating: false,
        };
        let words = [0x1234_5600, -256, i32::MIN, 0x7fff_ff00];
        let mut bytes = Vec::new();
        let sample = PcmSample::from_driver(18).unwrap();
        assert!(sample.preserves(format));
        Encoding::AsioPcm(sample).encode(&words, format, &mut bytes);
        let (first, second) = bytes.split_at(8);
        let channel = Channel {
            buffers: [ptr::null_mut(); 2],
            reverse_dsd_bits: false,
            silence: 0,
        };
        let mut plane = [0xff; 12];
        copy_channel(&mut plane, &channel, 0..4, 8, first, second);
        assert_eq!(plane, [0, 0x56, 0x34, 0x12, 0, 0, 0, 0x80, 0, 0, 0, 0]);
        copy_channel(&mut plane, &channel, 4..8, 8, first, second);
        assert_eq!(
            plane,
            [0, 0xff, 0xff, 0xff, 0, 0xff, 0xff, 0x7f, 0, 0, 0, 0]
        );

        Encoding::AsioPcm(PcmSample::from_driver(27).unwrap()).encode(
            &words[..2],
            format,
            &mut bytes,
        );
        assert_eq!(bytes, [0x56, 0x34, 0x12, 0, 0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn asio_pcm_packs_24_bit_input_for_a_16_bit_driver() {
        let format = Format {
            rate: 192_000,
            channels: 2,
            mask: 3,
            depth: 24,
            floating: false,
        };
        let sample = PcmSample::from_driver(16).unwrap();
        let mut bytes = Vec::new();
        assert!(!sample.preserves(format));
        Encoding::AsioPcm(sample).encode(
            &[0x1234_5600, -256, i32::MIN, 0x7fff_ff00],
            format,
            &mut bytes,
        );
        assert_eq!(bytes, [0x34, 0x12, 0xff, 0xff, 0, 0x80, 0xff, 0x7f]);
    }
}
