# Bitstream architecture and development

Bitstream is an MIT-licensed desktop audio player for Windows 11 and Linux. It uses Tauri 2, a plain HTML/CSS/JavaScript frontend, and a Rust playback worker. Read [README.md](README.md) for user workflows and platform prerequisites. Use [docs/PLUGIN.md](docs/PLUGIN.md) to build a WebAssembly plugin or change the host ABI.

## Code map

| Area | Source | Responsibility |
|---|---|---|
| Main webview | [frontend/index.html](frontend/index.html), [frontend/app.js](frontend/app.js), [frontend/style.css](frontend/style.css) | Playlist state, import, native file drop, playback controls, route labels, and plugin-chain editing |
| Plugin windows | [frontend/plugin-window.html](frontend/plugin-window.html), [frontend/plugin-window.js](frontend/plugin-window.js), [frontend/plugin-interface.js](frontend/plugin-interface.js) | Live UI for one active instance and the same controls in the read-only library preview |
| Desktop boundary | [src-tauri/src/desktop.rs](src-tauri/src/desktop.rs), [src-tauri/tauri.conf.json](src-tauri/tauri.conf.json), [src-tauri/capabilities/](src-tauri/capabilities/) | Tauri setup, commands, dialog, folder expansion, window lifecycle, and packaging |
| Media | [src-tauri/src/media.rs](src-tauri/src/media.rs) | Symphonia demuxing, PCM decoding and seeking, track metadata, DSD ID3 tags and artwork, and a Lofty fallback for WAV and AIFF tags |
| DSD | [src-tauri/src/dsd.rs](src-tauri/src/dsd.rs), [src-tauri/src/dsd/pcm.rs](src-tauri/src/dsd/pcm.rs) | DSF and DSDIFF parsing, DST decoding, DSD seeking, DoP and native packing, and filtered 24-bit PCM conversion with Rubato resampling |
| Playback | [src-tauri/src/player.rs](src-tauri/src/player.rs), [src-tauri/src/player/read_ahead.rs](src-tauri/src/player/read_ahead.rs) | Worker mailbox, playback controls, output changes, bounded read-ahead for DSD-to-PCM conversion, ordered DSP, sink writes, and read-only snapshots |
| Device output | [src-tauri/src/output/](src-tauri/src/output/) | Common `Sink` and device packing, WASAPI on Windows, ASIO on 64-bit Windows, and ALSA on Linux |
| Plugin catalog and runtime | [src-tauri/src/plugin_catalog.rs](src-tauri/src/plugin_catalog.rs), [src-tauri/src/plugin.rs](src-tauri/src/plugin.rs) | Folder discovery, module validation, Wasmi instances, PCM chain, and meter/control values |

## Playback flow

```text
PCM file → Symphonia → PCM words → WASM chain → device packing → sink
DSD file → DSF/DFF read and DST decode as needed
  ├─ PCM conversion → PCM words → WASM chain → device packing → sink
  ├─ DoP carrier → device packing → WASAPI exclusive or raw ALSA
  └─ Packed native DSD → ASIO
```

- The main webview owns the session playlist and sends `play_track` and `playback_control` commands. It advances the queue after an `ended` snapshot for the current request ID. Keep that ID in playback changes so stale controls and snapshots cannot affect a newly selected track.
- `inspect_files` expands dropped folders, filters their contents by supported extension, and sorts each import batch by filename. File inspection, artwork lookup, and device enumeration run through `spawn_blocking`. The plugin catalog scans on a separate thread and sends changes to the playback worker.
- The Rust worker owns the playback session, sink, and active plugins. It accepts playback and plugin actions over a message channel. Converted DSD uses a separate producer thread after the initial seek and decode. Its bounded queue lets the output worker keep handling controls and sink writes while the next block is converted. Reopening or stopping playback drops the old queue. Audio samples stay in Rust. The main view polls `playback_state`. A plugin window polls `plugin_window_state` for one instance and sends settings through `set_plugin_window_param`.
- The frontend stores the selected system endpoint, ASIO driver, PCM backend, DSD mode, and conversion rate. Preserve migration of older saved settings and keep `outputSettings` scoped to the current request ID. When a setting affects a playing stream, reopen it at the audible position. Paused playback uses the new settings on resume.
- `media::Block` stores interleaved PCM in 32-bit words. Integer samples are signed and left-aligned at their original depth. Float samples retain their `f32` bit patterns. Only the output layer packs words into the negotiated device representation.
- The worker splits PCM into blocks of up to 512 frames for plugins. It reuses buffers and keeps partial sink writes pending. Playback position uses submitted frames minus sink padding and any DoP lead-in, divided by the stream rate. Queue advancement waits for the sink to drain after decode reaches EOF.

## Direct output and format invariants

- WASAPI exclusive and raw ALSA are attempted for 16- and 24-bit integer PCM at the source rate. Wider device containers can carry the original sample bits with padding. WASAPI uses shared mode with conversion on the selected endpoint when exclusive output is unavailable. Raw ALSA `hw:` checks the applied rate, format, channels, and significant bits for mono or stereo. Its system fallback tries PipeWire, PulseAudio, then ALSA default.
- ASIO uses the selected registered Windows driver for PCM and native DSD. It verifies the applied rate and inspects the driver's channel formats. The playback worker feeds an audio ring buffer that the driver callback copies into per-channel buffers. For PCM, set `Route.direct` according to whether the negotiated encoding preserves source values and report any required conversion. An ASIO open failure surfaces as an output error.
- DSD-to-PCM conversion filters and decimates in the source rate family, resamples between rate families when needed, and quantizes to 24-bit PCM before plugins. The output rates are 44.1, 48, 88.2, 96, 176.4, and 192 kHz, with 96 kHz as the default. Preserve frame alignment and duration across seeks and converter drain.
- DoP uses a 24-bit carrier at one-sixteenth of the DSD rate. Preserve marker phase across blocks and send a valid lead-in on reopen. A rejected carrier falls back to converted PCM with the reason attached to the route. Native ASIO uses the source DSD rate and the negotiated packed-bit order. Native open failures surface as errors. Both successful direct DSD routes bypass the plugin chain.
- Report the route that actually opened, including any fallback reason. For PCM sources the UI shows **Bit-perfect** on a direct route with no active or buffered DSP. Keep analyzer-only playback sample-exact. Track queued DSP frames until they drain before returning to the Bit-perfect label. DSD routes use the **DoP**, **Native DSD**, and **DSD → PCM** labels.
- The default build supports FLAC, ALAC in M4A, WAV, AIFF, MP3, Ogg Vorbis, DSF, and DSDIFF, including DST-compressed DFF. Keep AAC-LC decoding behind the `aac` feature. FFmpeg is used to generate verification fixtures. See the [format and dependency notes](README.md#formats-and-dependencies) for release details.

## Plugin integration

- Put compiled modules in the folder shown under **Available plugins**. Discovery uses a `plugins` directory beside the executable if present, then the checkout's `plugins/` directory for local builds, then the app data plugin folder. Catalog changes update the available definitions. Existing active instances retain their settings and processing state if their source file is replaced or removed.
- The worker processes up to eight active instances from top to bottom. Analyzers pass their input through unchanged. DSP output becomes the next stage's input. Multiple instances of the same definition have separate Wasmi stores, settings, and measurements. Chain edits apply on subsequent blocks.
- Identify active stages by instance ID, even when two entries share a name or have been reordered. The main window manages the chain. Double-clicking an active entry opens or focuses its resizable `plugin-controls-<id>` window. The desktop commands scope that window's settings and meters to its instance. Removing the instance closes its window on the next poll. Closing the player closes the remaining plugin windows. Keep window construction asynchronous for Windows WebView2.
- The example modules are [plugins/sample-peak.wat](plugins/sample-peak.wat) and [plugins/gain.wat](plugins/gain.wat). The supported exports, buffer layout, UI metadata, build commands, and plugin smoke test are in [docs/PLUGIN.md](docs/PLUGIN.md).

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
node --check frontend/plugin-window.js
```

- `npm run build` creates an NSIS installer on Windows or a Debian package on Linux. Use `npm run build -- --no-bundle` for the release executable or [start-windows-aac.cmd](start-windows-aac.cmd) for a local AAC-enabled Windows build. Build an AAC-enabled dev session with `npm run dev -- --features aac`.
- Rust tests cover PCM and ASIO packing, DSD conversion and seeking, DoP markers, native DSD bit order, DST frame seeking, nonblocking conversion read-ahead, plugin ordering, instance independence, and Wasmi fuel exhaustion. Run the separate [codec fixture suite](README.md#verification) for decoded PCM, seeking, and tag or artwork changes.
- On hardware, exercise direct PCM and a rejected format on WASAPI or ALSA. For ASIO, exercise sample-preserving PCM, driver-required conversion, and native DSD when the driver supports it. For DoP, verify DAC lock and PCM fallback on an unsupported carrier. Type-checking and hardware playback are separate checks. Use digital loopback capture to compare samples beyond the driver boundary.
- For plugin changes, compare analyzers placed before and after a DSP stage and check independent settings in separate windows. Verify plugin bypass on DoP and native DSD when changing the playback chain.
- Generated fixtures, compiled plugin examples, and build outputs are ignored by source control. See [Reclaim build space](README.md#reclaim-build-space) before clearing Cargo artifacts if you need to keep a local executable or installer.
