# Build a Bitstream plugin

Bitstream hosts WebAssembly core modules through Wasmi. An **Analyzer** measures PCM at its position in the active chain. A **DSP** module writes processed samples back to the current buffer, and the next plugin receives those samples. This guide describes ABI version 1 as implemented in [src-tauri/src/plugin.rs](../src-tauri/src/plugin.rs).

## Start with an example

Use [sample-peak.wat](../plugins/sample-peak.wat) for an analyzer with a live meter, [vectorscope.wat](../plugins/vectorscope.wat) for a stereo analyzer with a live trace, or [gain.wat](../plugins/gain.wat) for a DSP plugin with an adjustable control. Keep the module source in the checkout and compile WAT with the repository's [compile_plugin example](../src-tauri/examples/compile_plugin.rs).

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml --example compile_plugin -- plugins/sample-peak.wat plugins/gain.wat plugins/vectorscope.wat
```

The compiler writes a `.wasm` file beside each `.wat` input. Use the same command with the path to your own WAT file. Other toolchains can emit the same freestanding WebAssembly module if they produce the required exports and memory layout.

The **Plugins** view shows the folder Bitstream watches. For a build launched from the checkout, the example output under `plugins/` is normally discovered automatically. For other builds, copy the `.wasm` file to the displayed folder. Bitstream can discover files while it is running. Replacing a file updates the available definition for future activations. Remove and reactivate an existing chain entry to test the replacement.

## Module and exports

Emit a WebAssembly core module with zero imports and no start function. The host supplies no WASI services. Keep the binary at or below 512 KiB and linear memory at or below 4 MiB. Every active instance has its own memory, globals, meter state, and settings.

| Export | Signature | Contract |
|---|---|---|
| `memory` | Linear memory | Reserve 65,536 bytes for PCM, starting at the address returned by `buffer_ptr`. |
| `abi_version` | `() -> i32` | Return `1`. |
| `plugin_kind` | `() -> i32` | Return `0` for an Analyzer or `1` for a DSP plugin. |
| `buffer_ptr` | `() -> i32` | Return a byte offset aligned to four bytes. The buffer must fit in memory when the host instantiates the module. |
| `scope_ptr` | `() -> i32` | Required when the UI declares `"scope": true`. Return the four-byte-aligned byte offset of a separate 4,096-byte trace buffer. |
| `process` | `(ptr, frames, channels, rate, depth, kind) -> i32` | Accept six `i32` arguments. Return `0` on success. A DSP plugin writes output in place. |
| `reset` | `() -> ()` | Optional. Clear stream history when playback starts or reopens, including seeks. Preserve parameter values. |
| `meter` | `(index: i32) -> f32` | Required when the UI declares meters. Return the value in the declared display unit. |
| `set_param` | `(index: i32, value: f32) -> ()` | Required when the UI declares controls. Apply a value to this instance. |

The host sets declared control defaults when it instantiates a plugin and calls `meter` after successful processing. A trap, nonzero `process` result, or exhausted fuel bypasses the instance and playback continues. Keep hot loops bounded by the current block size and keep meter reads inexpensive. The host's current fuel budgets are defined beside the ABI calls in [plugin.rs](../src-tauri/src/plugin.rs).

## Process PCM safely

- Each call contains up to 512 frames and 32 channels. The host writes `frames * channels` little-endian 32-bit words. Expect shorter blocks and use the provided channel count. The byte address for frame `f`, channel `c` is `ptr + 4 * (f * channels + c)`.
- For `kind = 0`, read signed, left-aligned integer PCM. Recover an original sample with an arithmetic right shift by `32 - depth`. A 24-bit sample of −1 arrives as `0xffffff00`. DSP output uses the same left-aligned representation, and arithmetic should handle full-scale values without wrapping.
- For `kind = 1`, reinterpret each word as IEEE 754 `f32`. The host passes `depth = 32`. Preserve finite floating-point headroom across DSP stages. Bitstream replaces nonfinite DSP output with zero and clamps processed float samples at the end of the chain.
- `rate` is in Hz. Use it to compute any rate-dependent filter or meter timing. Preserve the frame count, channel layout, rate, and representation across a DSP stage. Analyzer writes are discarded by the host.
- The first stage sees the decoded PCM. Each later stage sees the result of earlier DSP stages. Keep per-channel history inside the instance and carry it across calls when measuring peaks or applying filters.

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

Arrays may be omitted and can contain up to eight entries each. `unit` is optional. Use finite increasing bounds, positive control steps, and a default `value` inside the control's range. Meter and control indices are zero-based and follow their respective arrays. Bitstream renders the meters and sliders in its own resizable window for each active instance.

### Expose a vectorscope trace

Set `"scope": true` in `bitstream.ui` to add the goniometer display. Plugins that omit this field keep the standard meter and control interface.

- Export `scope_ptr` and reserve room for 512 consecutive pairs of little-endian `f32` coordinates. The trace buffer must fit in initial memory and be disjoint from the entire PCM buffer.
- For each successful `process` call, write one `(x, y)` pair for every input frame, in order, starting at `scope_ptr`. Use Side for X and Mid for Y, with positive values upward on the vertical axis. The example uses `x = (right - left) / 2` and `y = (left + right) / 2`.
- The host keeps up to 8,192 recent coordinate pairs per instance and sends new pairs only to that instance's live window. Line mode connects consecutive frames and breaks across missing frames or playback resets. Dot mode shows individual positions. Nonfinite coordinates are displayed as zero. Trace style, scale, glow time, and freeze belong to the window.
- Use regular `meter` exports for correlation and balance. Return a nonfinite value for an undefined measurement. The example measures the first two channels, mirrors mono to both inputs, and smooths channel powers and cross-power with an approximately 300 ms time constant. Correlation is the normalized cross-power. Balance is the signed RMS difference divided by the RMS sum, from −1 (fully left) to +1 (fully right).

## Verify the plugin in Bitstream

1. Confirm the compiled module appears under **Available plugins**. Check any loader error shown in that view before adding it to the chain.
2. Activate it and double-click its active entry. Play a local audio file and check that meters update and changes to controls affect that instance.
3. If the plugin supports both PCM kinds, test an integer lossless track and a lossy track that decodes to float. Exercise the rates, channel counts, and short blocks your algorithm supports.
4. For a DSP plugin, place copies of the sample-peak analyzer before and after it and compare their readings. For an analyzer, confirm that activating it alone preserves the direct route and the sample values. Add two copies of an adjustable plugin to verify that their settings are independent.
5. For the vectorscope, check a centered in-phase tone for a vertical line and +1 correlation, an opposite-polarity pair for a horizontal line and −1 correlation, and a left-only tone for the left diagonal and −1 balance. Resize the live window while a trace is held to verify that the grid and trace scale together.

Run the host's [Rust tests](../AGENTS.md#build-and-verification) when changing the ABI or chain processing. The tests in [plugin.rs](../src-tauri/src/plugin.rs) exercise the example modules, ordered processing, independent instances, and fuel exhaustion.
