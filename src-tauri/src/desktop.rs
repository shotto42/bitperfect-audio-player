use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    async_runtime::{Mutex, spawn_blocking},
};
use tauri_plugin_dialog::DialogExt;

use crate::{
    dsd, media, output,
    player::{ActivePluginView, Control, Message, Player, PluginAction, Snapshot},
    plugin::{PeakLevelsFrame, ScopeCursor, ScopeTrace, SpectrumFrame},
    plugin_catalog::PluginCatalog,
};

type Reply<T> = Result<T, String>;

const PLUGIN_WINDOW_PREFIX: &str = "plugin-controls-";

#[derive(Default)]
struct PluginWindows {
    opening: Mutex<()>,
    closing: AtomicBool,
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Reply<T> {
    spawn_blocking(task)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))
}

#[tauri::command]
fn aac_enabled() -> bool {
    cfg!(feature = "aac")
}

#[tauri::command]
async fn save_room_eq(app: AppHandle, preset: String) -> Reply<()> {
    blocking(move || {
        if let Some(file) = app.dialog().file().add_filter("EQ preset", &["json"])
            .set_file_name("room-modes.json").blocking_save_file()
        {
            fs::write(file.into_path()?, preset)?;
        }
        Ok(())
    }).await
}

#[tauri::command]
async fn pick_files(app: AppHandle) -> Reply<Vec<PathBuf>> {
    blocking(move || {
        Ok(app
            .dialog()
            .file()
            .add_filter("Audio files", media::EXTENSIONS)
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|file| file.into_path().ok())
            .collect())
    })
    .await
}

#[derive(Serialize)]
struct ImportResult {
    tracks: Vec<media::Track>,
    errors: Vec<String>,
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            extensions
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

fn collect_folder_tracks(folder: PathBuf, paths: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    let first_path = paths.len();
    let first_error = errors.len();
    let mut directories = vec![folder.clone()];
    while let Some(directory) = directories.pop() {
        let entries = match directory.read_dir() {
            Ok(entries) => entries,
            Err(error) => {
                errors.push(format!(
                    "Cannot open folder {} — {error}",
                    directory.display()
                ));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    errors.push(format!(
                        "Cannot read an entry in {} — {error}",
                        directory.display()
                    ));
                    continue;
                }
            };
            let path = entry.path();
            // DirEntry::file_type does not follow links to other folders.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => directories.push(path),
                Ok(kind) if kind.is_file() && has_extension(&path, media::EXTENSIONS) => {
                    paths.push(path)
                }
                Ok(_) => (),
                Err(error) => errors.push(format!("Cannot read {} — {error}", path.display())),
            }
        }
    }

    if paths.len() == first_path && errors.len() == first_error {
        errors.push(format!("No supported audio files in {}", folder.display()));
    }
}

#[tauri::command]
async fn inspect_files(paths: Vec<PathBuf>) -> Reply<ImportResult> {
    blocking(move || {
        let mut audio_paths = Vec::new();
        let mut result = ImportResult {
            tracks: Vec::new(),
            errors: Vec::new(),
        };
        for path in paths {
            match fs::metadata(&path) {
                Ok(metadata) if metadata.is_dir() => {
                    collect_folder_tracks(path, &mut audio_paths, &mut result.errors)
                }
                Ok(metadata) if metadata.is_file() && has_extension(&path, &["wasm"]) => {
                    result.errors.push(format!(
                        "{} — Bitstream loads plugin files from the folder shown in Plugins.",
                        filename(&path)
                    ))
                }
                Ok(metadata) if metadata.is_file() => audio_paths.push(path),
                Ok(_) => result.errors.push(format!(
                    "{} — Select an audio file or folder",
                    path.display()
                )),
                Err(error) => result
                    .errors
                    .push(format!("Cannot open {} — {error}", path.display())),
            }
        }
        audio_paths.sort_by_cached_key(|path| (filename(path).to_lowercase(), path.clone()));
        for path in audio_paths {
            match media::inspect(&path) {
                Ok(track) => result.tracks.push(track),
                Err(error) => result
                    .errors
                    .push(format!("{} — {error:#}", filename(&path))),
            }
        }
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn track_artwork(path: PathBuf) -> Reply<Option<String>> {
    blocking(move || media::artwork(&path)).await
}

#[tauri::command]
async fn audio_devices() -> Reply<Vec<output::Device>> {
    blocking(output::devices).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MixerDevices {
    direct_backend: &'static str,
    dop_available: bool,
    devices: Vec<output::Device>,
}

#[tauri::command]
async fn mixer_devices() -> Reply<MixerDevices> {
    let devices = blocking(output::mixer_devices).await?;
    Ok(MixerDevices {
        direct_backend: output::DIRECT_BACKEND,
        dop_available: output::DOP_AVAILABLE,
        devices,
    })
}

#[tauri::command]
async fn asio_devices() -> Reply<Option<Vec<output::Device>>> {
    if output::ASIO_AVAILABLE {
        blocking(|| output::asio_devices().map(Some)).await
    } else {
        Ok(None)
    }
}

#[tauri::command]
fn playback_state(player: State<'_, Player>) -> Snapshot {
    player.snapshot()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PlaybackDevice {
    Id(String),
    Selection {
        id: String,
        #[serde(rename = "pcmBackend")]
        pcm_backend: output::PcmBackend,
    },
}

#[tauri::command]
fn play_track(
    player: State<'_, Player>,
    request_id: u32,
    path: PathBuf,
    device: PlaybackDevice,
    dsd_mode: Option<dsd::Mode>,
    asio_device: Option<String>,
    dsd_pcm_rate: Option<dsd::PcmRate>,
) -> Reply<()> {
    let (device, pcm_backend) = match device {
        PlaybackDevice::Id(id) => (id, output::PcmBackend::System),
        PlaybackDevice::Selection { id, pcm_backend } => (id, pcm_backend),
    };
    player
        .send(Message::Play {
            request_id,
            path,
            device,
            dsd_mode: dsd_mode.unwrap_or_default(),
            asio_device: asio_device.unwrap_or_default(),
            pcm_rate: dsd_pcm_rate.unwrap_or_default(),
            pcm_backend,
        })
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn asio_settings(player: State<'_, Player>, device: String) -> Reply<()> {
    player
        .send(Message::AsioSettings(device))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn playback_control(player: State<'_, Player>, request_id: u32, action: Control) -> Reply<()> {
    player
        .send(Message::Control(request_id, action))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn plugin_control(
    window: WebviewWindow,
    player: State<'_, Player>,
    action: PluginAction,
) -> Reply<()> {
    if window.label() != "main" {
        return Err("Manage the plugin chain from the player window.".into());
    }
    player
        .send(Message::Plugin(action))
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn open_plugin_window(
    app: AppHandle,
    window: WebviewWindow,
    player: State<'_, Player>,
    windows: State<'_, PluginWindows>,
    id: u32,
) -> Reply<()> {
    if window.label() != "main" {
        return Err("Open plugin windows from the player window.".into());
    }
    let _opening = windows.opening.lock().await;
    if windows.closing.load(Ordering::Acquire) {
        return Err("The player is closing.".into());
    }
    let plugin = player
        .active_plugin(id)
        .ok_or("This plugin is no longer active.")?;
    let label = format!("{PLUGIN_WINDOW_PREFIX}{id}");
    if let Some(window) = app.get_webview_window(&label) {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        return window.set_focus().map_err(|error| error.to_string());
    }
    // Measure the first screen interval from the opening of this window.
    let _ = plugin.plugin.take_peak_levels(false);

    let (width, height, min_width, min_height) = if plugin.plugin.scope {
        (610.0, 650.0, 345.0, 375.0)
    } else if plugin.plugin.name == "Room Correction EQ" {
        (900.0, 540.0, 395.0, 350.0)
    } else if plugin.plugin.spectrum {
        (960.0, 440.0, 345.0, 315.0)
    } else if plugin.plugin.true_peak {
        (640.0, 545.0, 365.0, 410.0)
    } else if plugin.plugin.transfer_curve_control.is_some() {
        (640.0, 570.0, 345.0, 420.0)
    } else {
        (430.0, 290.0, 295.0, 155.0)
    };
    let name = match plugin.plugin.instance_number {
        Some(number) => format!("{} #{number}", plugin.plugin.name),
        None => plugin.plugin.name,
    };
    let plugin_window =
        WebviewWindowBuilder::new(&app, label, WebviewUrl::App("plugin-window.html".into()))
            .title(format!("{name} — Bitstream"))
            .on_document_title_changed(|window, title| {
                if title.ends_with(" — Bitstream") {
                    let _ = window.set_title(&title);
                }
            })
            .inner_size(width, height)
            .min_inner_size(min_width, min_height)
            .resizable(true)
            .background_color(tauri::webview::Color(24, 25, 30, 255))
            .build()
            .map_err(|error| error.to_string())?;
    if windows.closing.load(Ordering::Acquire) {
        let _ = plugin_window.close();
    }
    Ok(())
}

fn plugin_window_id(window: &WebviewWindow) -> Reply<u32> {
    window
        .label()
        .strip_prefix(PLUGIN_WINDOW_PREFIX)
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| "No plugin is associated with this window.".into())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginWindowState {
    #[serde(flatten)]
    active: ActivePluginView,
    trace: Option<ScopeTrace>,
    spectrum: Option<SpectrumFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spectrum_peaks: Option<SpectrumFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peak_histogram: Option<Vec<[u32; 4]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_curve: Option<Vec<[f32; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_curve_preset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_range: Option<[f32; 2]>,
}

#[tauri::command]
fn plugin_window_state(
    window: WebviewWindow,
    player: State<'_, Player>,
    scope_cursor: Option<ScopeCursor>,
    curve_preset: Option<usize>,
) -> Reply<Option<PluginWindowState>> {
    let Some(active) = player.active_plugin(plugin_window_id(&window)?) else {
        window.close().map_err(|error| error.to_string())?;
        return Ok(None);
    };
    let live = active.playing && active.plugin.error.is_none();
    let trace = live
        .then(|| active.plugin.scope_trace(scope_cursor))
        .flatten();
    let spectrum = live.then(|| active.plugin.spectrum_frame()).flatten();
    let spectrum_peaks = active.plugin.spectrum_peaks();
    let peak_histogram = active.plugin.peak_histogram();
    let updated_curve = active
        .plugin
        .transfer_curve()
        .filter(|(preset, _)| Some(*preset) != curve_preset);
    let transfer_curve = updated_curve.map(|(_, points)| points.to_vec());
    let transfer_curve_preset = updated_curve.map(|(preset, _)| preset);
    let transfer_range = live.then(|| active.plugin.transfer_range()).flatten();
    Ok(Some(PluginWindowState {
        active,
        trace,
        spectrum,
        spectrum_peaks,
        peak_histogram,
        transfer_curve,
        transfer_curve_preset,
        transfer_range,
    }))
}

#[tauri::command]
fn plugin_window_peak_levels(
    window: WebviewWindow,
    player: State<'_, Player>,
) -> Reply<Option<PeakLevelsFrame>> {
    Ok(player.plugin_peak_levels(plugin_window_id(&window)?))
}

#[tauri::command]
fn set_plugin_window_param(
    window: WebviewWindow,
    player: State<'_, Player>,
    index: usize,
    value: f32,
) -> Reply<()> {
    let id = plugin_window_id(&window)?;
    player
        .send(Message::Plugin(PluginAction::Param { id, index, value }))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_plugin_window_averaging(
    window: WebviewWindow,
    player: State<'_, Player>,
    frames: usize,
) -> Reply<()> {
    let id = plugin_window_id(&window)?;
    player
        .send(Message::SpectrumAveraging { id, frames })
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_plugin_window_peak_hold(
    window: WebviewWindow,
    player: State<'_, Player>,
    capture: Option<String>,
) -> Reply<()> {
    let id = plugin_window_id(&window)?;
    player
        .send(Message::SpectrumPeakHold { id, capture })
        .map_err(|error| error.to_string())
}

fn plugins_folder(app: &AppHandle) -> tauri::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = std::env::var_os("APPIMAGE")
        && let Some(parent) = Path::new(&appimage).parent()
    {
        let portable = parent.join("plugins");
        if portable.is_dir() {
            return Ok(portable);
        }
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(bin) = executable.parent()
    {
        let portable = bin.join("plugins");
        if portable.is_dir() {
            return Ok(portable);
        }
        #[cfg(target_os = "macos")]
        if let Some(bundle) = bin.parent().and_then(Path::parent)
            && bundle.extension().is_some_and(|ext| ext == "app")
            && let Some(parent) = bundle.parent()
        {
            let portable = parent.join("plugins");
            if portable.is_dir() {
                return Ok(portable);
            }
        }
        if let Some(project) = bin
            .ancestors()
            .find(|ancestor| ancestor.join("src-tauri/tauri.conf.json").is_file())
        {
            return Ok(project.join("plugins"));
        }
    }
    Ok(app.path().app_data_dir()?.join("plugins"))
}

pub fn run() {
    tauri::Builder::default()
        .manage(Player::spawn().expect("start the audio worker"))
        .manage(PluginWindows::default())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let player = app.state::<Player>();
            let watcher = plugins_folder(app.handle())
                .map_err(anyhow::Error::from)
                .and_then(|folder| Ok(player.watch_plugins(folder)?));
            match watcher {
                Ok(watcher) => {
                    app.manage(watcher);
                }
                Err(error) => player.send(Message::PluginCatalog(PluginCatalog {
                    errors: vec![format!("Cannot monitor the plugins folder — {error:#}")],
                    ..PluginCatalog::default()
                }))?,
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            aac_enabled,
            save_room_eq,
            pick_files,
            inspect_files,
            track_artwork,
            audio_devices,
            mixer_devices,
            asio_devices,
            asio_settings,
            playback_state,
            play_track,
            playback_control,
            plugin_control,
            open_plugin_window,
            plugin_window_state,
            plugin_window_peak_levels,
            set_plugin_window_param,
            set_plugin_window_averaging,
            set_plugin_window_peak_hold
        ])
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                window
                    .state::<PluginWindows>()
                    .closing
                    .store(true, Ordering::Release);
                for (label, plugin_window) in window.app_handle().webview_windows() {
                    if label.starts_with(PLUGIN_WINDOW_PREFIX) {
                        let _ = plugin_window.close();
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("build Bitstream")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if matches!(_event, tauri::RunEvent::Exit) {
                _app.state::<Player>().shutdown();
            }
        });
}
