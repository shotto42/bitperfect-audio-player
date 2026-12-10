# Bitstream architecture and development

Bitstream is a GPLv3-licensed desktop audio player for Windows 11 and Linux. It uses Tauri 2, a plain HTML/CSS/JavaScript frontend, and a Rust playback worker. Read [README.md](README.md) for user workflows and platform prerequisites. Use [docs/PLUGIN.md](docs/PLUGIN.md) to build a WebAssembly plugin or change the host ABI.

## Code map

| Area | Source | Responsibility |
|---|---|---|
| Main webview | [frontend/index.html](frontend/index.html), [frontend/app.js](frontend/app.js), [frontend/style.css](frontend/style.css) | Playlist state, import, native file drop, playback controls, route labels, and plugin-chain editing |
| Plugin windows | [frontend/plugin-window.html](frontend/plugin-window.html), [frontend/plugin-window.js](frontend/plugin-window.js), [frontend/plugin-interface.js](frontend/plugin-interface.js) | Live UI for one active instance and the same controls in the read-only library preview |
| Plugin charts | [frontend/plugin-scope.js](frontend/plugin-scope.js), [frontend/plugin-spectrum.js](frontend/plugin-spectrum.js), [frontend/plugin-true-peak.js](frontend/plugin-true-peak.js), [frontend/plugin-transfer-curve.js](frontend/plugin-transfer-curve.js) | Vectorscope trace, FFT bins, true-peak meters and histogram, and tube transfer curve with live driven range |
| Desktop boundary | [src-tauri/src/desktop.rs](src-tauri/src/desktop.rs), [src-tauri/tauri.conf.json](src-tauri/tauri.conf.json), [src-tauri/capabilities/](src-tauri/capabilities/) | Tauri setup, commands, dialog, folder expansion, window lifecycle, and packaging |
| Media | [src-tauri/src/media.rs](src-tauri/src/media.rs) | Symphonia demuxing, PCM decoding and seeking, track metadata, DSD ID3 tags and artwork, and a Lofty fallback for WAV and AIFF tags |
| DSD | [src-tauri/src/dsd.rs](src-tauri/src/dsd.rs), [src-tauri/src/dsd/pcm.rs](src-tauri/src/dsd/pcm.rs) | DSD reading, decoding and seeking, DoP and native packing, and filtered 24-bit PCM conversion with Rubato resampling |
| Playback | [src-tauri/src/player.rs](src-tauri/src/player.rs), [src-tauri/src/player/read_ahead.rs](src-tauri/src/player/read_ahead.rs) | Worker mailbox, playback controls, output changes, bounded read-ahead for DSD-to-PCM conversion, ordered DSP, sink writes, and read-only snapshots |
| Device output | [src-tauri/src/output/](src-tauri/src/output/) | Common `Sink` and device packing, WASAPI on Windows, ASIO on 64-bit Windows, and ALSA on Linux |
| Plugin catalog and runtime | [src-tauri/src/plugin_catalog.rs](src-tauri/src/plugin_catalog.rs), [src-tauri/src/plugin.rs](src-tauri/src/plugin.rs) | Folder discovery, module validation, Wasmi instances, PCM chain, and meter/control values |
| Analyzer data | [src-tauri/src/plugin_scope.rs](src-tauri/src/plugin_scope.rs), [src-tauri/src/plugin_spectrum.rs](src-tauri/src/plugin_spectrum.rs) | Bounded vectorscope history, incremental trace packets, and background FFT processing and snapshots |

## Playback flow

```text
PCM file → Symphonia → PCM words → WASM chain → original PCM format → device packing → sink
DSD file → Read and decode DSD as needed
  ├─ PCM conversion → PCM words → WASM chain → device packing → sink
  ├─ DoP carrier → device packing → WASAPI exclusive or raw ALSA
  └─ Packed native DSD → ASIO
```

- The main webview owns the session playlist and sends `play_track` and `playback_control` commands. It advances the queue after an `ended` snapshot for the current request ID. Keep that ID in playback changes so stale controls and snapshots cannot affect a newly selected track.
- `inspect_files` expands dropped folders, filters their contents by supported extension, and sorts each import batch by filename. File inspection, artwork lookup, and device enumeration run through `spawn_blocking`. The plugin catalog scans on a separate thread and sends changes to the playback worker.
- The Rust worker owns the playback session, sink, and active plugins. It accepts playback and plugin actions over a message channel. Converted DSD uses a separate producer thread after the initial seek and decode. Its bounded queue lets the output worker keep handling controls and sink writes while the next block is converted. Reopening or stopping playback drops the old queue. Audio samples stay in Rust. The main view polls `playback_state`. A plugin window polls `plugin_window_state` for one instance and sends settings through `set_plugin_window_param`.
- The frontend stores the selected direct endpoint, OS mixer endpoint, ASIO driver, PCM backend, DSD mode, and conversion rate. Preserve migration of older saved settings and keep `outputSettings` scoped to the current request ID. When a setting affects a playing stream, reopen it at the audible position. Paused playback uses the new settings on resume.
- `media::Block` stores interleaved PCM in 32-bit words. Integer samples are signed and left-aligned at their original depth. Float samples retain their `f32` bit patterns. When a DSP stage is active, the chain runs in FP32 and requantizes to the original integer depth after the last stage. Analyzer-only chains keep the original PCM words. Only the output layer packs words into the negotiated device representation.
- The worker splits PCM into blocks of up to 512 frames for plugins. It reuses buffers and keeps partial sink writes pending. Playback position uses submitted frames minus sink padding and any DoP lead-in, divided by the stream rate. Queue advancement waits for the sink to drain after decode reaches EOF.

## Direct output and format invariants

- WASAPI exclusive and raw ALSA are attempted for 16- and 24-bit integer PCM at the source rate. Wider device containers can carry the original sample bits with padding. WASAPI uses shared mode with conversion on the selected endpoint when exclusive output is unavailable. Raw ALSA `hw:` checks the applied rate, format, channels, and significant bits for mono or stereo. Its system fallback tries PipeWire, PulseAudio, then ALSA default.
- Selecting **OS audio mixer** opens WASAPI shared, PipeWire, PulseAudio, or the ALSA mixer directly and routes DSD through PCM conversion. Keep explicit mixer selection distinct from a fallback after a direct route fails.
- ASIO uses the selected registered Windows driver for PCM and native DSD. It verifies the applied rate and inspects the driver's channel formats. The playback worker feeds an audio ring buffer that the driver callback copies into per-channel buffers. For PCM, set `Route.direct` according to whether the negotiated encoding preserves source values and report any required conversion. An ASIO open failure surfaces as an output error.
- DSD-to-PCM conversion filters and decimates in the source rate family, resamples between rate families when needed, and quantizes to 24-bit PCM before plugins. The output rates are 44.1, 48, 88.2, 96, 176.4, and 192 kHz, with 96 kHz as the default. Preserve frame alignment and duration across seeks and converter drain.
- DoP uses a 24-bit carrier at one-sixteenth of the DSD rate. Preserve marker phase across blocks and send a valid lead-in on reopen. A rejected carrier falls back to converted PCM with the reason attached to the route. Native ASIO uses the source DSD rate and the negotiated packed-bit order. Native open failures surface as errors. Both successful direct DSD routes bypass the plugin chain.
- Report the route that actually opened, including any fallback reason. For PCM sources the UI shows **Bit-perfect** on a direct route with no active or buffered DSP. Keep analyzer-only playback sample-exact. Track queued DSP frames until they drain before returning to the Bit-perfect label. DSD routes use the **DoP**, **Native DSD**, and **DSD → PCM** labels.
- Standard builds include FLAC, ALAC in M4A, AAC-LC in M4A, MP4, and ADTS, WAV, AIFF, MP3, Ogg Vorbis, and DSD. The supported import extensions live in `media::EXTENSIONS`. FFmpeg generates verification fixtures. See the [format and dependency notes](README.md#formats-and-dependencies) for details.

## Plugin integration

- Put compiled modules in the folder shown under **Available plugins**. Discovery uses a `plugins` directory beside the AppImage or executable if present, then the checkout's `plugins/` directory for local builds, then the app data plugin folder. Catalog changes update the available definitions. Existing active instances retain their settings and processing state if their source file is replaced or removed.
- The worker processes up to eight active instances from top to bottom. Analyzers pass their input through unchanged. DSP output becomes the next stage's input. Multiple instances of the same definition have separate Wasmi stores, settings, and measurements. Chain edits apply on subsequent blocks.
- Each spectrum instance analyzes a bounded copy of PCM from its position in the chain on its own worker. If the buffer pool runs out, playback continues and the analyzer resets its history at the next captured sequence gap. Keep generation checks when publishing spectra so resets and stream format changes cannot reuse stale frames.
- Identify active stages by instance ID, even when two entries share a name or have been reordered. The main window manages the chain. Double-clicking an active entry opens or focuses its resizable `plugin-controls-<id>` window. The desktop commands scope that window's settings and meters to its instance. Removing the instance closes its window on the next poll. Closing the player closes the remaining plugin windows. Keep window construction asynchronous for Windows WebView2.
- Vectorscope windows poll with a generation and end cursor. Preserve trace discontinuities across missing points and playback resets. FFT frames carry the sample rate, bit depth, and bin count, with channel spectra optional. Derive the frequency axis, bin positions, and Hz-per-bin readout from the displayed frame so both modes and frozen frames retain the correct geometry.
- FFT amplitude scale, frequency scale, channel selection, and Freeze belong to the window. Both axes open in logarithmic mode. **Averaging** and **Peak hold** are per-instance host settings. Keep the bounded averaging history in the analysis worker so windows can skip display updates without dropping spectra from the average. Average linear amplitudes per bin and channel and clear the history at stream or transform boundaries. Peak Hold tracks per-bin maxima before averaging and starts a fresh capture when the sample rate or bin count changes. **FFT resolution** is a per-instance plugin parameter. The example uses a periodic four-term Blackman–Harris window with 8,192 samples at **4096** (the default) and 16,384 samples at **8192**. Both subtract the window-weighted mean and normalize amplitudes by the window sum. Keep fixed-size spectrum modules compatible with the 1,024-bin ABI default.
- True-peak instances accumulate live peaks between window reads and retain each channel's maximum and histogram until the stream reopens. Call `finish` at PCM end of stream so the last partial histogram window and delayed filter samples are included.
- Variable Loudness uses second-order IIR shelves with per-channel state. Recalculate the coefficients for the current PCM rate, with transitions near 120 Hz and 6 kHz capped at one quarter of the sample rate. Apply makeup gain after the shelves. Keep the 20 ms ramp across blocks and leave PCM words untouched once **Bypass** settles or both gain controls settle at 0 dB. Preserve user settings when resetting filter history.
- Tube Stage uses 18 curves for nine tubes in two stage modes. Keep the table order aligned with the ABI index `mode * preset_count + preset` when regenerating the embedded curves. The window polls by that combined index so a stage-only change refreshes the plot. The DSP crossfades between curves. The plot shows the selected stage before output trim, and its driven range measures both oversampling phases after Drive. Clear the live range when playback pauses, the stream resets, or bypass settles. [Embedded tables](plugins/tube-stage.wat) · [Curve generator](scripts/generate-tube-curves.py)
- Gain Control links its gain sliders through host UI metadata. Keep writes ordered so a link toggle is applied before the next slider change. The plugin ramps linear gains and Mid/Side transfer over about 20 ms. It compensates average stereo power before applying the output gains and passes channels beyond the first two through. Stream resets clear the power estimate and retain the settings. [Gain Control](plugins/gain-control.wat)
- The example modules are [true-peak.wat](plugins/true-peak.wat), [loudness.wat](plugins/loudness.wat), [vectorscope.wat](plugins/vectorscope.wat), [fft.wat](plugins/fft.wat), [tube-stage.wat](plugins/tube-stage.wat), and [gain-control.wat](plugins/gain-control.wat). The supported exports, buffer layout, UI metadata, build commands, and plugin smoke test are in [docs/PLUGIN.md](docs/PLUGIN.md).

## Build and verification

Run commands from the repository root. See the [platform prerequisites](README.md#run-from-source) before building the desktop feature.

```sh
npm ci
npm run dev
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-features --all-targets -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml --all-features
node --check frontend/app.js
node --check frontend/plugin-interface.js
node --check frontend/plugin-window.js
node --check frontend/plugin-transfer-curve.js
node --check frontend/plugin-scope.js
node --check frontend/plugin-spectrum.js
node --check frontend/plugin-true-peak.js
```

- `npm run build` creates an NSIS installer on Windows or a Debian package on Linux. Use `npm run build -- --no-bundle` for the release executable. Verify portable builds through `build-windows.cmd` or `sh ./build-linux.sh`. Check the first build and a rebuild, then launch the artifact from the project root. Keep generated binaries and AppImages ignored by Git. [Portable builds](README.md#build-a-portable-copy)
- The portable scripts and Tauri packaging use the same Cargo release profile with level 3 optimization, ThinLTO, one code generation unit per crate, and symbol stripping. Release builds disable debug information and debug assertions and exclude Tauri's WebView inspector. The Windows build script for the Rust crate passes `/DEBUG:NONE` to the MSVC linker for the release executable. [Cargo profile](src-tauri/Cargo.toml) · [Linker configuration](src-tauri/build.rs)
- Build the Linux AppImage on a Linux host or in a Linux checkout inside WSL2. Check that the Linux script compiles the supplied plugins beside the AppImage and reuses them on an unchanged rebuild. Open **Plugins** after launch to verify discovery. If running it under WSLg, `APPIMAGE_EXTRACT_AND_RUN=1` allows a startup check without mounting the AppImage. Verify direct ALSA and DAC playback on Linux hardware. [Linux builds under WSL](README.md#linux-builds-under-wsl)
- Rust tests cover PCM and ASIO packing, DSD conversion and seeking, DoP markers, native DSD bit order, nonblocking conversion read-ahead, plugin ordering, instance independence, Wasmi fuel exhaustion, vectorscope transport, and FFT channel separation, DC removal, mode switching, and stale-frame handling. Run the separate [codec fixture suite](README.md#verification) for decoded PCM, seeking, and tag or artwork changes.
- On hardware, exercise direct PCM and a rejected format on WASAPI or ALSA. For ASIO, exercise sample-preserving PCM, driver-required conversion, and native DSD when the driver supports it. For DoP, verify DAC lock and PCM fallback on an unsupported carrier. Type-checking and hardware playback are separate checks. Use digital loopback capture to compare samples beyond the driver boundary.
- For main-window layout changes, check the default 1180 × 930 window with an empty queue and with a track selected. Confirm that the sidebar fits with the album and output status visible and that both PCM conversion selectors share the **DSD playback** row. Check that Tab follows the visible order of the playback controls, with **Stop** between **Play/Pause** and **Next track**.
- For plugin changes, compare analyzers placed before and after a DSP stage and check independent settings in separate windows. Verify plugin bypass on DoP and native DSD when changing the playback chain.
- For Variable Loudness changes, check both filter modes and makeup gain. Toggle **Bypass** at nonzero settings and verify exact pass-through after the ramp and restored processing when you clear it.
- For Tube Stage changes, check the transfer curve and live range when switching Tube or Stage, changing Drive, and toggling Bypass. Compare the 300B harmonics in both stage modes using the [plugin smoke test](docs/PLUGIN.md#verify-the-plugin-in-bitstream).
- For Gain Control changes, check linked and independent gains, the mute stop, and both Mid/Side transfer endpoints using the [plugin smoke test](docs/PLUGIN.md#verify-the-plugin-in-bitstream).
- For FFT changes, check that the controls fit in one row and **Log frequency** starts enabled at the default 960 × 440 window size. Play a 750 Hz tone at 48 kHz and check for bin 128 at **4096** and bin 256 at **8192**, with Nyquist at 24 kHz in both. Drag the frequency axis through its full range and check that bins follow the grid. Hover over the peak and verify that the readout stays beside the pointer, displays **0.750 kHz**, and adds the held level when **Peak hold** is enabled. Check Left and Right separately, change resolution while frozen, and verify that the display resumes with the new bin count and a fresh average. Check the Log floors of −140 dBFS for 16-bit PCM and −160 dBFS for 24-bit PCM.
- Generated fixtures, compiled plugin examples, and build outputs are ignored by source control. See [Reclaim build space](README.md#reclaim-build-space) before clearing Cargo artifacts if you need to keep a local executable or installer.
