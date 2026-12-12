use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    dsd::{self, DsdFile, Mode as DsdMode, PcmRate},
    media::{Block, Format, Source},
    output::{self, DsdRoute, Output, PcmBackend, Route, StreamKind},
    plugin::{BLOCK_FRAMES, Plugin, PluginDefinition, PluginView, SpectrumFormat, process_chain},
    plugin_catalog::{PluginCatalog, PluginCatalogWatcher},
};

mod read_ahead;
use read_ahead::{Read, ReadAhead};

const STATE_INTERVAL: Duration = Duration::from_millis(75);
const SCOPE_INTERVAL: Duration = Duration::from_millis(30);
const AUDIO_POLL: Duration = Duration::from_millis(2);
const OUTPUT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_ACTIVE_PLUGINS: usize = 15;

#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    #[default]
    Idle,
    Opening,
    Playing,
    Paused,
    Ended,
    Error,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    request_id: u32,
    status: Status,
    position: f64,
    route: Option<Route>,
    #[serde(skip)]
    spectrum_format: Option<SpectrumFormat>,
    effect_active: bool,
    error: Option<String>,
    plugin_directory: Option<String>,
    plugin_catalog_errors: Vec<String>,
    available_plugins: Vec<PluginView>,
    plugins: Vec<PluginView>,
    notice: Option<(u32, String)>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivePluginView {
    pub plugin: PluginView,
    stage: usize,
    pub playing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    spectrum_format: Option<SpectrumFormat>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Control {
    Pause,
    Resume,
    Stop,
    ReleaseOutput,
    Seek {
        seconds: f64,
    },
    Device {
        id: String,
    },
    #[serde(alias = "dsdMode")]
    OutputSettings {
        mode: DsdMode,
        device: Option<String>,
        #[serde(rename = "asioDevice")]
        asio_device: Option<String>,
        #[serde(rename = "pcmRate")]
        pcm_rate: Option<PcmRate>,
        #[serde(rename = "pcmBackend")]
        pcm_backend: Option<PcmBackend>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PluginAction {
    Activate { id: u32, before: Option<u32> },
    Move { id: u32, before: Option<u32> },
    Remove { id: u32 },
    Param { id: u32, index: usize, value: f32 },
}

pub enum Message {
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    Shutdown(Sender<()>),
    Play {
        request_id: u32,
        path: PathBuf,
        device: String,
        dsd_mode: DsdMode,
        asio_device: String,
        pcm_rate: PcmRate,
        pcm_backend: PcmBackend,
    },
    Control(u32, Control),
    AsioSettings(String),
    PluginCatalog(PluginCatalog),
    Plugin(PluginAction),
    SpectrumAveraging {
        id: u32,
        frames: usize,
    },
    SpectrumPeakHold {
        id: u32,
        capture: Option<String>,
    },
}

pub struct Player {
    tx: Sender<Message>,
    snapshot: Arc<Mutex<Snapshot>>,
}

impl Player {
    pub fn spawn() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let shared = Arc::clone(&snapshot);
        thread::Builder::new()
            .name("bitstream-audio".into())
            .spawn(move || {
                Worker {
                    shared,
                    state: Snapshot::default(),
                    active: None,
                    held_output: None,
                    track: None,
                    available_plugins: Vec::new(),
                    plugins: Vec::new(),
                    plugin_id: 0,
                    notice_id: 0,
                }
                .run(rx);
            })?;
        Ok(Self { tx, snapshot })
    }

    pub fn send(&self, message: Message) -> Result<()> {
        self.tx
            .send(message)
            .map_err(|_| anyhow::anyhow!("The playback worker has closed"))
    }

    #[cfg(all(feature = "desktop", target_os = "macos"))]
    pub fn shutdown(&self) {
        let (done, finished) = mpsc::channel();
        if self.send(Message::Shutdown(done)).is_ok() {
            let _ = finished.recv_timeout(Duration::from_secs(3));
        }
    }

    pub fn watch_plugins(&self, folder: PathBuf) -> std::io::Result<PluginCatalogWatcher> {
        let tx = self.tx.clone();
        PluginCatalogWatcher::spawn(folder, move |catalog| {
            tx.send(Message::PluginCatalog(catalog)).is_ok()
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().expect("player snapshot mutex").clone()
    }

    pub fn active_plugin(&self, id: u32) -> Option<ActivePluginView> {
        let snapshot = self.snapshot.lock().expect("player snapshot mutex");
        let (index, plugin) = snapshot
            .plugins
            .iter()
            .enumerate()
            .find(|(_, plugin)| plugin.id == id)?;
        Some(ActivePluginView {
            plugin: plugin.clone(),
            stage: index + 1,
            playing: snapshot.status == Status::Playing && !snapshot.bypasses_plugins(),
            spectrum_format: snapshot.spectrum_format.filter(|_| plugin.spectrum || plugin.name == "Room Correction EQ"),
        })
    }

    #[cfg(feature = "desktop")]
    pub fn plugin_peak_levels(&self, id: u32) -> Option<crate::plugin::PeakLevelsFrame> {
        let snapshot = self.snapshot.lock().expect("player snapshot mutex");
        let plugin = snapshot.plugins.iter().find(|plugin| plugin.id == id)?;
        let playing = snapshot.status == Status::Playing && !snapshot.bypasses_plugins();
        plugin.take_peak_levels(playing && plugin.error.is_none())
    }
}

struct Selected {
    path: PathBuf,
    device: String,
    dsd_mode: DsdMode,
    asio_device: String,
    pcm_rate: PcmRate,
    pcm_backend: PcmBackend,
}

impl Selected {
    fn open_pcm(
        &self,
        format: Format,
        stream: StreamKind,
        held: Option<HeldOutput>,
    ) -> Result<Output> {
        if let Some(mut held) = held
            && self.pcm_backend == PcmBackend::System
            && self.device == held.device
            && format == held.format
            && held.output.sink.prepare_reuse()
        {
            held.output.route.dsd = None;
            held.output.route.reason = None;
            return Ok(held.output);
        }
        match self.pcm_backend {
            PcmBackend::System => output::open(format, &self.device, stream),
            PcmBackend::Asio => output::open_asio(format, &self.asio_device, false),
            PcmBackend::Mixer => output::open_mixer(format, &self.device, stream),
        }
    }
}

struct HeldOutput {
    output: Output,
    format: Format,
    device: String,
    until: Instant,
}

struct Worker {
    shared: Arc<Mutex<Snapshot>>,
    state: Snapshot,
    active: Option<Playback>,
    held_output: Option<HeldOutput>,
    track: Option<Selected>,
    available_plugins: Vec<Arc<PluginDefinition>>,
    plugins: Vec<Plugin>,
    plugin_id: u32,
    notice_id: u32,
}

impl Worker {
    fn run(&mut self, commands: Receiver<Message>) {
        let mut last_publish = Instant::now();
        loop {
            if self
                .held_output
                .as_ref()
                .is_some_and(|held| Instant::now() >= held.until)
            {
                self.held_output = None;
            }
            let command = if self.active.is_some() {
                match commands.try_recv() {
                    Ok(command) => Some(command),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            } else if let Some(held) = &self.held_output {
                match commands.recv_timeout(held.until.saturating_duration_since(Instant::now())) {
                    Ok(command) => Some(command),
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            } else {
                match commands.recv() {
                    Ok(command) => Some(command),
                    Err(_) => return,
                }
            };
            if let Some(command) = command {
                if !self.handle_and_publish(command) {
                    return;
                }
                last_publish = Instant::now();
                continue;
            }

            let mut stalled = false;
            if let Some(active) = self.active.as_mut() {
                match active.step(&mut self.plugins) {
                    Ok(Step::Ended) => {
                        self.state.position = active.position();
                        self.hold_output();
                        self.state.status = Status::Ended;
                        self.publish();
                    }
                    Ok(result) => stalled = result == Step::Waiting,
                    Err(error) => {
                        self.fail(error);
                        self.publish();
                    }
                }
            }
            let interval = if !self.state.bypasses_plugins()
                && self.plugins.iter().any(|plugin| {
                    (plugin.view.scope || plugin.view.spectrum) && plugin.view.error.is_none()
                }) {
                SCOPE_INTERVAL
            } else {
                STATE_INTERVAL
            };
            if last_publish.elapsed() >= interval {
                self.publish();
                last_publish = Instant::now();
            }
            if stalled {
                match commands.recv_timeout(AUDIO_POLL) {
                    Ok(command) => {
                        if !self.handle_and_publish(command) {
                            return;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                }
            }
        }
    }

    fn handle_and_publish(&mut self, command: Message) -> bool {
        match self.handle(command) {
            Ok(false) => return false,
            Ok(true) => (),
            Err(error) => self.fail(error),
        }
        self.publish();
        true
    }

    fn handle(&mut self, command: Message) -> Result<bool> {
        match command {
            #[cfg(all(feature = "desktop", target_os = "macos"))]
            Message::Shutdown(done) => {
                // Release exclusive audio and restore the device before exiting.
                self.active = None;
                self.held_output = None;
                let _ = done.send(());
                return Ok(false);
            }
            Message::Play {
                request_id,
                path,
                device,
                dsd_mode,
                asio_device,
                pcm_rate,
                pcm_backend,
            } => {
                self.hold_output();
                self.state.request_id = request_id;
                self.state.spectrum_format = None;
                self.track = Some(Selected {
                    path,
                    device,
                    dsd_mode: pcm_backend.dsd_mode(dsd_mode),
                    asio_device,
                    pcm_rate,
                    pcm_backend,
                });
                self.start(0.0)?;
            }
            Message::Control(request_id, control) if self.state.request_id == request_id => {
                match control {
                    Control::Pause if self.active.is_some() => {
                        self.state.position = self.stop_at_position()?;
                        self.state.status = Status::Paused;
                    }
                    Control::Resume if self.state.status == Status::Paused => {
                        self.start(self.state.position)?
                    }
                    Control::Stop => {
                        self.active = None;
                        self.held_output = None;
                        self.track = None;
                        self.state.position = 0.0;
                        self.state.status = Status::Idle;
                        self.state.route = None;
                        self.state.spectrum_format = None;
                        self.state.error = None;
                    }
                    Control::ReleaseOutput if self.state.status == Status::Ended => {
                        self.held_output = None;
                    }
                    Control::Seek { seconds } => {
                        ensure!(
                            seconds.is_finite() && seconds >= 0.0,
                            "Invalid seek position"
                        );
                        if self.active.is_some() {
                            self.hold_output();
                            self.start(seconds)?;
                        } else if matches!(self.state.status, Status::Paused | Status::Ended) {
                            self.held_output = None;
                            self.state.position = seconds;
                            self.state.status = Status::Paused;
                        }
                    }
                    Control::Device { id } => {
                        if let Some(track) = &mut self.track {
                            track.device = id;
                            if self
                                .state
                                .route
                                .as_ref()
                                .is_some_and(|route| route.backend == "ASIO")
                            {
                                return Ok(true);
                            } else if self.active.is_some() {
                                let position = self.stop_at_position()?;
                                self.start(position)?;
                            } else {
                                self.held_output = None;
                                self.state.route = None;
                            }
                        }
                    }
                    Control::OutputSettings {
                        mode,
                        device,
                        asio_device,
                        pcm_rate,
                        pcm_backend,
                    } => {
                        if let Some(track) = &mut self.track {
                            let dsd = dsd::is_dsd(&track.path);
                            let current_dsd = self
                                .state
                                .route
                                .as_ref()
                                .and_then(|route| route.dsd.as_ref());
                            let uses_pcm = !dsd
                                || current_dsd.map_or(track.dsd_mode != DsdMode::Native, |route| {
                                    route.mode == DsdMode::Pcm
                                });
                            let backend = pcm_backend.unwrap_or(track.pcm_backend);
                            let mode = backend.dsd_mode(mode);
                            let uses_asio = (dsd && mode == DsdMode::Native)
                                || (uses_pcm && backend == PcmBackend::Asio);
                            let uses_device = (dsd && mode == DsdMode::Dop)
                                || (uses_pcm && backend != PcmBackend::Asio);
                            let changed = (dsd && track.dsd_mode != mode)
                                || (uses_pcm && backend != track.pcm_backend)
                                || (uses_device
                                    && device.as_ref().is_some_and(|id| *id != track.device))
                                || (dsd
                                    && uses_pcm
                                    && pcm_rate.is_some_and(|rate| rate != track.pcm_rate))
                                || (uses_asio
                                    && asio_device
                                        .as_ref()
                                        .is_some_and(|id| *id != track.asio_device));
                            track.dsd_mode = mode;
                            track.pcm_backend = backend;
                            if let Some(id) = device {
                                track.device = id;
                            }
                            if let Some(id) = asio_device {
                                track.asio_device = id;
                            }
                            if let Some(rate) = pcm_rate {
                                track.pcm_rate = rate;
                            }
                            if changed {
                                if self.active.is_some() || self.state.status == Status::Error {
                                    let position = self.stop_at_position()?;
                                    self.start(position)?;
                                } else {
                                    self.held_output = None;
                                    self.state.route = None;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Message::Control(_, _) => {}
            Message::AsioSettings(device) => {
                if self.active.is_some() {
                    self.state.position = self.stop_at_position()?;
                    self.state.status = Status::Paused;
                    self.publish();
                }
                if let Err(error) = output::asio_control_panel(&device) {
                    self.notice(error);
                }
            }
            Message::PluginCatalog(catalog) => {
                self.state.plugin_directory = catalog.directory;
                self.state.plugin_catalog_errors = catalog.errors;
                self.state.available_plugins = catalog
                    .plugins
                    .iter()
                    .map(|plugin| plugin.view.clone())
                    .collect();
                self.available_plugins = catalog.plugins;
            }
            Message::Plugin(action) => {
                if let Err(error) = self.plugin_action(action) {
                    self.notice(error);
                }
            }
            Message::SpectrumAveraging { id, frames } => {
                if let Some(plugin) = self.plugins.iter_mut().find(|plugin| plugin.view.id == id)
                    && let Err(error) = plugin.set_spectrum_averaging(frames)
                {
                    self.notice(error);
                }
            }
            Message::SpectrumPeakHold { id, capture } => {
                if let Some(plugin) = self.plugins.iter_mut().find(|plugin| plugin.view.id == id)
                    && let Err(error) = plugin.set_spectrum_peak_hold(capture)
                {
                    self.notice(error);
                }
            }
        }
        Ok(true)
    }

    fn notice(&mut self, error: anyhow::Error) {
        self.notice_id = self.notice_id.wrapping_add(1);
        self.state.notice = Some((self.notice_id, format!("{error:#}")));
    }

    fn plugin_action(&mut self, action: PluginAction) -> Result<()> {
        match action {
            PluginAction::Activate { id, before } => {
                ensure!(
                    self.plugins.len() < MAX_ACTIVE_PLUGINS,
                    "The chain supports up to {MAX_ACTIVE_PLUGINS} active plugins."
                );
                let definition = self
                    .available_plugins
                    .iter()
                    .find(|plugin| plugin.view.id == id)
                    .context("This plugin is unavailable")?;
                let mut plugin = definition
                    .instantiate()
                    .context("Could not activate the plugin")?;
                self.plugin_id = self.plugin_id.wrapping_add(1);
                plugin.view.id = self.plugin_id;
                let name = plugin.view.name.clone();
                plugin.instance_number = (1..=MAX_ACTIVE_PLUGINS)
                    .find(|&number| {
                        !self
                            .plugins
                            .iter()
                            .any(|entry| entry.view.name == name && entry.instance_number == number)
                    })
                    .expect("an instance number is free below the chain limit");
                let position = self.insertion_index(before);
                self.plugins.insert(position, plugin);
                self.update_plugin_numbers(&name);
            }
            PluginAction::Move { id, before } => {
                let Some(index) = self.active_plugin_index(id) else {
                    return Ok(());
                };
                let position = self.insertion_index(before);
                let destination = position - usize::from(index < position);
                if destination != index {
                    let plugin = self.plugins.remove(index);
                    self.plugins.insert(destination, plugin);
                }
            }
            PluginAction::Remove { id } => {
                if let Some(index) = self.active_plugin_index(id) {
                    let plugin = self.plugins.remove(index);
                    self.update_plugin_numbers(&plugin.view.name);
                }
            }
            PluginAction::Param { id, index, value } => {
                if let Some(plugin) = self.plugins.iter_mut().find(|plugin| plugin.view.id == id)
                    && let Err(error) = plugin.set_param(index, value)
                {
                    plugin.bypass_after_error(error);
                }
            }
        }
        Ok(())
    }

    fn update_plugin_numbers(&mut self, name: &str) {
        let duplicates = self
            .plugins
            .iter()
            .filter(|plugin| plugin.view.name == name)
            .take(2)
            .count()
            > 1;
        for plugin in self
            .plugins
            .iter_mut()
            .filter(|plugin| plugin.view.name == name)
        {
            plugin.view.instance_number = duplicates.then_some(plugin.instance_number);
        }
    }

    fn active_plugin_index(&self, id: u32) -> Option<usize> {
        self.plugins.iter().position(|plugin| plugin.view.id == id)
    }

    fn insertion_index(&self, before: Option<u32>) -> usize {
        before
            .and_then(|id| self.active_plugin_index(id))
            .unwrap_or(self.plugins.len())
    }

    fn stop_at_position(&mut self) -> Result<f64> {
        self.held_output = None;
        if let Some(mut active) = self.active.take() {
            active.update_position()?;
            return Ok(active.position());
        }
        Ok(self.state.position)
    }

    fn hold_output(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        if active.output.sink.can_reuse()
            && let Some(track) = &self.track
        {
            self.held_output = Some(HeldOutput {
                output: active.output,
                format: active.format,
                device: track.device.clone(),
                until: Instant::now() + OUTPUT_HANDOFF_TIMEOUT,
            });
        }
    }

    fn start(&mut self, seconds: f64) -> Result<()> {
        self.active = None;
        self.state.status = Status::Opening;
        self.state.position = seconds;
        self.state.route = None;
        self.state.error = None;
        self.publish();
        let track = self.track.as_ref().context("Select a track")?;
        let active = Playback::open(track, seconds, self.held_output.take())?;
        let bypass = active.output.route.bypasses_plugins();
        for plugin in &mut self.plugins {
            if (!bypass || plugin.view.true_peak)
                && plugin.view.error.is_none()
                && let Err(error) = plugin.reset()
            {
                plugin.bypass_after_error(error);
            }
        }
        self.state.route = Some(active.output.route.clone());
        self.state.spectrum_format = (!bypass).then(|| active.format.into());
        self.state.status = Status::Playing;
        self.active = Some(active);
        Ok(())
    }

    fn fail(&mut self, error: anyhow::Error) {
        self.active = None;
        self.held_output = None;
        self.state.route = None;
        self.state.status = Status::Error;
        self.state.error = Some(format!("{error:#}"));
    }

    fn publish(&mut self) {
        if let Some(active) = &self.active {
            self.state.position = active.position();
        }
        self.state.effect_active = !self.state.bypasses_plugins()
            && (self
                .active
                .as_ref()
                .is_some_and(Playback::has_pending_effect)
                || self
                    .plugins
                    .iter()
                    .any(|plugin| plugin.view.effect && plugin.view.error.is_none()));
        self.state.plugins = self.plugins.iter_mut().map(Plugin::snapshot).collect();
        *self.shared.lock().expect("player snapshot mutex") = self.state.clone();
    }
}

impl Snapshot {
    fn bypasses_plugins(&self) -> bool {
        self.route.as_ref().is_some_and(Route::bypasses_plugins)
    }
}

#[derive(PartialEq)]
enum Step {
    Progress,
    Waiting,
    Ended,
}

struct Playback {
    source: PlaybackSource,
    format: Format,
    output: Output,
    block: Block,
    block_offset: usize,
    processed: Vec<i32>,
    stage: Vec<i32>,
    bytes: Vec<u8>,
    byte_offset: usize,
    lead_in_frames: u64,
    submitted: u64,
    heard: u64,
    eof: bool,
    buffer_processed: bool,
    effect_submitted_through: u64,
}

enum PlaybackSource {
    Pcm(Box<Source>),
    Dsd(Box<dsd::Source>),
    ConvertedDsd(ReadAhead),
}

impl PlaybackSource {
    fn next(&mut self, block: &mut Block) -> Result<Read> {
        let format = match self {
            Self::Pcm(source) => source.next(block),
            Self::Dsd(source) => source.next(block),
            Self::ConvertedDsd(source) => return source.next(block),
        }?;
        Ok(format.map_or(Read::Ended, Read::Block))
    }
}

impl Playback {
    fn open(track: &Selected, seconds: f64, held: Option<HeldOutput>) -> Result<Self> {
        if dsd::is_dsd(&track.path) {
            return Self::open_dsd(track, seconds, held);
        }
        let mut source = Source::open(&track.path)?;
        let mut block = Block::default();
        let format = source
            .next(&mut block)?
            .context("This track contains no audio samples")?;
        let requested = (seconds * f64::from(format.rate)).round() as u64;
        let mut frame = 0;
        if requested > u64::from(format.rate) / 5 {
            match source.seek(requested, format.rate) {
                Ok(actual) if actual <= requested => {
                    frame = actual;
                    if let Some(actual_format) = source.next(&mut block)? {
                        ensure!(actual_format == format, "PCM format changed during seek");
                    } else {
                        block.0.clear();
                    }
                }
                _ => {
                    source = Source::open(&track.path)?;
                    source
                        .next(&mut block)?
                        .context("This track contains no audio samples")?;
                }
            }
        }
        let output = track.open_pcm(format, StreamKind::Pcm, held)?;
        Self::start_at(
            PlaybackSource::Pcm(Box::new(source)),
            format,
            output,
            block,
            frame,
            requested,
        )
    }

    fn open_dsd(track: &Selected, seconds: f64, mut held: Option<HeldOutput>) -> Result<Self> {
        let file = DsdFile::open(&track.path)?;
        if track.dsd_mode != DsdMode::Pcm {
            drop(held.take());
        }
        let mut fallback = None;
        let direct = match track.dsd_mode {
            DsdMode::Dop => {
                let carrier = file.format(file.rate / 16);
                match output::open(carrier, &track.device, StreamKind::Dop) {
                    Ok(output) => Some(output),
                    Err(error) => {
                        fallback = Some(format!(
                            "DoP at {} Hz is unavailable. {error:#}",
                            carrier.rate
                        ));
                        None
                    }
                }
            }
            DsdMode::Native => Some(output::open_asio(
                file.native_format(),
                &track.asio_device,
                true,
            )?),
            DsdMode::Pcm => None,
        };
        let mode = if direct.is_some() {
            track.dsd_mode
        } else {
            DsdMode::Pcm
        };
        let dsd_rate = file.rate;
        let mut source = dsd::Source::new(file, mode, track.pcm_rate)?;
        let format = source.format;
        let requested = ((seconds * f64::from(format.rate)).round() as u64).min(source.frames());
        let frame = source.seek(requested);
        let mut block = Block::default();
        source.next(&mut block)?;
        let mut output = match direct {
            Some(output) => output,
            None => track
                .open_pcm(format, StreamKind::DsdPcm, held)
                .with_context(|| {
                    fallback
                        .clone()
                        .unwrap_or_else(|| "Cannot play converted DSD".into())
                })?,
        };
        if let Some(fallback) = fallback {
            output.route.reason = Some(match output.route.reason.take() {
                Some(reason) => format!("{fallback} {reason}"),
                None => fallback,
            });
        }
        output.route.dsd = Some(DsdRoute {
            mode,
            rate: if mode == DsdMode::Native {
                dsd_rate
            } else {
                format.rate
            },
        });
        Self::start_at(
            PlaybackSource::Dsd(Box::new(source)),
            format,
            output,
            block,
            frame,
            requested,
        )
    }

    fn start_at(
        mut source: PlaybackSource,
        format: Format,
        output: Output,
        mut block: Block,
        mut frame: u64,
        requested: u64,
    ) -> Result<Self> {
        let channels = format.channels as usize;
        while frame + (block.0.len() / channels) as u64 <= requested && !block.0.is_empty() {
            frame += (block.0.len() / channels) as u64;
            match source.next(&mut block)? {
                Read::Block(actual_format) => {
                    ensure!(actual_format == format, "PCM format changed during seek")
                }
                Read::Ended => {
                    block.0.clear();
                    break;
                }
                Read::Waiting => unreachable!("read-ahead starts after seeking"),
            }
        }
        let start = requested.min(frame + (block.0.len() / channels) as u64);
        let block_offset = (start - frame) as usize * channels;
        let mut bytes = Vec::new();
        let mut lead_in_frames = 0;
        if output.route.is_dop() && block_offset < block.0.len() {
            let silence = dsd::dop_lead_in(format);
            lead_in_frames = (silence.len() / channels) as u64;
            output.encoding.encode(&silence, format, &mut bytes);
        }
        let source = match source {
            PlaybackSource::Dsd(mut source)
                if output
                    .route
                    .dsd
                    .as_ref()
                    .is_some_and(|dsd| dsd.mode == DsdMode::Pcm) =>
            {
                PlaybackSource::ConvertedDsd(ReadAhead::spawn(
                    move |block| source.next(block),
                    format,
                )?)
            }
            source => source,
        };

        Ok(Self {
            source,
            format,
            output,
            block,
            block_offset,
            processed: Vec::new(),
            stage: Vec::new(),
            bytes,
            byte_offset: 0,
            lead_in_frames,
            submitted: start,
            heard: start,
            eof: false,
            buffer_processed: false,
            effect_submitted_through: 0,
        })
    }

    fn position(&self) -> f64 {
        self.heard as f64 / f64::from(self.format.rate)
    }

    fn has_pending_effect(&self) -> bool {
        self.heard < self.effect_submitted_through
            || (self.buffer_processed && self.byte_offset < self.bytes.len())
    }

    fn update_position(&mut self) -> Result<u64> {
        let padding = self.output.sink.padding()?;
        self.heard = self
            .heard
            .max(self.submitted.saturating_sub(padding + self.lead_in_frames));
        Ok(padding)
    }

    fn step(&mut self, plugins: &mut [Plugin]) -> Result<Step> {
        let channels = self.format.channels as usize;
        if self.byte_offset == self.bytes.len() && !self.eof {
            if self.block_offset == self.block.0.len() {
                match self.source.next(&mut self.block)? {
                    Read::Block(format) => {
                        ensure!(format == self.format, "PCM format changed within the track");
                        self.block_offset = 0;
                    }
                    Read::Waiting => {
                        self.update_position()?;
                        return Ok(Step::Waiting);
                    }
                    Read::Ended => {
                        self.eof = true;
                        if !self.output.route.bypasses_plugins() {
                            for plugin in plugins.iter_mut().filter(|plugin| plugin.view.true_peak)
                            {
                                plugin.finish();
                            }
                        }
                        self.output.sink.finish()?;
                    }
                }
            }
            if !self.eof {
                let bypass = self.output.route.bypasses_plugins();
                let end = if bypass {
                    self.block.0.len()
                } else {
                    (self.block_offset + BLOCK_FRAMES * channels).min(self.block.0.len())
                };
                let samples = &self.block.0[self.block_offset..end];
                self.block_offset = end;
                if !bypass {
                    process_chain(
                        plugins,
                        samples,
                        self.format,
                        &mut self.processed,
                        &mut self.stage,
                    );
                }
                self.buffer_processed = !self.processed.is_empty();
                let samples = if self.buffer_processed {
                    self.processed.as_slice()
                } else {
                    samples
                };
                self.output
                    .encoding
                    .encode(samples, self.format, &mut self.bytes);
                self.byte_offset = 0;
            }
        }
        if self.eof {
            return if self.update_position()? == 0 {
                Ok(Step::Ended)
            } else {
                Ok(Step::Waiting)
            };
        }
        let frames = self.output.sink.write(&self.bytes[self.byte_offset..])?;
        self.byte_offset += frames * channels * self.output.encoding.bytes();
        self.submitted += frames as u64;
        if self.buffer_processed && frames > 0 {
            self.effect_submitted_through = self.submitted;
        }
        self.update_position()?;
        if frames == 0 {
            Ok(Step::Waiting)
        } else {
            Ok(Step::Progress)
        }
    }
}
