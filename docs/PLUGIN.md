# Build a Bitstream plugin

Bitstream hosts WebAssembly core modules through Wasmi on Windows, Linux, and macOS. The host processes up to 15 active instances in chain order. An **Analyzer** measures PCM at its position in the chain. A **DSP** module writes processed samples back to the current buffer, and the next plugin receives those samples. The same module binaries and ABI version 1 work across all three platforms. [Host implementation](../src-tauri/src/plugin.rs)

## Start with an example

Use [true-peak.wat](../plugins/true-peak.wat) for an inter-sample peak meter, [vectorscope.wat](../plugins/vectorscope.wat) for a stereo analyzer with a live trace, [fft.wat](../plugins/fft.wat) for a frequency analyzer, [loudness.wat](../plugins/loudness.wat) for a filter with a bypass checkbox, [tube-stage.wat](../plugins/tube-stage.wat) for a nonlinear effect with preset switching, or [gain-control.wat](../plugins/gain-control.wat) for linked attenuation and Mid/Side power transfer. Keep the module source in the checkout and compile WAT with the repository's [compile_plugin example](../src-tauri/examples/compile_plugin.rs).

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml --example compile_plugin -- plugins/true-peak.wat plugins/loudness.wat plugins/vectorscope.wat plugins/fft.wat plugins/tube-stage.wat plugins/gain-control.wat plugins/room-correction.wat
```

The compiler writes a `.wasm` file beside each `.wat` input. Use the same command with the path to your own WAT file. Other toolchains can emit the same freestanding WebAssembly module if they produce the required exports and memory layout.

The Linux and macOS portable scripts compile the examples automatically and put them in `plugins/` beside `Bitstream.AppImage` or `Bitstream.app`. For the Windows portable build, run the command above and keep the resulting `plugins/` folder beside `Bitstream.exe`. [Portable builds](../README.md#build-a-portable-copy)

The **Plugins** view shows the folder Bitstream watches. The app can also discover the checkout's `plugins/` folder or use `plugins/` in its per-user app data. Copy your `.wasm` files to the displayed folder when it differs from the compiler output directory. Bitstream discovers files while it is running. Replacing a file updates the available definition for future activations. Remove and reactivate an existing chain entry to test the replacement.

## Module and exports

Emit a WebAssembly core module with zero imports and no start function. The host supports WebAssembly SIMD and supplies no WASI services. Keep the binary at or below 512 KiB and linear memory at or below 4 MiB. Every active instance has its own memory, globals, meter state, and settings.

| Export | Signature | Contract |
|---|---|---|
| `memory` | Linear memory | Reserve 65,536 bytes for PCM, starting at the address returned by `buffer_ptr`. |
| `abi_version` | `() -> i32` | Return `1`. |
| `plugin_kind` | `() -> i32` | Return `0` for an Analyzer or `1` for a DSP plugin. |
| `buffer_ptr` | `() -> i32` | Return a byte offset aligned to four bytes. The buffer must fit in memory when the host instantiates the module. |
| `scope_ptr` | `() -> i32` | Required when the UI declares `"scope": true`. Return the four-byte-aligned byte offset of a separate 4,096-byte trace buffer. |
| `spectrum_ptr` | `() -> i32` | Required when the UI declares `"spectrum": true`. Return the four-byte-aligned byte offset of a separate spectrum buffer with one `f32` per bin. |
| `spectrum_channels_ptr` | `() -> i32` | Optional for a spectrum. Return the four-byte-aligned byte offset of a separate buffer for the left and right spectra with two `f32` values per bin. |
| `spectrum_max_bins` | `() -> i32` | Optional for variable-size spectra. Return the bin capacity of each spectrum, between 1,024 and 8,192 inclusive. The default capacity is 1,024 bins. |
| `spectrum` | `() -> i32` | Required for a spectrum. Return `0` if no new spectrum is ready or `1` for a new 1,024-bin spectrum. With `spectrum_max_bins`, values from `2` through the declared capacity report the number of bins written. |
| `transfer_curve_ptr` | `(preset: i32) -> i32` | Required with `transferCurveControl`. Return the aligned address of 257 little-endian `(input, output)` pairs of `f32` for the requested preset. |
| `transfer_range_ptr` | `() -> i32` | Required with `transferCurveControl`. Return the aligned address of the block's two little-endian `f32` input extrema. |
| `peak_histogram_quarter_db_ptr` | `() -> i32` | Export for a true-peak analyzer with 0.25 dB bins. Return the four-byte-aligned byte offset of a separate 4,064-byte histogram buffer. |
| `peak_histogram_half_db_ptr` | `() -> i32` | Supported for existing true-peak analyzers with 0.5 dB bins. Return the four-byte-aligned byte offset of a separate 2,048-byte histogram buffer. |
| `peak_histogram_ptr` | `() -> i32` | Supported for existing true-peak analyzers with 1 dB bins. Return the four-byte-aligned byte offset of a separate 1,040-byte histogram buffer. |
| `finish` | `() -> ()` | Required for a true-peak analyzer. Complete pending measurements at PCM end of stream. |
| `process` | `(ptr, frames, channels, rate, depth, kind) -> i32` | Accept six `i32` arguments. Return `0` on success. A DSP plugin writes output in place. |
| `reset` | `() -> ()` | Required for a spectrum or true-peak analyzer and optional otherwise. Clear stream history when playback starts or seeks, including transitions that reuse an open audio output. Spectrum plugins also reset on PCM format changes. Preserve parameter values. |
| `meter` | `(index: i32) -> f32` | Required when the UI declares meters. Return the value in the declared display unit. |
| `set_param` | `(index: i32, value: f32) -> ()` | Required when the UI declares controls. Apply a value to this instance. |

The host sets declared control defaults when it instantiates a plugin and calls `meter` after successful processing. A trap, nonzero `process` result, or exhausted fuel bypasses the instance and playback continues. Fuel limits the WebAssembly instructions each call can execute, independently of CPU utilization. A DSP `process` call receives 4,096 units plus 96 per frame for shared work such as parameter ramps and 240 per interleaved sample. Keep hot loops bounded by the current block size and keep meter reads inexpensive. The host's current fuel budgets are defined beside the ABI calls in [plugin.rs](../src-tauri/src/plugin.rs).

## Process PCM safely

- Each call contains up to 512 frames and 32 channels. The host writes `frames * channels` little-endian 32-bit words. Expect shorter blocks and use the provided channel count. The byte address for frame `f`, channel `c` is `ptr + 4 * (f * channels + c)`.
- For `kind = 0`, read signed, left-aligned integer PCM. Recover an original sample with an arithmetic right shift by `32 - depth`. A 24-bit sample of −1 arrives as `0xffffff00`. DSP output uses the same left-aligned representation, and arithmetic should handle full-scale values without wrapping.
- For `kind = 1`, reinterpret each word as IEEE 754 `f32`. The host passes `depth = 32`. Preserve finite floating-point headroom across DSP stages. Bitstream replaces nonfinite DSP output with zero and clamps processed float samples at the end of the chain.
- `rate` is in Hz. Use it to compute any rate-dependent filter or meter timing. Preserve the frame count, channel layout, rate, and representation across a DSP stage. Analyzer writes are discarded by the host.
- If an active DSP stage is present, all stages receive `kind = 1` and `depth = 32`. The host converts integer samples at the chain input and rounds once to the original integer depth at the chain output, saturating to the representable range. Integer PCM with more than 25 bits of sample precision may lose low bits in the FP32 conversion. Analyzers alone receive the original PCM representation. Each stage sees the result of earlier DSP stages. Keep per-channel history inside the instance and carry it across calls when measuring peaks or applying filters.

## Declare the GUI

Put UTF-8 JSON in a custom section named `bitstream.ui`. The WAT examples use `(@custom "bitstream.ui" "...")` with the JSON string escaped for WAT. The section is optional and is limited to 8 KiB. Bitstream uses the filename stem if the display name is omitted or blank.

```json
{
  "name": "Example effect",
  "meters": [
    { "label": "Peak amplitude", "unit": "%", "min": 0, "max": 100 }
  ],
  "controls": [
    { "label": "Gain", "unit": "×", "min": 0, "max": 2, "step": 0.01, "value": 0.5 }
  ]
}
```

Arrays may be omitted and can contain up to eight meters and ten controls. `unit` is optional. Use finite increasing bounds, positive control steps, and a default `value` inside the control's range. Meter and control indices are zero-based and follow their respective arrays. Bitstream renders the meters and sliders in its own resizable window for each active instance.

To render a selector, add a `choices` array of two to sixteen labels to a control. Use `min: 0`, `max` equal to the last choice index, `step: 1`, and an integer default. The value passed to `set_param` is the index of the selected choice.

To render a checkbox, set `checkbox: true`, `min: 0`, `max: 1`, and `step: 1`. Use a default `value` of 0 for unchecked or 1 for checked. The host passes those same values to `set_param`.

To make a checkbox link two sliders, set `links` to an array of two distinct zero-based slider indices. A slider can belong to one link. The sliders must have identical ranges and steps, and identical defaults when the link starts checked. Enabling the link calls `set_param` for the checkbox and sets both sliders to the lower value. While checked, adjusting either slider calls `set_param` for both.

A slider can use `minLabel` to replace the numeric readout at its minimum, such as `"minLabel": "Mute"`. A slider with `min` equal to `-max` can use `endLabels`, an array in left-to-right order such as `["Side", "Mid"]`. The readout shows **Center** at zero and the magnitude and direction elsewhere. These labels also supply accessibility text. The module receives numeric values.

### Expose a vectorscope trace

Set `"scope": true` in `bitstream.ui` to add the goniometer display. Plugins that omit this field keep the standard meter and control interface.

- Export `scope_ptr` and reserve room for 512 consecutive pairs of little-endian `f32` coordinates. The trace buffer must fit in initial memory and be disjoint from the entire PCM buffer.
- For each successful `process` call, write one `(x, y)` pair for every input frame, in order, starting at `scope_ptr`. Use Side for X and Mid for Y, with positive values upward on the vertical axis. The example uses `x = (right - left) / 2` and `y = (left + right) / 2`.
- The host keeps up to 8,192 recent coordinate pairs per instance and sends new pairs only to that instance's live window. Line mode connects consecutive frames and breaks across missing frames or playback resets. Dot mode shows individual positions. Nonfinite coordinates are displayed as zero. Trace style, scale, glow time, and freeze belong to the window.
- Use regular `meter` exports for correlation and balance. Return a nonfinite value for an undefined measurement. The example measures the first two channels, mirrors mono to both inputs, and smooths channel powers and cross-power with an approximately 300 ms time constant. Correlation is the normalized cross-power. Balance is the signed RMS difference divided by the RMS sum, from −1 (fully left) to +1 (fully right).

### Expose a frequency spectrum

Set `"spectrum": true` in `bitstream.ui` to add the spectrum display to an analyzer. A plugin can declare one chart.

- Spectrum analyzers run on a background worker at their position in the chain. Use `process` to collect PCM. The worker calls `spectrum` up to 20 times per second after new PCM arrives. For variable-size spectra, a control change can also request a new spectrum from buffered PCM. The per-call fuel budget is 1,000,000 without `spectrum_max_bins`, 5,000,000 for a declared capacity up to 4,096, and 12,000,000 for a larger capacity. A trap or invalid return code bypasses the plugin. If the analysis queue fills, playback continues and the worker resets the analyzer's history at the next captured PCM block.
- Write consecutive little-endian `f32` linear amplitudes relative to full scale. Reserve room for the full bin capacity in initial memory, disjoint from the PCM buffer. Omit DC. For `N` reported bins, bin `k` represents `k × rate / (2 × N)` Hz using the rate passed to `process`. Buffer index 0 is FFT bin 1, and the last index is Nyquist.
- To enable the channel selector, export `spectrum_channels_ptr`. Reserve room for twice the full bin capacity and keep the channel buffer inside initial memory and disjoint from the PCM and combined buffers. For `N` reported bins, write `N` left bins immediately followed by `N` right bins in the same format as the combined spectrum. Update all three spectra from the same PCM frames.
- The example analyzes the latest 8,192 frames at **4096** resolution (the default) or 16,384 frames at **8192** resolution. Both use a periodic four-term Blackman–Harris window and subtract the window-weighted mean. The example combines the first two channels by power and mirrors mono. The host displays amplitudes in percent of full scale or in dBFS.
- The host's **Averaging** control is specific to each active instance. The worker keeps up to 50 spectra and averages the selected number of recent linear amplitudes for each combined, left, and right bin before the display converts them to dBFS or percent. At 0, the display uses the latest spectrum. The worker counts every new spectrum the module returns, and resets its history on a stream reset, an analysis gap, or a bin count change.
- The frequency axis opens with **Log frequency** enabled. The logarithmic amplitude scale uses the source PCM depth for its floor, including when the chain processes the samples in FP32. It shows −140 to 0 dBFS for 16-bit and floating-point PCM (including decoded MP3), −160 to 0 dBFS for 24-bit PCM, and −100 to 0 dBFS for other integer depths. Actual noise per bin depends on the window and signal.

### Expose true-peak meters and a histogram

Set `"truePeak": true` in `bitstream.ui` on an analyzer and declare eight meters. The first four report each block's peaks in Left, Right, Mid, and Side order. The last four report their respective maxima since the stream opened. Return dBTP readings and clear both sets of readings in `reset`. The scale runs from −36 to +3 dBTP, with red above 0 dBTP. Numeric readings retain values beyond the scale.

- Export `peak_histogram_quarter_db_ptr` for 254 bins of four interleaved little-endian `u32` counts in the same channel order. Place the buffer outside the PCM buffer. Bin 0 represents levels below −60 dBTP. Bins 1 through 252 represent successive 0.25 dB intervals from −60 up to +3 dBTP. Bin 253 counts +3 dBTP and higher. Count each channel's highest peak once per 25 ms window of PCM and close the final partial window in `finish`.
- The host also accepts `peak_histogram_half_db_ptr` for 128 bins with 0.5 dB intervals and 50 ms windows and `peak_histogram_ptr` for 65 bins with 1 dB intervals and 100 ms windows. Both use the same underflow and overflow thresholds.
- The example uses a WebAssembly SIMD implementation of the Annex 2 FIR at 4× through 48 kHz, evaluates two phases per input frame through 96 kHz, and measures native sample peaks at higher rates. It uses the first two channels and mirrors mono. Mid is `(L + R) / 2` and Side is `(L - R) / 2`. [ITU-R BS.1770-5 Annex 2](https://www.itu.int/rec/R-REC-BS.1770-5-202311-I/en)
- The live stripes target 20 updates per second. Bitstream displays each channel's highest measured true peak across all readings between bar updates, including samples accumulated during a delayed update. Peak markers rise with the stripes and accelerate down the scale as the level falls. The histogram and maxima remain available at the end of playback. Opening or reopening the stream, including seeking or resuming, resets the measurements.

## Gain Control power transfer

Gain Control computes Mid as `(L + R) / 2` and Side as `(L − R) / 2`. It scales the source waveform by `sqrt(1 − feed²)` and adds `feed × source` to the destination waveform. It uses roughly 120 ms of smoothed Left and Right power to compensate the stereo pair for constructive or destructive mixing before applying output gains. At strong channel imbalances the crossfeed polarity can ramp to avoid cancellation. This keeps average energy stable on steady signals. Short-term energy can vary with the mix and while the estimate adapts. Gain and transfer changes ramp over about 20 ms. A stream reset clears the measurements and keeps the selected settings.

## Tube Stage curves

Each tube has a static loaded curve for single-ended Class A and push-pull Class AB. Drive scales the grid swing and applies reciprocal gain after the transfer. At 0 dB Drive a full-scale peak corresponds to a grid swing equal to the magnitude of the selected stage’s bias voltage. Each curve has unity small-signal gain. The models use Koren plate-current equations, with a fitted harmonic response for the single-ended 300B. Push-pull uses matched tubes and an ideal center-tapped transformer. As drive increases, conduction shifts toward one tube at a time. The positive-grid knee approximates grid-current loading. These are representative operating points for a static simulation, with fixed screen voltage where applicable. [Koren's plate-current equations](https://www.i-t.com/blog/updating-norman-korens-tube-amplifier-design/improved-vacuum-tube-models-for-spice/) · [Published tube curve fits](https://github.com/lucasmoraeseng/CanisTech_LTSpice/blob/main/bkp_Ltspice_org/lib/sub/Tubes_Koren.lib) · [Svetlana 300B fit](https://github.com/smalcolmbrown/Koren_Tubes/blob/main/Koren_Tubes_25.cir) · [Push-pull load lines](https://www.valvewizard.co.uk/pp.html)

| Tube | Single-ended plate / grid / screen | Load | Push-pull plate / grid / screen | Plate-to-plate load |
|---|---:|---:|---:|---:|
| 12AX7 / ECC83 | 165 / −1.5 / — V | 100 kΩ | 165 / −1.9 / — V | 200 kΩ |
| 12AU7 / ECC82 | 145 / −6 / — V | 22 kΩ | 145 / −8 / — V | 44 kΩ |
| 6SN7 | 175 / −7 / — V | 33 kΩ | 175 / −10 / — V | 66 kΩ |
| 300B | 350 / −74 / — V | 3 kΩ | 350 / −86 / — V | 5 kΩ |
| EL84 / 6BQ5 | 250 / −7.3 / 250 V | 5.2 kΩ | 300 / −11 / 300 V | 8 kΩ |
| EL34 | 250 / −13.5 / 250 V | 2 kΩ | 400 / −35 / 375 V | 3.4 kΩ |
| 6L6GC | 250 / −14 / 250 V | 2.5 kΩ | 450 / −38 / 400 V | 5.6 kΩ |
| KT88 | 250 / −16 / 250 V | 3 kΩ | 500 / −48 / 400 V | 4.3 kΩ |
| KT170 | 400 / −14 / 225 V | 3 kΩ | 400 / −25 / 225 V | 5 kΩ |

The KT170 uses a smooth fit to Tung-Sol’s plate and transfer curves at a 225 V screen voltage. Its single-ended model uses the datasheet test point. For push-pull, the model uses a colder bias and a representative 5 kΩ plate-to-plate load. [Tung-Sol KT170 datasheet](https://shop.ehx.com/catalog/tubes-specs/KT170%20TS.pdf)

The single-ended 300B curve uses the published harmonic measurements at 60 mA idle. It fits the second and third harmonics at a 74 V peak grid swing and extends that fit into smooth saturation above the reference swing. Western Electric's small-signal formulas predict that halving the grid swing drops the second harmonic by another 6 dB and the third by another 12 dB relative to the fundamental. The slight asymmetry near the bias point therefore produces a measurable second harmonic even when the highlighted span looks nearly straight. [Western Electric 300B operating table and formulas](https://sepeaaudio.com/content/Western_Electric_300B_Vacuum_Tube_for_Audio_Amplifiers_Specifications_Datasheet.pdf#page=3)

The module upsamples the input to 2× with a half-band FIR, then uses the same filter to decimate the nonlinear residual. It removes DC from the residual near 5 Hz and adds the result to the linear signal delayed by five PCM frames. Bypass ramps to the undelayed input. A stream reset clears filter history and retains settings. After changing a model, run `python scripts/generate-tube-curves.py` from the checkout and recompile the WAT. The embedded curves let ordinary plugin builds run without Python.

A DSP can show a transfer curve by declaring `transferCurveControl` as the zero-based index of its preset selector in `bitstream.ui`. Optionally declare `transferCurveModeControl` as the index of a second selector. For two selectors, the index passed to `transfer_curve_ptr` is `mode * preset_count + preset`. With one selector the choice index is used directly. Reserve separate curve and input range buffers, both disjoint from the host PCM buffer. Supply finite points in strictly increasing input order with negative and positive endpoints. Bitstream caches the curves during discovery. After each block, write the lowest and highest input in curve coordinates, or `+inf, -inf` if no sample drove the curve. Tube Stage measures both oversampling phases after Drive across all channels. Its plot follows the selected tube and stage while the DSP crossfades between curves.

## Verify the plugin in Bitstream

1. Confirm the compiled module appears under **Available plugins**. Check any loader error shown in that view before adding it to the chain.
2. Activate it and double-click its active entry. Play a local audio file and check that meters update and changes to controls affect that instance.
3. If the plugin supports both PCM kinds, test an integer lossless track and a lossy track that decodes to float. Exercise the rates, channel counts, and short blocks your algorithm supports.
4. For a DSP plugin, place copies of True Peak Meter before and after it and compare their readings. For an analyzer, confirm that activating it alone preserves the direct route and the sample values. Add two copies of an adjustable plugin to verify that their settings are independent.
5. For the vectorscope, check a centered in-phase tone for a vertical line and +1 correlation, an opposite-polarity pair for a horizontal line and −1 correlation, and a left-only tone for the left diagonal and −1 balance. Resize the live window while a trace is held to verify that the grid and trace scale together.
6. For the FFT, check that **Log frequency** starts enabled. Play a 750 Hz tone at 48 kHz and check for a peak at bin 128 at **4096** resolution and bin 256 at **8192** resolution, with Nyquist at 24 kHz in both. At 96 kHz, expect bins 64 and 128, with Nyquist at 48 kHz. Switch to linear spacing and drag the frequency axis to check that the peak follows the grid. A half-scale tone reads 50% or approximately −6 dBFS. Hover over the peak to read **0.750 kHz** and its level in dBFS. Use a tone that switches between two levels to compare **Averaging** at 0 and 50 and verify that **Peak hold** retains the higher level. A constant signal produces no visible peak.
7. For the True Peak Meter, play a faded 12 kHz tone at 48 kHz with samples `+0.9, +0.9, −0.9, −0.9` at steady state. Check for approximately +2.14 dBTP and histogram activity above zero. With the opposite polarity on the right, the Side peak matches Left and Right and Mid stays silent.
8. For Tube Stage, put FFT after the **300B** in **Single-ended · Class A** at 0 dB Drive and use −6 dB Output trim for headroom. A full-scale 750 Hz tone at 48 kHz should produce harmonics at 1.5 kHz and 2.25 kHz, about 26 and 38 dB below the fundamental. At half-scale, expect about 32 and 50 dB below. Switch **Stage** to **Push-pull · Class AB** and check that the plot updates for the same tube and the 1.5 kHz harmonic disappears. Toggle Bypass while listening for a smooth transition.
9. To verify the single-ended 300B near its bias point, play a 1 kHz tone with a sample peak of about −2.75 dBFS at 44.1 kHz. Set **Drive** to −24 dB and **Output trim** to 0 dB. The transfer curve should show a driven range of about −0.046× to +0.046×. Measured relative to the 1 kHz fundamental, the 2 kHz harmonic should be about −53 dB and the 3 kHz harmonic about −92 dB. The FFT window can shift the displayed levels slightly when the tones fall between bins.
10. Put **True Peak Meter** after the last DSP when checking output headroom. An over-full-scale sample can pass through the chain in FP32, then clip during final requantization. Clipping creates extra harmonics that can fold back into the audible band. At 44.1 kHz, a 24 kHz component folds to 20.1 kHz. If nearby peaks appear in a capture of the clipped output, lower **Output trim** at the same Drive and repeat the measurement.
11. For Gain Control, play a stereo tone. With **Link left & right** checked, set either gain to −20 dB and confirm both channels drop by 20 dB. Unlink the gains, mute one channel, then re-enable the link and verify both channels mute. Restore the gains to 0 dB and play a steady signal containing both Mid and Side. Check that the **Mid** endpoint makes the channels equal and the **Side** endpoint makes them equal in level and opposite in polarity. Compare average stereo power before and after the transfer with enough headroom to avoid clipping.

Run the host's [Rust tests](../AGENTS.md#build-and-verification) when changing the ABI or chain processing. The tests in [plugin.rs](../src-tauri/src/plugin.rs) exercise the example modules, ordered processing, independent instances, and fuel exhaustion.
