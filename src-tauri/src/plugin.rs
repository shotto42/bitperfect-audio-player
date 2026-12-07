use std::{fs::File, io::Read, path::Path, sync::Arc};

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
pub use spectrum::SpectrumFrame;
use spectrum::{Spectrum, SpectrumWorker};

pub const BLOCK_FRAMES: usize = 512;
const MAX_CHANNELS: usize = 32;
const MAX_MODULE_BYTES: u64 = 512 * 1024;
const MAX_MEMORY: usize = 4 * 1024 * 1024;
const MAX_UI_ITEMS: usize = 8;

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
    min: f32,
    max: f32,
    step: f32,
    value: f32,
}

#[derive(Default, Deserialize)]
struct Panel {
    name: Option<String>,
    #[serde(default)]
    scope: bool,
    #[serde(default)]
    spectrum: bool,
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
    #[serde(skip)]
    spectrum_data: Option<Arc<SpectrumFrame>>,
    meters: Vec<Meter>,
    controls: Vec<Control>,
}

#[cfg(feature = "desktop")]
impl PluginView {
    pub fn spectrum_frame(&self) -> Option<SpectrumFrame> {
        self.spectrum_data.as_deref().cloned()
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
            panel.meters.len() <= MAX_UI_ITEMS && panel.controls.len() <= MAX_UI_ITEMS,
            "Too many plugin interface elements"
        );
        ensure!(
            !(panel.scope && panel.spectrum),
            "Plugin may declare either a scope or a spectrum"
        );
        for meter in &panel.meters {
            ensure!(
                meter.min.is_finite() && meter.max.is_finite() && meter.min < meter.max,
                "Invalid meter range"
            );
        }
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
            if !control.choices.is_empty() {
                ensure!(
                    (2..=MAX_UI_ITEMS).contains(&control.choices.len())
                        && control.choices.iter().all(|label| !label.trim().is_empty())
                        && control.min == 0.0
                        && control.max == (control.choices.len() - 1) as f32
                        && control.step == 1.0
                        && control.value.fract() == 0.0,
                    "Invalid control choices"
                );
            }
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
            spectrum_data: None,
            meters: panel.meters,
            controls: panel.controls,
        };
        PluginInstance::instantiate(&module, &mut view)?;
        Ok(Self { module, view })
    }

    pub fn instantiate(&self) -> Result<Plugin> {
        let mut view = self.view.clone();
        let instance = PluginInstance::instantiate(&self.module, &mut view)?;
        let runtime = if view.spectrum {
            Runtime::Spectrum(SpectrumWorker::spawn(instance, view.clone())?)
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
        if let Some(param) = &param {
            for (index, control) in view.controls.iter().enumerate() {
                store.set_fuel(20_000)?;
                param.call(&mut store, (index as i32, control.value))?;
            }
        }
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
        self.store.set_fuel(4096 + input.len() as u64 * 240)?;
        let frames = input.len() / channels;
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

        if let Some(meter) = &self.meter {
            for (index, data) in view.meters.iter_mut().enumerate() {
                self.store.set_fuel(12_000)?;
                let value = meter.call(&mut self.store, index as i32)?;
                data.value = value.is_finite().then_some(value);
            }
        }
        if let Some(scope) = &mut self.scope {
            scope.capture(self.memory.data(&self.store), frames);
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

    pub fn set_param(&mut self, index: usize, value: f32) -> Result<()> {
        let control = self
            .view
            .controls
            .get_mut(index)
            .context("Unknown plugin control")?;
        ensure!(
            value.is_finite()
                && (control.min..=control.max).contains(&value)
                && (control.choices.is_empty() || value.fract() == 0.0),
            "Plugin control is out of range"
        );
        match &mut self.runtime {
            Runtime::Inline(instance) => instance.set_param(index, value)?,
            Runtime::Spectrum(worker) => worker.set_param(index, value)?,
            Runtime::Bypassed => return Ok(()),
        }
        control.value = value;
        Ok(())
    }

    pub fn run(&mut self, input: &[i32], format: Format, output: &mut Vec<i32>) -> Result<()> {
        let channels = format.channels as usize;
        ensure!(
            (1..=MAX_CHANNELS).contains(&channels),
            "Plugin does not support this channel count"
        );
        ensure!(
            input.len().is_multiple_of(channels) && input.len() <= BLOCK_FRAMES * channels,
            "Invalid PCM block size"
        );
        match &mut self.runtime {
            Runtime::Inline(instance) => instance.run(input, format, output, &mut self.view),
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
        self.scope_data = None;
        self.spectrum_data = None;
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
    for plugin in plugins
        .iter_mut()
        .filter(|plugin| plugin.view.error.is_none())
    {
        let samples = if processed.is_empty() {
            input
        } else {
            processed.as_slice()
        };
        match plugin.run(samples, format, stage) {
            Ok(()) if plugin.view.effect => {
                std::mem::swap(processed, stage);
                stage.clear();
            }
            Ok(()) => (),
            Err(error) => plugin.bypass_after_error(error),
        }
    }
    // Keep headroom between DSP stages. Clamp floating-point output only at the sink.
    if format.floating {
        for word in processed {
            *word = f32::from_bits(*word as u32).clamp(-1.0, 1.0).to_bits() as i32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use spectrum::SPECTRUM_BINS;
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

    #[test]
    fn chain_processes_in_order_and_repeated_plugins_have_independent_state() {
        let meter = PluginDefinition::from_bytes(
            &wat::parse_str(include_str!("../../plugins/sample-peak.wat")).unwrap(),
            "peak",
        )
        .unwrap();
        let gain = PluginDefinition::from_bytes(
            &wat::parse_str(include_str!("../../plugins/gain.wat")).unwrap(),
            "gain",
        )
        .unwrap();
        let original = [0x4000_0000, -0x2000_0000];
        let mut output = Vec::new();
        let mut stage = Vec::new();
        let mut chain = [
            meter.instantiate().unwrap(),
            gain.instantiate().unwrap(),
            meter.instantiate().unwrap(),
            gain.instantiate().unwrap(),
        ];
        chain[3].set_param(0, 0.25).unwrap();
        process_chain(&mut chain, &original, PCM, &mut output, &mut stage);
        assert_eq!(chain[0].view.meters[0].value, Some(50.0));
        assert_eq!(chain[2].view.meters[0].value, Some(25.0));
        assert_eq!(output, [0x0800_0000, -0x0400_0000]);

        chain.swap(0, 1);
        chain[1].reset().unwrap();
        process_chain(&mut chain, &original, PCM, &mut output, &mut stage);
        assert_eq!(chain[1].view.meters[0].value, Some(25.0));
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
        assert_eq!(frame.sample_rate, sample_rate);
        assert_eq!(frame.bit_depth, bit_depth);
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
        const SIZE: usize = SPECTRUM_BINS * 2;
        const TONE_BIN: usize = 32;
        const LEFT_BIN: usize = 64;
        const RIGHT_BIN: usize = 96;
        let definition = fft_definition();
        assert!(definition.view.spectrum_channels);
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
        }
        let [spectrum, left, right] = fft_bins(&mut plugin, 48_000, Some(24), SPECTRUM_BINS);
        let peak = spectrum
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1));
        assert_eq!(peak.unwrap().0 + 1, TONE_BIN);
        assert!((spectrum[TONE_BIN - 1] - 0.5).abs() < 1e-6);
        assert!((spectrum[TONE_BIN] - 0.25).abs() < 1e-6);
        assert!(spectrum[0] < 1e-6);
        assert!(spectrum[SPECTRUM_BINS - 1] < 1e-6);
        assert!((left[LEFT_BIN - 1] - 0.125).abs() < 1e-6);
        assert!(right[LEFT_BIN - 1] < 1e-6);
        assert!((right[RIGHT_BIN - 1] - 0.25).abs() < 1e-6);
        assert!(left[RIGHT_BIN - 1] < 1e-6);
        assert!((spectrum[RIGHT_BIN - 1] - 0.25 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);

        let sixteen_bit = Format {
            depth: 16,
            ..integer
        };
        let constant = [0x4000_0000; BLOCK_FRAMES * 2];
        for _ in 0..SIZE / BLOCK_FRAMES {
            plugin.run(&constant, sixteen_bit, &mut output).unwrap();
        }
        assert!(
            fft_bins(&mut plugin, 48_000, Some(16), SPECTRUM_BINS)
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
        for (index, block) in floating.chunks(BLOCK_FRAMES).enumerate() {
            plugin.run(block, mono, &mut output).unwrap();
            if index < 3 {
                assert!(plugin.snapshot().spectrum_data.is_none());
            }
        }
        for spectrum in fft_bins(&mut plugin, 96_000, None, SPECTRUM_BINS) {
            assert!((spectrum[SPECTRUM_BINS - 1] - 0.75).abs() < 1e-6);
            assert!(spectrum[0] < 1e-6);
        }
        assert!(output.is_empty());

        plugin.reset().unwrap();
        assert!(plugin.snapshot().spectrum_data.is_none());
        let constant = [0.25_f32.to_bits() as i32; BLOCK_FRAMES];
        for _ in 0..SIZE / BLOCK_FRAMES {
            plugin.run(&constant, mono, &mut output).unwrap();
        }
        assert!(
            fft_bins(&mut plugin, 96_000, None, SPECTRUM_BINS)
                .iter()
                .flatten()
                .all(|bin| *bin == 0.0)
        );
    }

    #[test]
    fn fft_removes_the_low_bin_artifact_and_resolves_off_bin_tones_in_measurement_mode() {
        const BIN_COUNT: usize = 4096;
        let mut plugin = fft_definition().instantiate().unwrap();
        let mono = Format {
            rate: 44_100,
            channels: 1,
            mask: 1,
            depth: 16,
            ..PCM
        };
        let samples: Vec<_> = (0..2 * BIN_COUNT)
            .map(|index| {
                let phase = std::f64::consts::TAU * 1000.0 * index as f64 / f64::from(mono.rate);
                ((0.8 * phase.sin() + 0.125) * 32768.0).round() as i32 * (1 << 16)
            })
            .collect();
        let (first, rest) = samples.split_at(2 * SPECTRUM_BINS);
        let mut output = Vec::new();
        for block in first.chunks(BLOCK_FRAMES) {
            plugin.run(block, mono, &mut output).unwrap();
        }
        let [live, _, _] = fft_bins(&mut plugin, mono.rate, Some(16), SPECTRUM_BINS);
        assert!(live[0] < 2e-5, "unexpected low bin: {}", live[0]);
        assert!(live[55] > 2e-4, "expected Hann leakage near 1.2 kHz");

        assert!(plugin.set_param(0, 0.5).is_err());
        plugin.set_param(0, 1.0).unwrap();
        for block in rest.chunks(BLOCK_FRAMES) {
            plugin.run(block, mono, &mut output).unwrap();
        }
        let [measurement, left, right] = fft_bins(&mut plugin, mono.rate, Some(16), BIN_COUNT);
        let (peak, amplitude) = measurement
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert_eq!(peak + 1, 186);
        assert!((amplitude - 0.8).abs() < 0.03);
        assert!(measurement[222] < live[55] * 0.1);
        assert!((left[peak] - amplitude).abs() < 1e-6);
        assert!((right[peak] - amplitude).abs() < 1e-6);
        assert!(output.is_empty());

        plugin.set_param(0, 0.0).unwrap();
        let [resumed, _, _] = fft_bins(&mut plugin, mono.rate, Some(16), SPECTRUM_BINS);
        assert!(resumed[0] < 2e-5);
        assert!(resumed[45] > 0.65);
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
        assert!(plugin.run(&[0, 0], PCM, &mut output).is_err());
        assert!(output.is_empty());
    }
}
