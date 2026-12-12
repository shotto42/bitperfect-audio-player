use std::{
    fs::File,
    io::Read,
    ops::Range,
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use wasmi::{
    Config, EnforcedLimits, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TypedFunc,
};

use crate::media::Format;

#[path = "plugin_scope.rs"]
mod scope;
use scope::{ScopeBuffer, ScopeSnapshot};
#[cfg(feature = "desktop")]
pub use scope::{ScopeCursor, ScopeTrace};

#[path = "plugin_spectrum.rs"]
mod spectrum;
use spectrum::{MAX_AVERAGING, Spectrum, SpectrumPeaks, SpectrumWorker};
pub use spectrum::{SpectrumFormat, SpectrumFrame};

pub const BLOCK_FRAMES: usize = 512;
const MAX_CHANNELS: usize = 32;
const PCM_WORD_SCALE: f32 = 2_147_483_648.0;
const MAX_MODULE_BYTES: u64 = 512 * 1024;
const MAX_MEMORY: usize = 4 * 1024 * 1024;
const MAX_CONTROLS: usize = 10;
const MAX_CONTROL_CHOICES: usize = 16;
const TRANSFER_CURVE_POINTS: usize = 257;
const QUARTER_DB_HISTOGRAM_BINS: usize = 254;
const HALF_DB_HISTOGRAM_BINS: usize = 128;
const WHOLE_DB_HISTOGRAM_BINS: usize = 65;
type PeakBin = [u32; 4];
type TransferCurve = Vec<[f32; 2]>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    label: String,
    #[serde(default)]
    unit: String,
    min: f32,
    max: f32,
    #[serde(skip_deserializing)]
    value: Option<f32>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Control {
    label: String,
    #[serde(default)]
    unit: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choices: Vec<String>,
    #[serde(default)]
    checkbox: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    links: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_labels: Option<[String; 2]>,
    min: f32,
    max: f32,
    step: f32,
    value: f32,
}

impl Control {
    fn is_slider(&self) -> bool {
        !self.checkbox && self.choices.is_empty()
    }
}

#[derive(Default, Deserialize)]
struct Panel {
    name: Option<String>,
    #[serde(default)]
    scope: bool,
    #[serde(default)]
    spectrum: bool,
    #[serde(default, rename = "truePeak")]
    true_peak: bool,
    #[serde(rename = "transferCurveControl")]
    transfer_curve_control: Option<usize>,
    #[serde(rename = "transferCurveModeControl")]
    transfer_curve_mode_control: Option<usize>,
    #[serde(default)]
    meters: Vec<Meter>,
    #[serde(default)]
    controls: Vec<Control>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_number: Option<usize>,
    pub effect: bool,
    pub error: Option<String>,
    pub scope: bool,
    #[serde(skip)]
    scope_data: Option<ScopeSnapshot>,
    pub spectrum: bool,
    spectrum_channels: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    spectrum_averaging: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spectrum_peak_hold: Option<String>,
    #[serde(skip)]
    spectrum_data: Option<Arc<SpectrumFrame>>,
    #[serde(skip)]
    spectrum_peaks: Option<SpectrumPeaks>,
    pub true_peak: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    peak_histogram_bins: Option<usize>,
    #[serde(skip)]
    peak_histogram: Option<Arc<Vec<PeakBin>>>,
    #[serde(skip)]
    peak_levels: Option<Arc<Mutex<PeakLevels>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer_curve_control: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_curve_mode_control: Option<usize>,
    #[serde(skip)]
    transfer_curves: Option<Arc<[TransferCurve]>>,
    #[serde(skip)]
    transfer_range: Option<[f32; 2]>,
    meters: Vec<Meter>,
    controls: Vec<Control>,
}

#[cfg(any(feature = "desktop", test))]
impl PluginView {
    pub fn transfer_curve(&self) -> Option<(usize, &[[f32; 2]])> {
        let control = &self.controls[self.transfer_curve_control?];
        let mode = self
            .transfer_curve_mode_control
            .map_or(0, |index| self.controls[index].value as usize);
        let preset = mode * control.choices.len() + control.value as usize;
        Some((preset, self.transfer_curves.as_ref()?.get(preset)?))
    }
}

#[cfg(feature = "desktop")]
impl PluginView {
    pub fn transfer_range(&self) -> Option<[f32; 2]> {
        self.transfer_range
    }

    pub fn spectrum_frame(&self) -> Option<SpectrumFrame> {
        self.spectrum_data.as_deref().cloned()
    }

    pub fn spectrum_peaks(&self) -> Option<SpectrumFrame> {
        let capture = self.spectrum_peak_hold.as_ref()?;
        let frame = {
            let peaks = self
                .spectrum_peaks
                .as_ref()?
                .lock()
                .expect("spectrum peaks mutex");
            let (id, frame) = peaks.as_ref()?;
            (id == capture).then(|| frame.clone())?
        };
        Some((*frame).clone())
    }

    pub fn peak_histogram(&self) -> Option<Vec<PeakBin>> {
        self.peak_histogram.as_deref().cloned()
    }

    pub fn take_peak_levels(&self, playing: bool) -> Option<PeakLevelsFrame> {
        let mut levels = self
            .peak_levels
            .as_ref()?
            .lock()
            .expect("peak levels mutex");
        Some(PeakLevelsFrame {
            generation: levels.generation,
            playing,
            levels: levels.take(),
        })
    }
}

#[cfg(feature = "desktop")]
#[derive(Serialize)]
pub struct PeakLevelsFrame {
    generation: u32,
    playing: bool,
    levels: Option<[f32; 4]>,
}

#[derive(Default)]
struct PeakLevels {
    generation: u32,
    pending: Option<[f32; 4]>,
}

impl PeakLevels {
    fn record(&mut self, levels: [f32; 4]) {
        // Keep every block's peak until the window reads it, even when a frame is late.
        let pending = self.pending.get_or_insert(levels);
        for (peak, level) in pending.iter_mut().zip(levels) {
            *peak = peak.max(level);
        }
    }

    #[cfg(any(feature = "desktop", test))]
    fn take(&mut self) -> Option<[f32; 4]> {
        self.pending.take()
    }

    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
    }
}

type Process = TypedFunc<(i32, i32, i32, i32, i32, i32), i32>;

pub struct PluginDefinition {
    module: Module,
    pub view: PluginView,
}

pub struct Plugin {
    pub view: PluginView,
    pub instance_number: usize,
    runtime: Runtime,
}

enum Runtime {
    Inline(Box<PluginInstance>),
    Spectrum(SpectrumWorker),
    Bypassed,
}

struct PluginInstance {
    store: Store<StoreLimits>,
    memory: Memory,
    ptr: usize,
    process: Process,
    meter: Option<TypedFunc<i32, f32>>,
    param: Option<TypedFunc<(i32, f32), ()>>,
    reset: Option<TypedFunc<(), ()>>,
    scope: Option<ScopeBuffer>,
    spectrum: Option<Spectrum>,
    true_peak: Option<TruePeak>,
    transfer_range: Option<Range<usize>>,
}

struct TruePeak {
    histogram: Range<usize>,
    finish: TypedFunc<(), ()>,
}

impl TruePeak {
    fn publish(&self, memory: &[u8], view: &mut PluginView) {
        let (bins, _) = memory[self.histogram.clone()].as_chunks::<16>();
        let bins = bins.iter().map(|bin| {
            std::array::from_fn(|channel| u32::from_le_bytes(bin.as_chunks::<4>().0[channel]))
        });
        if let Some(previous) = &view.peak_histogram {
            if bins.clone().eq(previous.iter().copied()) {
                return;
            }
        } else if bins.clone().all(|bin| bin == [0; 4]) {
            return;
        }
        view.peak_histogram = Some(Arc::new(bins.collect()));
    }
}

impl PluginDefinition {
    pub fn load(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "Select a WebAssembly plugin file"
        );
        let mut bytes = Vec::new();
        file.take(MAX_MODULE_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_MODULE_BYTES,
            "Plugin exceeds the 512 KiB limit"
        );
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Self::from_bytes(&bytes, &name)
    }

    fn from_bytes(bytes: &[u8], filename: &str) -> Result<Self> {
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .enforced_limits(EnforcedLimits::strict());
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes).context("Invalid WebAssembly module")?;
        let mut panel = Panel::default();
        if let Some(section) = module
            .custom_sections()
            .find(|section| section.name() == "bitstream.ui")
        {
            ensure!(
                section.data().len() <= 8192,
                "Plugin interface exceeds the 8 KiB limit"
            );
            panel =
                serde_json::from_slice(section.data()).context("Invalid bitstream.ui interface")?;
        }
        ensure!(
            panel.meters.len() <= 8 && panel.controls.len() <= MAX_CONTROLS,
            "Too many plugin interface elements"
        );
        ensure!(
            [
                panel.scope,
                panel.spectrum,
                panel.true_peak,
                panel.transfer_curve_control.is_some(),
            ]
            .into_iter()
            .filter(|&chart| chart)
            .count()
                <= 1,
            "Plugin may declare one chart"
        );
        ensure!(
            !panel.true_peak || panel.meters.len() == 8,
            "True-peak plugins must declare eight meters"
        );
        for meter in &panel.meters {
            ensure!(
                meter.min.is_finite() && meter.max.is_finite() && meter.min < meter.max,
                "Invalid meter range"
            );
        }
        let mut linked_sliders = [false; MAX_CONTROLS];
        for control in &panel.controls {
            ensure!(
                control.min.is_finite()
                    && control.max.is_finite()
                    && control.min < control.max
                    && control.value >= control.min
                    && control.value <= control.max
                    && control.step > 0.0,
                "Invalid control range"
            );
            if control.checkbox {
                ensure!(
                    control.choices.is_empty()
                        && control.min == 0.0
                        && control.max == 1.0
                        && control.step == 1.0
                        && control.value.fract() == 0.0,
                    "Invalid checkbox control"
                );
            } else if !control.choices.is_empty() {
                ensure!(
                    (2..=MAX_CONTROL_CHOICES).contains(&control.choices.len())
                        && control.choices.iter().all(|label| !label.trim().is_empty())
                        && control.min == 0.0
                        && control.max == (control.choices.len() - 1) as f32
                        && control.step == 1.0
                        && control.value.fract() == 0.0,
                    "Invalid control choices"
                );
            }
            ensure!(
                control.is_slider()
                    || (control.min_label.is_none() && control.end_labels.is_none()),
                "Only sliders may declare slider labels"
            );
            ensure!(
                control.end_labels.is_none() || control.min == -control.max,
                "A slider with end labels must be centered at zero"
            );
            if let Some([left, right]) = control.links {
                ensure!(control.checkbox && left != right, "Invalid slider link");
                let pair = panel.controls.get(left).zip(panel.controls.get(right));
                ensure!(
                    pair.is_some_and(|(a, b)| {
                        a.is_slider()
                            && b.is_slider()
                            && a.min == b.min
                            && a.max == b.max
                            && a.step == b.step
                            && (control.value == 0.0 || a.value == b.value)
                    }),
                    "Linked sliders must have matching ranges and steps, and matching defaults when linked"
                );
                ensure!(
                    !linked_sliders[left] && !linked_sliders[right],
                    "A slider can belong to only one link"
                );
                linked_sliders[left] = true;
                linked_sliders[right] = true;
            }
        }
        if let Some(index) = panel.transfer_curve_control {
            ensure!(
                panel
                    .controls
                    .get(index)
                    .is_some_and(|control| !control.choices.is_empty()),
                "The transfer curve control must be a preset selector"
            );
        }
        if let Some(index) = panel.transfer_curve_mode_control {
            ensure!(
                panel
                    .transfer_curve_control
                    .is_some_and(|control| control != index)
                    && panel
                        .controls
                        .get(index)
                        .is_some_and(|control| !control.choices.is_empty()),
                "The transfer curve mode must be a separate selector"
            );
        }

        let name = panel
            .name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| filename.to_owned());
        let mut view = PluginView {
            id: 0,
            name,
            instance_number: None,
            effect: false,
            error: None,
            scope: panel.scope,
            scope_data: None,
            spectrum: panel.spectrum,
            spectrum_channels: false,
            spectrum_averaging: panel.spectrum.then_some(0),
            spectrum_peak_hold: None,
            spectrum_data: None,
            spectrum_peaks: None,
            true_peak: panel.true_peak,
            peak_histogram_bins: None,
            peak_histogram: None,
            peak_levels: None,
            transfer_curve_control: panel.transfer_curve_control,
            transfer_curve_mode_control: panel.transfer_curve_mode_control,
            transfer_curves: None,
            transfer_range: None,
            meters: panel.meters,
            controls: panel.controls,
        };
        PluginInstance::instantiate(&module, &mut view)?;
        Ok(Self { module, view })
    }

    pub fn instantiate(&self) -> Result<Plugin> {
        let mut view = self.view.clone();
        if view.true_peak {
            view.peak_levels = Some(Arc::default());
        }
        let instance = PluginInstance::instantiate(&self.module, &mut view)?;
        let runtime = if view.spectrum {
            let worker = SpectrumWorker::spawn(instance, view.clone())?;
            view.spectrum_peaks = Some(worker.peaks());
            Runtime::Spectrum(worker)
        } else {
            Runtime::Inline(Box::new(instance))
        };
        Ok(Plugin {
            view,
            instance_number: 0,
            runtime,
        })
    }
}

impl PluginInstance {
    fn instantiate(module: &Module, view: &mut PluginView) -> Result<Self> {
        let engine = module.engine();
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .memories(1)
            .tables(2)
            .table_elements(1024)
            .instances(1)
            .build();
        let mut store = Store::new(engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(100_000)?;
        // The linker supplies no host functions, including WASI.
        let instance = Linker::new(engine)
            .instantiate(&mut store, module)?
            .ensure_no_start(&mut store)?;
        let memory = instance
            .get_memory(&store, "memory")
            .context("Plugin must export memory")?;
        let version = instance
            .get_typed_func::<(), i32>(&store, "abi_version")?
            .call(&mut store, ())?;
        ensure!(version == 1, "Unsupported plugin ABI {version}");
        view.effect = match instance
            .get_typed_func::<(), i32>(&store, "plugin_kind")?
            .call(&mut store, ())?
        {
            0 => false,
            1 => true,
            _ => bail!("Unknown plugin kind"),
        };
        let ptr = instance
            .get_typed_func::<(), i32>(&store, "buffer_ptr")?
            .call(&mut store, ())? as u32 as usize;
        const BUFFER_BYTES: usize = BLOCK_FRAMES * MAX_CHANNELS * size_of::<i32>();
        ensure!(
            ptr.is_multiple_of(4)
                && ptr
                    .checked_add(BUFFER_BYTES)
                    .is_some_and(|end| end <= memory.data_size(&store)),
            "Plugin must export a 64 KiB aligned sample buffer"
        );
        let process = instance.get_typed_func(&store, "process")?;
        let scope = if view.scope {
            let scope_ptr = instance
                .get_typed_func::<(), i32>(&store, "scope_ptr")?
                .call(&mut store, ())? as u32 as usize;
            Some(ScopeBuffer::new(
                scope_ptr,
                ptr..ptr + BUFFER_BYTES,
                memory.data_size(&store),
            )?)
        } else {
            None
        };
        let meter = if view.meters.is_empty() {
            None
        } else {
            Some(instance.get_typed_func(&store, "meter")?)
        };
        let param = if view.controls.is_empty() {
            None
        } else {
            Some(instance.get_typed_func(&store, "set_param")?)
        };
        let reset = if instance.get_export(&store, "reset").is_some() {
            Some(instance.get_typed_func(&store, "reset")?)
        } else {
            None
        };
        let spectrum = if view.spectrum {
            ensure!(!view.effect, "Spectrum plugins must be analyzers");
            ensure!(reset.is_some(), "Spectrum plugins must export reset");
            let spectrum_ptr = instance
                .get_typed_func::<(), i32>(&store, "spectrum_ptr")?
                .call(&mut store, ())? as u32 as usize;
            let max_bins = if instance.get_export(&store, "spectrum_max_bins").is_some() {
                Some(
                    instance
                        .get_typed_func::<(), i32>(&store, "spectrum_max_bins")?
                        .call(&mut store, ())? as usize,
                )
            } else {
                None
            };
            let channels_ptr = if instance
                .get_export(&store, "spectrum_channels_ptr")
                .is_some()
            {
                Some(
                    instance
                        .get_typed_func::<(), i32>(&store, "spectrum_channels_ptr")?
                        .call(&mut store, ())? as u32 as usize,
                )
            } else {
                None
            };
            view.spectrum_channels = channels_ptr.is_some();
            Some(Spectrum::new(
                spectrum_ptr,
                channels_ptr,
                max_bins,
                ptr..ptr + BUFFER_BYTES,
                memory.data_size(&store),
                instance.get_typed_func(&store, "spectrum")?,
            )?)
        } else {
            None
        };
        let true_peak = if view.true_peak {
            ensure!(!view.effect, "True-peak plugins must be analyzers");
            ensure!(reset.is_some(), "True-peak plugins must export reset");
            let (export, bins) = [
                ("peak_histogram_quarter_db_ptr", QUARTER_DB_HISTOGRAM_BINS),
                ("peak_histogram_half_db_ptr", HALF_DB_HISTOGRAM_BINS),
                ("peak_histogram_ptr", WHOLE_DB_HISTOGRAM_BINS),
            ]
            .into_iter()
            .find(|(name, _)| instance.get_export(&store, name).is_some())
            .context("True-peak plugins must export a histogram buffer")?;
            let start = instance
                .get_typed_func::<(), i32>(&store, export)?
                .call(&mut store, ())? as u32 as usize;
            let end = start
                .checked_add(bins * size_of::<PeakBin>())
                .context("Invalid peak histogram buffer")?;
            ensure!(
                start.is_multiple_of(4)
                    && end <= memory.data_size(&store)
                    && (end <= ptr || start >= ptr + BUFFER_BYTES),
                "Peak histogram must fit in a separate aligned buffer"
            );
            view.peak_histogram_bins = Some(bins);
            Some(TruePeak {
                histogram: start..end,
                finish: instance.get_typed_func(&store, "finish")?,
            })
        } else {
            None
        };
        if let Some(param) = &param {
            for (index, control) in view.controls.iter().enumerate() {
                store.set_fuel(20_000)?;
                param.call(&mut store, (index as i32, control.value))?;
            }
        }
        let transfer_range = if let Some(control) = view.transfer_curve_control {
            ensure!(view.effect, "Transfer curves require a DSP plugin");
            let range = |start: i32, bytes: usize, memory_bytes: usize| -> Result<Range<usize>> {
                let start = start as u32 as usize;
                let end = start
                    .checked_add(bytes)
                    .context("Invalid transfer curve buffer")?;
                ensure!(
                    start.is_multiple_of(4)
                        && end <= memory_bytes
                        && (end <= ptr || start >= ptr + BUFFER_BYTES),
                    "Transfer curve data must fit in a separate aligned buffer"
                );
                Ok(start..end)
            };
            store.set_fuel(20_000)?;
            let input_range = instance
                .get_typed_func::<(), i32>(&store, "transfer_range_ptr")?
                .call(&mut store, ())?;
            let input_range = range(input_range, size_of::<[f32; 2]>(), memory.data_size(&store))?;
            let curve = instance.get_typed_func::<i32, i32>(&store, "transfer_curve_ptr")?;
            // Catalog validation reads and caches the static curves. Active instances
            // share those points, so changing presets never runs graph code on playback.
            if view.transfer_curves.is_none() {
                let modes = view
                    .transfer_curve_mode_control
                    .map_or(1, |index| view.controls[index].choices.len());
                let presets = modes * view.controls[control].choices.len();
                let mut curves = Vec::with_capacity(presets);
                for preset in 0..presets {
                    store.set_fuel(20_000)?;
                    let start = curve.call(&mut store, preset as i32)?;
                    let points = range(
                        start,
                        TRANSFER_CURVE_POINTS * size_of::<[f32; 2]>(),
                        memory.data_size(&store),
                    )?;
                    ensure!(
                        points.end <= input_range.start || points.start >= input_range.end,
                        "Transfer curve and input range buffers overlap"
                    );
                    let points: Vec<_> = memory.data(&store)[points]
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(read_float_pair)
                        .collect();
                    ensure!(
                        points.iter().flatten().all(|value| value.is_finite())
                            && points[0][0] < 0.0
                            && points[TRANSFER_CURVE_POINTS - 1][0] > 0.0
                            && points.windows(2).all(|pair| pair[0][0] < pair[1][0]),
                        "Transfer curve requires finite points in increasing input order"
                    );
                    curves.push(points);
                }
                view.transfer_curves = Some(curves.into());
            }
            Some(input_range)
        } else {
            None
        };
        Ok(Self {
            store,
            memory,
            ptr,
            process,
            meter,
            param,
            reset,
            scope,
            spectrum,
            true_peak,
            transfer_range,
        })
    }

    fn reset(&mut self) -> Result<()> {
        if let Some(scope) = &mut self.scope {
            scope.reset();
        }
        if let Some(reset) = &self.reset {
            self.store.set_fuel(20_000)?;
            reset.call(&mut self.store, ())?;
        }
        Ok(())
    }

    fn set_param(&mut self, index: usize, value: f32) -> Result<()> {
        let param = self.param.as_ref().context("Plugin has no controls")?;
        self.store.set_fuel(20_000)?;
        param.call(&mut self.store, (index as i32, value))?;
        Ok(())
    }

    fn run(
        &mut self,
        input: &[i32],
        format: Format,
        output: &mut Vec<i32>,
        view: &mut PluginView,
    ) -> Result<()> {
        let channels = format.channels as usize;
        let length = std::mem::size_of_val(input);
        let range = self.ptr..self.ptr + length;
        let buffer = &mut self.memory.data_mut(&mut self.store)[range.clone()];
        for (sample, bytes) in input.iter().zip(buffer.as_chunks_mut::<4>().0) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        let frames = input.len() / channels;
        let fuel = if self.true_peak.is_some() {
            // Polyphase stereo reconstruction can do the same work for mono.
            20_000 + frames as u64 * 1_800
        } else {
            // DSP ramps and preset crossfades advance once per frame across all channels.
            let frame_fuel = if view.effect { frames as u64 * 96 } else { 0 };
            4096 + frame_fuel + input.len() as u64 * 240
        };
        self.store.set_fuel(fuel)?;
        let code = self.process.call(
            &mut self.store,
            (
                self.ptr as i32,
                frames as i32,
                format.channels as i32,
                format.rate as i32,
                format.depth as i32,
                i32::from(format.floating),
            ),
        )?;
        ensure!(code == 0, "Plugin returned error {code}");

        self.read_meters(view)?;
        if let Some(scope) = &mut self.scope {
            scope.capture(self.memory.data(&self.store), frames);
        }
        if let Some(range) = &self.transfer_range {
            let bytes = self.memory.data(&self.store)[range.clone()]
                .as_chunks::<8>()
                .0;
            let [low, high] = read_float_pair(&bytes[0]);
            view.transfer_range = (low.is_finite() && high.is_finite() && low <= high).then(|| {
                // Hold recent excursions long enough to see them at the window's poll rate.
                let release = (-8.0 * frames as f32 / format.rate.max(1) as f32).exp();
                let [previous_low, previous_high] = view.transfer_range.unwrap_or([low, high]);
                let current = 1.0 - release;
                [
                    low.min(previous_low * release + low * current),
                    high.max(previous_high * release + high * current),
                ]
            });
        }
        if view.effect {
            let buffer = &self.memory.data(&self.store)[range];
            output.extend(buffer.as_chunks::<4>().0.iter().map(|bytes| {
                let word = i32::from_le_bytes(*bytes);
                if format.floating && !f32::from_bits(word as u32).is_finite() {
                    return 0;
                }
                word
            }));
        }
        Ok(())
    }

    fn read_meters(&mut self, view: &mut PluginView) -> Result<()> {
        if let Some(meter) = &self.meter {
            for (index, data) in view.meters.iter_mut().enumerate() {
                self.store.set_fuel(12_000)?;
                let value = meter.call(&mut self.store, index as i32)?;
                data.value = value.is_finite().then_some(value);
            }
        }
        if let Some(levels) = &view.peak_levels
            && view.meters[..4].iter().any(|meter| meter.value.is_some())
        {
            let values = std::array::from_fn(|index| view.meters[index].value.unwrap_or(-200.0));
            let mut levels = levels.lock().expect("peak levels mutex");
            levels.record(values);
        }
        Ok(())
    }

    fn finish(&mut self, view: &mut PluginView) -> Result<()> {
        if let Some(true_peak) = &self.true_peak {
            self.store.set_fuel(20_000)?;
            true_peak.finish.call(&mut self.store, ())?;
            self.read_meters(view)?;
        }
        Ok(())
    }
}

fn read_float_pair(bytes: &[u8; 8]) -> [f32; 2] {
    let [a, b, c, d, e, f, g, h] = *bytes;
    [
        f32::from_le_bytes([a, b, c, d]),
        f32::from_le_bytes([e, f, g, h]),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PluginFormat {
    source: Format,
    pcm: Format,
}

impl From<Format> for PluginFormat {
    fn from(format: Format) -> Self {
        Self {
            source: format,
            pcm: format,
        }
    }
}

impl Plugin {
    pub fn reset(&mut self) -> Result<()> {
        self.view.clear_measurements();
        match &mut self.runtime {
            Runtime::Inline(instance) => instance.reset(),
            Runtime::Spectrum(worker) => {
                worker.reset();
                Ok(())
            }
            Runtime::Bypassed => Ok(()),
        }
    }

    pub fn snapshot(&mut self) -> PluginView {
        match &mut self.runtime {
            Runtime::Inline(instance) => {
                if let Some(scope) = &instance.scope {
                    scope.publish(&mut self.view.scope_data);
                }
                if let Some(true_peak) = &instance.true_peak {
                    true_peak.publish(instance.memory.data(&instance.store), &mut self.view);
                }
            }
            Runtime::Spectrum(worker) => {
                if let Err(error) = worker.publish(&mut self.view) {
                    self.bypass_after_error(error);
                }
            }
            Runtime::Bypassed => (),
        }
        self.view.clone()
    }

    pub fn finish(&mut self) {
        if let Runtime::Inline(instance) = &mut self.runtime
            && let Err(error) = instance.finish(&mut self.view)
        {
            self.bypass_after_error(error);
        }
    }

    pub fn set_param(&mut self, index: usize, value: f32) -> Result<()> {
        let controls = &mut self.view.controls;
        let control = controls.get(index).context("Unknown plugin control")?;
        ensure!(
            value.is_finite()
                && (control.min..=control.max).contains(&value)
                && (control.is_slider() || value.fract() == 0.0),
            "Plugin control is out of range"
        );
        let mut linked = [None; 2];
        if let Some([left, right]) = control.links
            && value == 1.0
        {
            let quieter = controls[left].value.min(controls[right].value);
            linked = [Some((left, quieter)), Some((right, quieter))];
        } else if let Some(peer) = controls.iter().find_map(|toggle| {
            let [left, right] = toggle.links.filter(|_| toggle.value == 1.0)?;
            if index == left {
                Some(right)
            } else {
                (index == right).then_some(left)
            }
        }) {
            linked[0] = Some((peer, value));
        }
        let changes = std::iter::once((index, value)).chain(linked.into_iter().flatten());
        for (index, value) in changes.clone() {
            match &mut self.runtime {
                Runtime::Inline(instance) => instance.set_param(index, value)?,
                Runtime::Spectrum(worker) => worker.set_param(index, value)?,
                Runtime::Bypassed => return Ok(()),
            }
        }
        for (index, value) in changes {
            controls[index].value = value;
        }
        Ok(())
    }

    pub fn set_spectrum_averaging(&mut self, frames: usize) -> Result<()> {
        ensure!(
            frames <= MAX_AVERAGING,
            "Averaging must be between 0 and {MAX_AVERAGING} spectra"
        );
        if let Runtime::Spectrum(worker) = &self.runtime
            && self.view.spectrum_averaging != Some(frames)
        {
            worker.set_averaging(frames)?;
            self.view.spectrum_averaging = Some(frames);
        }
        Ok(())
    }

    pub fn set_spectrum_peak_hold(&mut self, capture: Option<String>) -> Result<()> {
        if self.view.spectrum && self.view.spectrum_peak_hold != capture {
            if let Runtime::Spectrum(worker) = &self.runtime {
                worker.set_peak_hold(capture.clone())?;
            }
            self.view.spectrum_peak_hold = capture;
        }
        Ok(())
    }

    fn run(
        &mut self,
        input: &[i32],
        format: impl Into<PluginFormat>,
        output: &mut Vec<i32>,
    ) -> Result<()> {
        let format = format.into();
        let channels = format.pcm.channels as usize;
        ensure!(
            (1..=MAX_CHANNELS).contains(&channels),
            "Plugin does not support this channel count"
        );
        ensure!(
            input.len().is_multiple_of(channels) && input.len() <= BLOCK_FRAMES * channels,
            "Invalid PCM block size"
        );
        match &mut self.runtime {
            Runtime::Inline(instance) => instance.run(input, format.pcm, output, &mut self.view),
            Runtime::Spectrum(worker) => {
                worker.capture(input, format, &mut self.view);
                Ok(())
            }
            Runtime::Bypassed => Ok(()),
        }
    }

    pub fn bypass_after_error(&mut self, error: anyhow::Error) {
        self.view.error = Some(error.to_string());
        self.runtime = Runtime::Bypassed;
        self.view.clear_measurements();
    }
}

impl PluginView {
    fn clear_measurements(&mut self) {
        self.transfer_range = None;
        self.scope_data = None;
        self.spectrum_data = None;
        self.peak_histogram = None;
        if let Some(levels) = &self.peak_levels {
            levels.lock().expect("peak levels mutex").reset();
        }
        for meter in &mut self.meters {
            meter.value = None;
        }
    }
}

pub fn process_chain(
    plugins: &mut [Plugin],
    input: &[i32],
    format: Format,
    processed: &mut Vec<i32>,
    stage: &mut Vec<i32>,
) {
    processed.clear();
    stage.clear();
    let active_dsp = plugins
        .iter()
        .any(|plugin| plugin.view.effect && plugin.view.error.is_none());
    let mut plugin_format = PluginFormat::from(format);
    if active_dsp && !format.floating {
        plugin_format.pcm.floating = true;
        plugin_format.pcm.depth = 32;
        processed.extend(
            input
                .iter()
                .map(|&word| ((word as f32) / PCM_WORD_SCALE).to_bits() as i32),
        );
    }
    let mut applied = false;
    for plugin in plugins
        .iter_mut()
        .filter(|plugin| plugin.view.error.is_none())
    {
        let samples = if processed.is_empty() {
            input
        } else {
            processed.as_slice()
        };
        match plugin.run(samples, plugin_format, stage) {
            Ok(()) if plugin.view.effect => {
                std::mem::swap(processed, stage);
                stage.clear();
                applied = true;
            }
            Ok(()) => (),
            Err(error) => plugin.bypass_after_error(error),
        }
    }
    // Keep the original words when no DSP produced output, even if an instance
    // failed after the input had already been converted to float.
    if !applied {
        processed.clear();
        return;
    }

    // Restore the source representation once, after all processing and analysis.
    if format.floating {
        for word in processed {
            *word = f32::from_bits(*word as u32).clamp(-1.0, 1.0).to_bits() as i32;
        }
    } else {
        let shift = 32 - format.depth;
        let scale = f64::from(1u32 << (format.depth - 1));
        for word in processed {
            let sample = f64::from(f32::from_bits(*word as u32));
            let quantized = (sample * scale)
                .round_ties_even()
                .clamp(-scale, scale - 1.0) as i32;
            *word = quantized << shift;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    const PCM: Format = Format {
        rate: 96_000,
        channels: 2,
        mask: 3,
        depth: 24,
        floating: false,
    };

    fn loudness_definition() -> PluginDefinition {
        let module = wat::parse_str(include_str!("../../plugins/loudness.wat")).unwrap();
        PluginDefinition::from_bytes(&module, "loudness").unwrap()
    }

    fn gain_control_definition() -> PluginDefinition {
        let module = wat::parse_str(include_str!("../../plugins/gain-control.wat")).unwrap();
        PluginDefinition::from_bytes(&module, "gain-control").unwrap()
    }

    #[test]
    fn room_eq_runs_reference_cut_with_independent_channels() {
        let module = wat::parse_str(include_str!("../../plugins/room-correction.wat")).unwrap();
        let definition = PluginDefinition::from_bytes(&module, "room-correction").unwrap();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format { rate: 48000, depth: 32, floating: true, ..PCM };
        let mut output = Vec::new();
        plugin.run(&[0; 2], format, &mut output).unwrap();
        for (index, value) in [63.0, -6.0, 7.0].into_iter().enumerate() {
            plugin.set_param(index, value).unwrap();
        }
        let mut peak = 0.0_f32;
        for block in 0..96 {
            let input = (0..512).flat_map(|frame| {
                let t = (block * 512 + frame) as f64 / 48000.0;
                let x = (std::f64::consts::TAU * 63.0 * t).sin() as f32;
                [x.to_bits() as i32, 0]
            }).collect::<Vec<_>>();
            output.clear();
            plugin.run(&input, format, &mut output).unwrap();
            for frame in output.chunks_exact(2) {
                assert_eq!(frame[1], 0);
                if block > 80 {
                    peak = peak.max(f32::from_bits(frame[0] as u32).abs());
                }
            }
        }
        assert!((peak - 0.501187).abs() < 0.00001);

        let input = vec![0.25_f32.to_bits() as i32; BLOCK_FRAMES * 2];
        plugin.set_param(9, 1.0).unwrap();
        for _ in 0..3 {
            output.clear();
            plugin.run(&input, format, &mut output).unwrap();
        }
        assert_eq!(output, input);
        assert_eq!(plugin.view.controls[1].value, -6.0);
        plugin.set_param(9, 0.0).unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert_eq!(output[0], input[0]);
        assert_ne!(output, input);
    }

    #[test]
    fn gain_control_links_ramps_and_mutes_the_output_channels() {
        let definition = gain_control_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            rate: 48_000,
            depth: 32,
            floating: true,
            ..PCM
        };
        let input = vec![0.5_f32.to_bits() as i32; BLOCK_FRAMES * 2];
        let mut output = Vec::new();
        plugin.run(&input, format, &mut output).unwrap();
        assert_eq!(output, input);

        plugin.set_param(1, -20.0).unwrap();
        assert_eq!(plugin.view.controls[2].value, -20.0);
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        let sample = |word| f32::from_bits(word as u32);
        assert!((sample(output[0]) - (0.5 - 0.45 / 960.0)).abs() < 1e-7);
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert!((sample(output[1023]) - 0.05).abs() < 1e-7);
        assert_eq!(output[1022], output[1023]);

        plugin.set_param(0, 0.0).unwrap();
        plugin.set_param(2, -60.0).unwrap();
        assert_eq!(plugin.view.controls[1].value, -20.0);
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert!((sample(output[0]) - 0.05).abs() < 1e-7);
        assert!((sample(output[1]) - 0.0005).abs() < 1e-9);

        plugin.set_param(1, -60.5).unwrap();
        plugin.set_param(3, -100.0).unwrap();
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert_eq!(sample(output[0]), 0.0);
        assert!((sample(output[1]) + 0.0005).abs() < 1e-9);

        plugin.set_param(0, 1.0).unwrap();
        assert_eq!(plugin.view.controls[2].value, -60.5);
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert!(output.iter().all(|&word| sample(word) == 0.0));
        assert_eq!(
            definition.instantiate().unwrap().view.controls[2].value,
            0.0
        );
    }

    #[test]
    fn gain_control_preserves_tone_shapes_and_stereo_energy_while_transferring() {
        let definition = gain_control_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            rate: 48_000,
            channels: 3,
            depth: 32,
            floating: true,
            ..PCM
        };
        // A 750 Hz Mid and a 1.5 kHz Side put Side zero crossings inside strong
        // Mid cycles. Using instantaneous Side polarity produced sharp jumps here.
        let tones: Vec<_> = (0..BLOCK_FRAMES)
            .map(|frame| {
                let phase = (frame % 64) as f32 * std::f32::consts::TAU / 64.0;
                let mid = 0.3 * phase.sin();
                let side = 0.1 * (2.0 * phase).cos();
                (mid, side)
            })
            .collect();
        let input: Vec<_> = tones
            .iter()
            .flat_map(|&(mid, side)| [mid + side, mid - side, 0.25])
            .map(|value| value.to_bits() as i32)
            .collect();
        let mut output = Vec::new();
        let half_power_gain = std::f32::consts::FRAC_1_SQRT_2;
        for (transfer, feed, keep) in [
            (-100.0, 1.0, 0.0),
            (-50.0, half_power_gain, half_power_gain),
            (0.0, 0.0, 1.0),
            (50.0, half_power_gain, half_power_gain),
            (100.0, 1.0, 0.0),
        ] {
            plugin.set_param(3, transfer).unwrap();
            plugin.reset().unwrap();
            output.clear();
            plugin.run(&input, format, &mut output).unwrap();
            let mut input_energy = 0.0;
            let mut output_energy = 0.0;
            for (&(mid, side), words) in tones.iter().zip(output.as_chunks::<3>().0) {
                let output_left = f32::from_bits(words[0] as u32);
                let output_right = f32::from_bits(words[1] as u32);
                let output_mid = (output_left + output_right) / 2.0;
                let output_side = (output_left - output_right) / 2.0;
                let (expected_mid, expected_side) = if transfer < 0.0 {
                    (keep * mid, side + feed * mid)
                } else {
                    (mid + feed * side, keep * side)
                };
                assert!((output_mid - expected_mid).abs() < 1e-6);
                assert!((output_side - expected_side).abs() < 1e-6);
                assert_eq!(words[2], 0.25_f32.to_bits() as i32);
                input_energy += f64::from(mid.powi(2) + side.powi(2));
                output_energy += f64::from(output_mid.powi(2) + output_side.powi(2));
            }
            assert!((input_energy - output_energy).abs() < 1e-5);
        }
    }

    #[test]
    fn gain_control_compensates_coherent_crossfeed_without_cancelling_hard_pans() {
        let definition = gain_control_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            depth: 32,
            floating: true,
            ..PCM
        };
        let mut output = Vec::new();
        for (left, right) in [(0.5_f32, 0.0_f32), (0.0, -0.5), (0.2, 0.4)] {
            let input: Vec<_> =
                [left.to_bits() as i32, right.to_bits() as i32].repeat(BLOCK_FRAMES);
            let expected_energy = left.powi(2) + right.powi(2);
            for transfer in [-100.0, -50.0, 50.0, 100.0] {
                plugin.set_param(3, transfer).unwrap();
                plugin.reset().unwrap();
                output.clear();
                plugin.run(&input, format, &mut output).unwrap();
                assert_eq!(output.len(), input.len());
                for &[left, right] in output.as_chunks::<2>().0 {
                    let left = f32::from_bits(left as u32);
                    let right = f32::from_bits(right as u32);
                    assert!((left.powi(2) + right.powi(2) - expected_energy).abs() < 1e-6);
                    if transfer == -100.0 {
                        assert_eq!(left, -right);
                    } else if transfer == 100.0 {
                        assert_eq!(left, right);
                    }
                }
            }
        }
    }

    fn tube_stage_definition() -> PluginDefinition {
        let module = wat::parse_str(include_str!("../../plugins/tube-stage.wat")).unwrap();
        PluginDefinition::from_bytes(&module, "tube-stage").unwrap()
    }

    #[test]
    fn tube_stage_exposes_preset_curves_and_measures_the_driven_range() {
        let definition = tube_stage_definition();
        let curves = definition.view.transfer_curves.as_ref().unwrap();
        assert_eq!(curves.len(), 18);
        for curve in curves.iter() {
            assert_eq!(curve[128], [0.0, 0.0]);
            assert_eq!([curve[0][0], curve[256][0]], [-12.0, 12.0]);
        }
        assert_ne!(curves[0], curves[3]);

        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            rate: 48_000,
            channels: 1,
            depth: 32,
            floating: true,
            ..PCM
        };
        let signal: Vec<_> = (0..BLOCK_FRAMES)
            .map(|frame| {
                let phase = frame as f32 * std::f32::consts::TAU / 64.0;
                (0.5 * phase.sin()).to_bits() as i32
            })
            .collect();
        let mut output = Vec::new();
        for (drive, expected) in [(0.0, 0.5), (6.0, 0.5 * 10_f32.powf(6.0 / 20.0))] {
            plugin.set_param(1, drive).unwrap();
            plugin.reset().unwrap();
            assert!(plugin.view.transfer_range.is_none());
            output.clear();
            plugin.run(&signal, format, &mut output).unwrap();
            let [low, high] = plugin.view.transfer_range.unwrap();
            assert!((low + expected).abs() < 0.002, "minimum = {low}");
            assert!((high - expected).abs() < 0.002, "maximum = {high}");
        }
        plugin.set_param(3, 1.0).unwrap();
        for _ in 0..2 {
            output.clear();
            plugin.run(&signal, format, &mut output).unwrap();
        }
        assert!(plugin.view.transfer_range.is_none());
    }

    #[test]
    fn tube_stage_selects_and_applies_both_modes_for_each_tube() {
        let definition = tube_stage_definition();
        let mut plugin = definition.instantiate().unwrap();
        let input: Vec<_> = (0..BLOCK_FRAMES)
            .flat_map(|frame| {
                let phase = frame as f32 * std::f32::consts::TAU / 64.0;
                let sample = 0.75 * phase.sin();
                [sample.to_bits() as i32, (-sample).to_bits() as i32]
            })
            .collect();
        let format = Format {
            rate: 48_000,
            depth: 32,
            floating: true,
            ..PCM
        };
        let mut output = Vec::new();
        let tubes = &definition.view.controls[0].choices;
        assert_eq!(tubes.last().unwrap(), "KT170");
        for tube in 0..tubes.len() {
            plugin.set_param(0, tube as f32).unwrap();
            for mode in [0, 1] {
                plugin.set_param(4, mode as f32).unwrap();
                plugin.reset().unwrap();
                let (preset, curve) = plugin.view.transfer_curve().unwrap();
                assert_eq!(preset, mode * tubes.len() + tube);
                let has_even_component = curve
                    .iter()
                    .zip(curve.iter().rev())
                    .any(|(a, b)| (a[1] + b[1]).abs() > 1e-5);
                assert_eq!(has_even_component, mode == 0, "curve for tube {tube}");

                output.clear();
                plugin.run(&input, format, &mut output).unwrap();
                assert_ne!(input, output);
                let has_even_component = output.as_chunks::<2>().0.iter().any(|&[left, right]| {
                    (f32::from_bits(left as u32) + f32::from_bits(right as u32)).abs() > 1e-5
                });
                assert_eq!(has_even_component, mode == 0, "DSP for tube {tube}");
            }
        }
    }

    #[test]
    fn tube_stage_generates_distinct_harmonics_and_scales_them_with_drive() {
        let definition = tube_stage_definition();
        assert_eq!(definition.view.controls[0].value, 3.0);
        let drive = &definition.view.controls[1];
        assert_eq!((drive.min, drive.max), (-24.0, 12.0));
        let format = Format {
            rate: 48_000,
            channels: 1,
            depth: 32,
            floating: true,
            ..PCM
        };
        let phase = |i| std::f64::consts::TAU * i as f64 / 64.0;
        let mut spectra = Vec::new();
        for tube in 0..definition.view.controls[0].choices.len() {
            let mut plugin = definition.instantiate().unwrap();
            plugin.set_param(0, tube as f32).unwrap();
            plugin.set_param(4, f32::from(tube >= 4)).unwrap();
            plugin.set_param(2, -6.0).unwrap();
            let mut levels = Vec::new();
            for (amplitude, drive) in [(1.0, 0.0), (0.5, 0.0), (1.0, -12.0), (0.25, -24.0)] {
                plugin.set_param(1, drive).unwrap();
                plugin.reset().unwrap();
                let samples: Vec<_> = (0..BLOCK_FRAMES)
                    .map(|i| ((phase(i).sin() * amplitude) as f32).to_bits() as i32)
                    .collect();
                let mut output = Vec::new();
                for _ in 0..24 {
                    output.clear();
                    plugin.run(&samples, format, &mut output).unwrap();
                }
                let harmonic = |order: f64| {
                    let (sin, cos) =
                        output
                            .iter()
                            .enumerate()
                            .fold((0.0, 0.0), |(s, c), (i, &word)| {
                                let sample = f32::from_bits(word as u32) as f64;
                                let angle = phase(i) * order;
                                (s + sample * angle.sin(), c + sample * angle.cos())
                            });
                    sin.hypot(cos)
                };
                let fundamental = harmonic(1.0);
                assert!(fundamental > 20.0);
                if drive == -24.0 {
                    let gain_db =
                        20.0 * (2.0 * fundamental / (BLOCK_FRAMES as f64 * amplitude)).log10();
                    assert!((gain_db + 6.0).abs() < 0.05, "tube {tube}: {gain_db} dB");
                }
                levels.push(
                    [2.0, 3.0, 5.0]
                        .map(|order| 20.0 * (harmonic(order) / fundamental).max(1e-10).log10()),
                );
            }
            if tube == 3 {
                for (observed, expected) in levels.iter().zip([[-26.0, -38.0], [-32.0, -50.0]]) {
                    assert!((observed[0] - expected[0]).abs() < 0.5, "{observed:?}");
                    assert!((observed[1] - expected[1]).abs() < 0.5, "{observed:?}");
                }
            }
            if tube >= 4 {
                assert!(levels[0][0] < -100.0, "matched push-pull stage {tube}");
            }
            let harmonic = usize::from(tube >= 4);
            assert!(
                levels[2][harmonic] - levels[3][harmonic] > 22.0,
                "low Drive should substantially reduce harmonics for tube {tube}: {levels:?}"
            );
            assert!(
                levels[0][1] > -60.0,
                "missing third harmonic for tube {tube}"
            );
            assert!(
                spectra.iter().all(|other: &[f64; 3]| {
                    other
                        .iter()
                        .zip(levels[0])
                        .any(|(a, b)| (a - b).abs() > 0.5)
                }),
                "duplicate response for tube {tube}"
            );
            spectra.push(levels[0]);
        }
    }

    #[test]
    fn tube_stage_stays_active_during_live_preset_and_gain_changes() {
        let definition = tube_stage_definition();
        for channels in [1, 2, 32] {
            let format = Format { channels, ..PCM };
            let mut chain = [definition.instantiate().unwrap()];
            let input = vec![0x4000_0000; BLOCK_FRAMES * channels as usize];
            let mut processed = Vec::new();
            let mut stage = Vec::new();
            process_chain(&mut chain, &input, format, &mut processed, &mut stage);
            assert!(chain[0].view.error.is_none());
            chain[0].set_param(0, 8.0).unwrap();
            chain[0].set_param(1, 12.0).unwrap();
            chain[0].set_param(4, 1.0).unwrap();
            // At 96 kHz the 20 ms transition spans several full blocks.
            for frames in [BLOCK_FRAMES, 1, BLOCK_FRAMES, BLOCK_FRAMES, BLOCK_FRAMES] {
                let block = &input[..frames * channels as usize];
                process_chain(&mut chain, block, format, &mut processed, &mut stage);
                assert_eq!(chain[0].view.error, None, "{channels} channel(s)");
                assert_eq!(processed.len(), block.len());
            }
        }
    }

    #[test]
    fn tube_stage_handles_live_changes_within_fuel_and_bypasses_exactly() {
        let definition = tube_stage_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            channels: 32,
            rate: 48_000,
            ..PCM
        };
        let input: Vec<_> = (0..BLOCK_FRAMES)
            .flat_map(|frame| {
                let sample = ((frame as f64 * 0.25).sin() * 2_147_483_392.0) as i32 & !255;
                std::iter::once(sample).chain(std::iter::repeat_n(0, 31))
            })
            .collect();
        let mut output = Vec::new();
        plugin.run(&input, format, &mut output).unwrap();
        assert_ne!(input, output);

        plugin.set_param(0, 7.0).unwrap();
        plugin.set_param(1, 12.0).unwrap();
        plugin.set_param(2, 6.0).unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert!(
            output
                .as_chunks::<32>()
                .0
                .iter()
                .all(|frame| frame[1..].iter().all(|&word| word == 0))
        );
        assert!(output.iter().all(|word| word & 255 == 0));

        plugin.set_param(3, 1.0).unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert_ne!(output, input);
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert_eq!(&output[447 * 32..], &input[447 * 32..]);
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        assert_eq!(output, input);

        plugin.set_param(3, 0.0).unwrap();
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&input, format, &mut output).unwrap();
        let mut reference = definition.instantiate().unwrap();
        reference.set_param(0, 7.0).unwrap();
        reference.set_param(1, 12.0).unwrap();
        reference.set_param(2, 6.0).unwrap();
        let mut expected = Vec::new();
        reference.run(&input, format, &mut expected).unwrap();
        assert_eq!(output, expected);
    }

    #[test]
    fn loudness_applies_the_selected_shelves_in_db_at_pcm_rates() {
        let definition = loudness_definition();
        let mut plugin = definition.instantiate().unwrap();
        let mut output = Vec::new();
        let samples: Vec<_> = (0..BLOCK_FRAMES)
            .flat_map(|frame| [0.25_f32, if frame % 2 == 0 { 0.25 } else { -0.25 }])
            .map(|sample: f32| sample.to_bits() as i32)
            .collect();
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
            let format = Format {
                rate,
                depth: 32,
                floating: true,
                ..PCM
            };
            for strength in [4.0, 8.0] {
                for mode in [0.0, 1.0] {
                    plugin.set_param(0, strength).unwrap();
                    plugin.set_param(1, mode).unwrap();
                    plugin.reset().unwrap();
                    for _ in 0..(rate as usize / 20).div_ceil(BLOCK_FRAMES) {
                        output.clear();
                        plugin.run(&samples, format, &mut output).unwrap();
                    }
                    let tail = &output[output.len() - 2..];
                    let bass = f32::from_bits(tail[0] as u32);
                    let treble = f32::from_bits(tail[1] as u32);
                    let expected = 0.25 * 10_f32.powf((-strength + mode * strength / 4.0) / 20.0);
                    assert!((bass - 0.25).abs() < 1e-5, "bass at {rate} Hz: {bass}");
                    assert!(
                        (treble + expected).abs() < 1e-5,
                        "treble at {rate} Hz: {treble}"
                    );
                }
            }
        }
    }

    #[test]
    fn loudness_ramps_live_changes_and_returns_to_exact_integer_pcm() {
        let definition = loudness_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            rate: 48_000,
            channels: 1,
            mask: 1,
            depth: 16,
            ..PCM
        };
        let samples: Vec<_> = (0..240)
            .map(|i| if i % 2 == 0 { 1 << 29 } else { -(1 << 29) })
            .collect();
        let mut output = Vec::new();
        plugin.run(&samples, format, &mut output).unwrap();
        assert_eq!(output, samples);
        let mut previous = 0.25_f64;
        // Four blocks last 20 ms at 48 kHz. Check continuity across the block boundaries.
        for (index, value, target_db) in [
            (2, 8.0, 8.0),  // Makeup gain with flat shelves
            (0, 8.0, 0.0),  // Makeup gain offsets the 8 dB reduction
            (2, 0.0, -8.0), // Bass only
            (1, 1.0, -6.0), // Bass + treble
            (2, 4.0, -2.0), // Makeup gain with both shelves active
            (3, 1.0, 0.0),  // Bypass ramps to the original signal
            (3, 0.0, -2.0), // Clear bypass to restore processing
            (0, 0.0, 4.0),
            (2, 0.0, 0.0),
        ] {
            plugin.set_param(index, value).unwrap();
            for _ in 0..4 {
                output.clear();
                plugin.run(&samples, format, &mut output).unwrap();
                for (input, word) in samples.iter().zip(&output) {
                    assert_eq!(word & 0xffff, 0);
                    let amplitude = f64::from(*word) * f64::from(input.signum()) / 2147483648.0;
                    assert!((amplitude - previous).abs() < 0.002, "jump to {amplitude}");
                    previous = amplitude;
                }
            }
            assert!((previous - 0.25 * 10_f64.powf(target_db / 20.0)).abs() < 0.0001);
        }
        output.clear();
        plugin.run(&samples, format, &mut output).unwrap();
        assert_eq!(output, samples);

        plugin.set_param(2, 8.0).unwrap();
        plugin.reset().unwrap();
        let full_scale = [0x7fff_0000, i32::MIN];
        output.clear();
        plugin.run(&full_scale, format, &mut output).unwrap();
        assert_eq!(output, full_scale);
    }

    #[test]
    fn loudness_bypass_passes_pcm_through_and_retains_settings_after_reset() {
        let mut plugin = loudness_definition().instantiate().unwrap();
        let bypass = &plugin.view.controls[3];
        assert!(bypass.checkbox);
        assert_eq!(bypass.value, 0.0);
        assert!(plugin.set_param(3, 0.5).is_err());
        plugin.set_param(0, 8.0).unwrap();
        plugin.set_param(1, 1.0).unwrap();
        plugin.set_param(2, 3.0).unwrap();

        let samples = [0x3fff_ff00, -0x1200_0100, i32::MIN, 0x7fff_ff00];
        let mut processed = Vec::new();
        plugin.run(&samples, PCM, &mut processed).unwrap();
        assert_ne!(processed, samples);

        let mut output = Vec::new();
        plugin.set_param(3, 1.0).unwrap();
        plugin.reset().unwrap();
        plugin.run(&samples, PCM, &mut output).unwrap();
        assert_eq!(output, samples);

        plugin.set_param(3, 0.0).unwrap();
        plugin.reset().unwrap();
        output.clear();
        plugin.run(&samples, PCM, &mut output).unwrap();
        assert_eq!(output, processed);
    }

    fn true_peak_definition() -> PluginDefinition {
        let module = wat::parse_str(include_str!("../../plugins/true-peak.wat")).unwrap();
        PluginDefinition::from_bytes(&module, "true-peak").unwrap()
    }

    #[test]
    fn true_peak_reconstructs_overloads_at_standard_rates_without_altering_pcm() {
        let definition = true_peak_definition();
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let format = Format { rate, ..PCM };
            let frames = rate as usize / 4;
            let samples: Vec<_> = (0..frames)
                .flat_map(|frame| {
                    // A faded Fs/4 sinusoid whose stored samples peak at -0.92 dBFS.
                    let fade = frame.min(frames - 1 - frame).min(100) as f64 / 100.0;
                    let sample = ((0.9 * fade * 8_388_608.0) as i32) << 8;
                    let left = if frame % 4 < 2 { sample } else { -sample };
                    [left, -left]
                })
                .collect();
            let mut reference = None;
            for block_frames in [BLOCK_FRAMES, 137] {
                let mut chain = [definition.instantiate().unwrap()];
                let mut processed = Vec::new();
                let mut stage = Vec::new();
                for block in samples.chunks(block_frames * 2) {
                    process_chain(&mut chain, block, format, &mut processed, &mut stage);
                    assert!(processed.is_empty());
                }
                let plugin = &mut chain[0];
                plugin.finish();
                plugin.finish();
                let view = plugin.snapshot();
                assert!(view.error.is_none(), "{:?}", view.error);
                let value = |index: usize| view.meters[index].value.unwrap();
                if rate <= 96_000 {
                    assert!((2.1..2.2).contains(&value(4)), "{rate}: {}", value(4));
                } else {
                    assert!((value(4) - 20.0 * 0.9_f32.log10()).abs() < 0.001);
                }
                assert_eq!(value(4), value(5));
                assert_eq!(value(4), value(7));
                assert_eq!(value(6), -200.0);
                let histogram = view.peak_histogram.unwrap();
                let bin = if rate <= 96_000 { 249 } else { 237 };
                assert_eq!(histogram[bin], [10, 10, 0, 10]);
                assert_eq!(histogram[0], [0, 0, 10, 0]);
                if let Some(expected) = &reference {
                    assert_eq!(&histogram, expected);
                }
                reference = Some(histogram);
            }
        }
    }

    #[test]
    fn true_peak_handles_mono_headroom_silence_and_a_track_shorter_than_filter_delay() {
        let definition = true_peak_definition();
        let mut plugin = definition.instantiate().unwrap();
        let mut independent = definition.instantiate().unwrap();
        let mut output = Vec::new();
        let mono = Format {
            rate: 44_100,
            channels: 1,
            mask: 1,
            depth: 32,
            floating: true,
        };
        let samples = [f32::NAN, f32::INFINITY, 1.5].map(|sample| sample.to_bits() as i32);
        assert!(plugin.run(&samples, mono, &mut output).is_ok());
        assert_eq!(plugin.view.meters[0].value, None);
        plugin.finish();
        let view = plugin.snapshot();
        let dbtp = 20.0 * 1.5_f32.log10();
        for meter in &view.meters[4..7] {
            assert!((meter.value.unwrap() - dbtp).abs() < 0.001);
        }
        assert_eq!(view.meters[7].value, Some(-200.0));
        assert_eq!(view.peak_histogram.unwrap()[253], [1, 1, 1, 0]);
        assert!(output.is_empty());
        assert!(independent.snapshot().peak_histogram.is_none());

        plugin.reset().unwrap();
        assert!(plugin.snapshot().peak_histogram.is_none());
        plugin.run(&[0; BLOCK_FRAMES], mono, &mut output).unwrap();
        assert_eq!(plugin.view.meters[4].value, Some(-200.0));
        plugin.finish();
        assert_eq!(plugin.snapshot().peak_histogram.unwrap()[0], [1; 4]);
    }

    #[test]
    fn true_peak_histogram_buckets_quarter_db_peaks_on_each_side_of_a_25_ms_boundary() {
        let definition = true_peak_definition();
        let mut plugin = definition.instantiate().unwrap();
        let format = Format {
            rate: 192_000,
            depth: 32,
            floating: true,
            ..PCM
        };
        let window = 4_800;
        let word = |db: f32| 10.0_f32.powf(db / 20.0).to_bits() as i32;
        let mut samples = vec![0; (2 * window + 1) * 2];
        samples[0] = word(-15.0);
        samples[2 * (window - 1)] = word(-1.875);
        samples[2 * window] = word(-1.625);
        samples[2 * window + 2] = word(-12.0);
        samples[4 * window] = word(0.125);
        let mut output = Vec::new();
        for block in samples.chunks(BLOCK_FRAMES * 2) {
            plugin.run(block, format, &mut output).unwrap();
        }

        let histogram = plugin.snapshot().peak_histogram.unwrap();
        assert_eq!(histogram.len(), QUARTER_DB_HISTOGRAM_BINS);
        assert_eq!(histogram[233][0], 1); // [-2.0, -1.75)
        assert_eq!(histogram[234][0], 1); // [-1.75, -1.5)
        assert_eq!(histogram[241][0], 0); // [0, +0.25)
        assert_eq!(histogram[0][1], 2);

        plugin.finish();
        let histogram = plugin.snapshot().peak_histogram.unwrap();
        assert_eq!(histogram[241][0], 1);
        assert_eq!(histogram.iter().map(|bin| bin[0]).sum::<u32>(), 3);
    }

    #[test]
    fn true_peak_histogram_carries_fractional_pcm_frames_between_windows() {
        let mut plugin = true_peak_definition().instantiate().unwrap();
        let format = Format {
            rate: 22_050,
            ..PCM
        };
        // 100 ms of PCM plus the six frames of reconstruction latency.
        let samples = [0; (2_205 + 6) * 2];
        let mut output = Vec::new();
        for block in samples.chunks(BLOCK_FRAMES * 2) {
            plugin.run(block, format, &mut output).unwrap();
        }
        assert_eq!(plugin.snapshot().peak_histogram.unwrap()[0], [4; 4]);
    }

    #[test]
    fn true_peak_loader_accepts_the_earlier_histogram_exports() {
        for (export, count) in [
            ("peak_histogram_ptr", WHOLE_DB_HISTOGRAM_BINS),
            ("peak_histogram_half_db_ptr", HALF_DB_HISTOGRAM_BINS),
        ] {
            let source = include_str!("../../plugins/true-peak.wat")
                .replace("peak_histogram_quarter_db_ptr", export);
            let module = wat::parse_str(source).unwrap();
            let definition = PluginDefinition::from_bytes(&module, "earlier peak meter").unwrap();
            assert_eq!(definition.view.peak_histogram_bins, Some(count));
            let mut plugin = definition.instantiate().unwrap();
            plugin.run(&[0, 0], PCM, &mut Vec::new()).unwrap();
            plugin.finish();
            let histogram = plugin.snapshot().peak_histogram.unwrap();
            assert_eq!(histogram.len(), count);
            assert_eq!(histogram[0], [1; 4]);
        }
    }

    #[test]
    fn true_peak_uses_the_extra_interpolation_phases_at_48_khz() {
        let definition = true_peak_definition();
        let mut plugin = definition.instantiate().unwrap();
        let mut output = Vec::new();
        let samples: Vec<_> = (0..4096)
            .map(|frame| {
                let fade = frame.min(4095 - frame).min(1000) as f64 / 1000.0;
                let angle = std::f64::consts::PI * (f64::from(frame) * 0.5 + 0.0625);
                ((fade * angle.cos()) as f32).to_bits() as i32
            })
            .collect();
        for (rate, expected) in [(48_000, -0.0205), (96_000, -0.1685)] {
            let format = Format {
                rate,
                channels: 1,
                mask: 1,
                depth: 32,
                floating: true,
            };
            for block in samples.chunks(BLOCK_FRAMES) {
                plugin.run(block, format, &mut output).unwrap();
            }
            plugin.finish();
            assert!((plugin.view.meters[4].value.unwrap() - expected).abs() < 0.001);
        }
    }

    #[test]
    fn true_peak_live_levels_drop_immediately_and_keep_peaks_between_reads() {
        let mut plugin = true_peak_definition().instantiate().unwrap();
        let levels = Arc::clone(plugin.view.peak_levels.as_ref().unwrap());
        let read = || levels.lock().unwrap().take();
        let floating = Format {
            rate: 192_000,
            depth: 32,
            floating: true,
            ..PCM
        };
        let mut output = Vec::new();
        assert!(read().is_none());
        for stereo in [[1.0_f32, 0.0], [0.0, 0.5], [0.0, 0.0]] {
            let samples = stereo.map(|value| value.to_bits() as i32);
            plugin.run(&samples, floating, &mut output).unwrap();
        }
        assert_eq!(plugin.view.meters[0].value, Some(-200.0));
        assert_eq!(plugin.view.meters[4].value, Some(0.0));
        let displayed = read().unwrap();
        assert_eq!(displayed[0], 0.0);
        assert!((displayed[1] + 6.0206).abs() < 0.001);
        assert!(read().is_none());
        plugin.run(&[0, 0], floating, &mut output).unwrap();
        assert_eq!(read(), Some([-200.0; 4]));
        // Native-rate playback has no filter tail to send as another live reading.
        plugin.finish();
        assert!(read().is_none());
        assert_eq!(plugin.view.meters[0].value, None);
        assert_eq!(plugin.view.meters[4].value, Some(0.0));
        plugin.run(&[0, 0], floating, &mut output).unwrap();
        plugin.reset().unwrap();
        assert!(read().is_none());
        assert_eq!(levels.lock().unwrap().generation, 1);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn true_peak_delivers_an_unread_transient_when_playback_ends() {
        let mut plugin = true_peak_definition().instantiate().unwrap();
        let format = Format {
            rate: 192_000,
            ..PCM
        };
        let mut output = Vec::new();
        let first = plugin.view.take_peak_levels(true).unwrap();
        assert!(first.levels.is_none());
        plugin.run(&[i32::MIN, 0], format, &mut output).unwrap();
        // Let multiple display intervals pass, then process quieter blocks before EOF.
        thread::sleep(Duration::from_millis(120));
        plugin
            .run(&[0; 2 * BLOCK_FRAMES], format, &mut output)
            .unwrap();
        plugin.finish();
        let frame = plugin.view.take_peak_levels(false).unwrap();
        assert!(!frame.playing);
        assert_eq!(frame.levels.unwrap()[0], 0.0);
        let next = plugin.view.take_peak_levels(false).unwrap();
        assert!(next.levels.is_none());
    }

    #[test]
    fn chain_processes_in_order_and_repeated_plugins_have_independent_state() {
        let meter = true_peak_definition();
        let loudness = loudness_definition();
        // At 192 kHz the meter reads sample amplitudes directly.
        let format = Format {
            rate: 192_000,
            ..PCM
        };
        let original = [1 << 29, -(1 << 29)];
        let mut output = Vec::new();
        let mut stage = Vec::new();
        let mut chain = [
            meter.instantiate().unwrap(),
            loudness.instantiate().unwrap(),
            meter.instantiate().unwrap(),
            loudness.instantiate().unwrap(),
        ];
        chain[1].set_param(2, 3.0).unwrap();
        chain[3].set_param(2, 6.0).unwrap();
        process_chain(&mut chain, &original, format, &mut output, &mut stage);
        let input_db = 20.0 * 0.25_f32.log10();
        assert!((chain[0].view.meters[0].value.unwrap() - input_db).abs() < 0.001);
        assert!((chain[2].view.meters[0].value.unwrap() - (input_db + 3.0)).abs() < 0.001);
        assert_eq!(output.len(), original.len());
        for (sample, input) in output.iter().zip(original) {
            let factor = f64::from(*sample) / f64::from(input);
            assert!((20.0 * factor.log10() - 9.0).abs() < 0.001);
        }

        chain.swap(0, 1);
        chain[1].reset().unwrap();
        process_chain(&mut chain, &original, format, &mut output, &mut stage);
        assert!((chain[1].view.meters[0].value.unwrap() - (input_db + 3.0)).abs() < 0.001);
    }

    #[test]
    fn integer_dsp_chain_preserves_headroom_and_quantizes_only_the_final_output() {
        let gain = |factor: f32| {
            let bytes = wat::parse_str(format!(
                r#"(module
                    (memory (export "memory") 1)
                    (func (export "abi_version") (result i32) (i32.const 1))
                    (func (export "plugin_kind") (result i32) (i32.const 1))
                    (func (export "buffer_ptr") (result i32) (i32.const 0))
                    (func (export "process")
                        (param $ptr i32) (param $frames i32) (param $channels i32)
                        (param $rate i32) (param $depth i32) (param $kind i32) (result i32)
                      (local $end i32)
                      (if (i32.or (i32.ne (local.get $kind) (i32.const 1))
                                  (i32.ne (local.get $depth) (i32.const 32)))
                        (then (return (i32.const 1))))
                      (local.set $end (i32.add (local.get $ptr)
                        (i32.mul (i32.const 4) (i32.mul (local.get $frames) (local.get $channels)))))
                      (loop $sample
                        (f32.store (local.get $ptr)
                          (f32.mul (f32.load (local.get $ptr)) (f32.const {factor})))
                        (local.set $ptr (i32.add (local.get $ptr) (i32.const 4)))
                        (br_if $sample (i32.lt_u (local.get $ptr) (local.get $end))))
                      (i32.const 0)))"#
            ))
            .unwrap();
            PluginDefinition::from_bytes(&bytes, "gain")
                .unwrap()
                .instantiate()
                .unwrap()
        };
        let meter = true_peak_definition();
        let mut output = Vec::new();
        let mut stage = Vec::new();
        for depth in [8, 16, 20, 24, 32] {
            let format = Format {
                rate: 192_000,
                depth,
                ..PCM
            };
            let shift = 32 - depth;
            let lsb = 1 << shift;
            let input = [0x6000_0000, -0x6000_0000, lsb, -3 * lsb];
            let mut chain = [gain(2.0), meter.instantiate().unwrap(), gain(0.5)];

            process_chain(&mut chain, &input, format, &mut output, &mut stage);
            assert_eq!(output, input);
            let measured = chain[1].view.meters[0].value.unwrap();
            assert!((measured - 20.0 * 1.5_f32.log10()).abs() < 0.001);

            // Halving a one-LSB signal before doubling must also recover it.
            chain.swap(0, 2);
            process_chain(&mut chain, &input, format, &mut output, &mut stage);
            assert_eq!(output, input);

            process_chain(&mut chain[..1], &input, format, &mut output, &mut stage);
            assert_eq!(output, [0x3000_0000, -0x3000_0000, 0, -2 * lsb]);

            process_chain(&mut chain[2..], &input, format, &mut output, &mut stage);
            assert_eq!(
                output,
                [i32::MAX & (-1 << shift), i32::MIN, 2 * lsb, -6 * lsb]
            );

            process_chain(&mut chain[1..2], &input, format, &mut output, &mut stage);
            assert!(output.is_empty());
            assert_eq!(chain[1].view.meters[4].value, Some(measured));
        }
    }

    #[test]
    fn vectorscope_measures_stereo_and_mono_without_processing_pcm() {
        let definition = PluginDefinition::from_bytes(
            &wat::parse_str(include_str!("../../plugins/vectorscope.wat")).unwrap(),
            "vectorscope",
        )
        .unwrap();
        let mut plugin = definition.instantiate().unwrap();
        let mut output = Vec::new();
        let mut stage = Vec::new();
        let level = 0x4000_0000;
        for (samples, correlation, balance) in [
            ([level, level, -level, -level], Some(1.0), Some(0.0)),
            ([level, -level, -level, level], Some(-1.0), Some(0.0)),
            ([level, 0, -level, 0], None, Some(-1.0)),
            ([0, level, 0, -level], None, Some(1.0)),
            ([level, level, -level, level], Some(0.0), Some(0.0)),
            ([0, 0, 0, 0], None, None),
        ] {
            plugin.reset().unwrap();
            process_chain(
                std::slice::from_mut(&mut plugin),
                &samples,
                PCM,
                &mut output,
                &mut stage,
            );
            assert!(output.is_empty());
            assert!(plugin.view.error.is_none());
            assert_eq!(plugin.view.meters[0].value, correlation);
            assert_eq!(plugin.view.meters[1].value, balance);
        }

        plugin.reset().unwrap();
        let mono = Format {
            channels: 1,
            floating: true,
            depth: 32,
            rate: 44_100,
            ..PCM
        };
        let mut input = [0.25_f32.to_bits() as i32; BLOCK_FRAMES];
        input[0] = f32::NAN.to_bits() as i32;
        plugin.run(&input, mono, &mut output).unwrap();
        assert_eq!(plugin.view.meters[0].value, Some(1.0));
        assert_eq!(plugin.view.meters[1].value, Some(0.0));
        assert!(output.is_empty());
    }

    fn fft_definition() -> PluginDefinition {
        PluginDefinition::from_bytes(
            &wat::parse_str(include_str!("../../plugins/fft.wat")).unwrap(),
            "fft",
        )
        .unwrap()
    }

    const DEFAULT_FFT_BINS: usize = 4096;
    const HIGH_FFT_BINS: usize = 8192;

    fn feed_fft(plugin: &mut Plugin, samples: &[i32], format: Format, output: &mut Vec<i32>) {
        for block in samples.chunks(BLOCK_FRAMES * format.channels as usize) {
            plugin.run(block, format, output).unwrap();
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn fft_bins(
        plugin: &mut Plugin,
        sample_rate: u32,
        bit_depth: Option<u32>,
        bin_count: usize,
    ) -> [Vec<f32>; 3] {
        let deadline = Instant::now() + Duration::from_secs(2);
        let frame = loop {
            let view = plugin.snapshot();
            assert!(view.error.is_none(), "{:?}", view.error);
            if let Some(frame) = view
                .spectrum_data
                .filter(|frame| frame.bin_count == bin_count)
            {
                break frame;
            }
            assert!(
                Instant::now() < deadline,
                "Spectrum worker produced no FFT with {bin_count} bins"
            );
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(frame.format.sample_rate, sample_rate);
        assert_eq!(frame.format.bit_depth, bit_depth);
        let both = STANDARD.decode(&frame.bins).unwrap();
        let channels = STANDARD
            .decode(frame.channel_bins.as_ref().unwrap())
            .unwrap();
        let bytes_per_spectrum = bin_count * size_of::<f32>();
        assert_eq!(both.len(), bytes_per_spectrum);
        assert_eq!(channels.len(), 2 * bytes_per_spectrum);
        let (left, right) = channels.split_at(bytes_per_spectrum);
        [both.as_slice(), left, right].map(|bytes| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes)
                .collect()
        })
    }

    #[test]
    fn fft_uses_latest_pcm_at_the_stream_rate_and_preserves_samples() {
        const SIZE: usize = DEFAULT_FFT_BINS * 2;
        const TONE_BIN: usize = 128;
        const LEFT_BIN: usize = 256;
        const RIGHT_BIN: usize = 384;
        let definition = fft_definition();
        assert!(definition.view.spectrum_channels);
        assert_eq!(definition.view.controls[0].label, "FFT resolution");
        assert_eq!(definition.view.controls[0].choices, ["4096", "8192"]);
        assert_eq!(definition.view.controls[0].value, 0.0);
        let mut plugin = definition.instantiate().unwrap();
        let mut output = Vec::new();
        let mut stage = Vec::new();
        let integer = Format {
            rate: 48_000,
            ..PCM
        };
        let stereo: Vec<_> = (0..SIZE + 101)
            .flat_map(|index| {
                let phase = std::f64::consts::TAU * index as f64 / SIZE as f64;
                let tone = 0.5 * (phase * TONE_BIN as f64).cos();
                let left = 0.125 * (phase * LEFT_BIN as f64).sin();
                let right = 0.25 * (phase * RIGHT_BIN as f64).sin();
                [tone + left + 0.25, -tone + right + 0.125]
                    .map(|sample| ((sample * f64::from(1 << 23)).round() as i32) << 8)
            })
            .collect();
        for block in stereo.chunks(398) {
            process_chain(
                std::slice::from_mut(&mut plugin),
                block,
                integer,
                &mut output,
                &mut stage,
            );
            assert!(output.is_empty());
            assert!(stage.is_empty());
            assert!(plugin.snapshot().error.is_none());
            thread::sleep(Duration::from_millis(1));
        }
        let [spectrum, left, right] = fft_bins(&mut plugin, 48_000, Some(24), DEFAULT_FFT_BINS);
        let peak = spectrum
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1));
        assert_eq!(peak.unwrap().0 + 1, TONE_BIN);
        assert!((spectrum[TONE_BIN - 1] - 0.5).abs() < 1e-6);
        assert!((spectrum[TONE_BIN] - 0.5 * 0.48829 / (2.0 * 0.35875)).abs() < 1e-6);
        assert!(spectrum[0] < 1e-6);
        assert!(spectrum[DEFAULT_FFT_BINS - 1] < 1e-6);
        assert!((left[LEFT_BIN - 1] - 0.125).abs() < 1e-6);
        assert!(right[LEFT_BIN - 1] < 1e-6);
        assert!((right[RIGHT_BIN - 1] - 0.25).abs() < 1e-6);
        assert!(left[RIGHT_BIN - 1] < 1e-6);
        assert!((spectrum[RIGHT_BIN - 1] - 0.25 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);

        let sixteen_bit = Format {
            depth: 16,
            ..integer
        };
        let constant = vec![0x4000_0000; SIZE * 2];
        feed_fft(&mut plugin, &constant, sixteen_bit, &mut output);
        assert!(
            fft_bins(&mut plugin, 48_000, Some(16), DEFAULT_FFT_BINS)
                .iter()
                .flatten()
                .all(|bin| *bin == 0.0)
        );

        let mono = Format {
            channels: 1,
            mask: 1,
            depth: 32,
            floating: true,
            ..PCM
        };
        let floating: Vec<_> = (0..SIZE)
            .map(|index| {
                (if index.is_multiple_of(2) {
                    0.75_f32
                } else {
                    -0.75
                })
                .to_bits() as i32
            })
            .collect();
        let (partial, tail) = floating.split_at(SIZE - 1);
        feed_fft(&mut plugin, partial, mono, &mut output);
        assert!(plugin.snapshot().spectrum_data.is_none());
        feed_fft(&mut plugin, tail, mono, &mut output);
        for spectrum in fft_bins(&mut plugin, 96_000, None, DEFAULT_FFT_BINS) {
            assert!((spectrum[DEFAULT_FFT_BINS - 1] - 0.75).abs() < 1e-6);
            assert!(spectrum[0] < 1e-6);
        }
        assert!(output.is_empty());

        plugin.reset().unwrap();
        assert!(plugin.snapshot().spectrum_data.is_none());
        let constant = vec![0.25_f32.to_bits() as i32; SIZE];
        feed_fft(&mut plugin, &constant, mono, &mut output);
        assert!(
            fft_bins(&mut plugin, 96_000, None, DEFAULT_FFT_BINS)
                .iter()
                .flatten()
                .all(|bin| *bin == 0.0)
        );
    }

    #[test]
    fn fft_switches_resolutions_and_limits_off_bin_leakage_in_both() {
        let mut plugin = fft_definition().instantiate().unwrap();
        let mono = Format {
            rate: 44_100,
            channels: 1,
            mask: 1,
            depth: 16,
            ..PCM
        };
        let samples: Vec<_> = (0..2 * HIGH_FFT_BINS + 101)
            .map(|index| {
                let phase = std::f64::consts::TAU * 1000.0 * index as f64 / f64::from(mono.rate);
                ((0.8 * phase.sin() + 0.125) * 32768.0).round() as i32 * (1 << 16)
            })
            .collect();
        let (first, rest) = samples.split_at(2 * DEFAULT_FFT_BINS);
        let mut output = Vec::new();
        feed_fft(&mut plugin, first, mono, &mut output);
        let [default, _, _] = fft_bins(&mut plugin, mono.rate, Some(16), DEFAULT_FFT_BINS);
        assert!(default[0] < 2e-5, "unexpected low bin: {}", default[0]);
        assert!(default[222] < 2e-5, "unexpected leakage near 1.2 kHz");
        assert!((default[185] - 0.8).abs() < 0.03);

        assert!(plugin.set_param(0, 0.5).is_err());
        plugin.set_param(0, 1.0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while plugin.snapshot().spectrum_data.is_some() {
            assert!(
                Instant::now() < deadline,
                "Previous resolution stayed visible"
            );
            thread::sleep(Duration::from_millis(1));
        }
        let (partial, tail) = rest.split_at(2 * HIGH_FFT_BINS - first.len() - 1);
        feed_fft(&mut plugin, partial, mono, &mut output);
        assert!(plugin.snapshot().spectrum_data.is_none());
        feed_fft(&mut plugin, tail, mono, &mut output);
        let [high, left, right] = fft_bins(&mut plugin, mono.rate, Some(16), HIGH_FFT_BINS);
        let (peak, amplitude) = high
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert_eq!(peak + 1, 372);
        assert!((amplitude - 0.8).abs() < 0.08);
        assert!(high[0] < 2e-5, "unexpected low bin: {}", high[0]);
        assert!(high[445] < 2e-5, "unexpected leakage near 1.2 kHz");
        assert!((left[peak] - amplitude).abs() < 1e-6);
        assert!((right[peak] - amplitude).abs() < 1e-6);
        assert!(output.is_empty());

        plugin.set_param(0, 0.0).unwrap();
        let [resumed, _, _] = fft_bins(&mut plugin, mono.rate, Some(16), DEFAULT_FFT_BINS);
        assert!(resumed[0] < 2e-5);
        assert!((resumed[185] - 0.8).abs() < 0.03);
    }

    #[test]
    fn a_plugin_that_never_returns_runs_out_of_fuel() {
        let bytes = wat::parse_str(
            r#"
          (module
            (memory (export "memory") 1)
            (func (export "abi_version") (result i32) i32.const 1)
            (func (export "plugin_kind") (result i32) i32.const 1)
            (func (export "buffer_ptr") (result i32) i32.const 0)
            (func (export "process") (param i32 i32 i32 i32 i32 i32) (result i32)
              (loop $forever (br $forever)) (i32.const 0)))
        "#,
        )
        .unwrap();
        let mut plugin = PluginDefinition::from_bytes(&bytes, "loop")
            .unwrap()
            .instantiate()
            .unwrap();
        let mut output = Vec::new();
        process_chain(
            std::slice::from_mut(&mut plugin),
            &[i32::MAX, -123_456_789],
            Format { depth: 32, ..PCM },
            &mut output,
            &mut Vec::new(),
        );
        assert!(plugin.view.error.is_some());
        assert!(output.is_empty());
    }
}
