# Bitstream

Bitstream is a GPLv3-licensed desktop audio player for Windows 11, Linux, and macOS. All three platforms support local PCM and DSD playback, direct PCM to compatible hardware, system mixer output, and WebAssembly plugins.

## Build a portable copy

After cloning the repository, run the script for your platform. The scripts reuse `src-tauri/target` and place the finished app in the repository root.

| Platform | Portable build script | App | Direct audio backend |
|---|---|---|---|
| [Windows 11](#windows-11) | `build-windows.cmd` | `Bitstream.exe` | WASAPI and ASIO (64-bit) |
| [Linux](#linux) | `sh ./build-linux.sh` | `Bitstream.AppImage` | ALSA |
| [macOS](#macos) | `sh ./build-macos.sh` | `Bitstream.app` | Core Audio |

The portable scripts and `npm run build` use the Cargo release profile with level 3 optimization, thin link-time optimization, and one code generation unit per crate. Release builds strip symbols and disable debug information, debug assertions, and Tauri's WebView inspector. The Windows linker also skips PDB generation. The extra optimization can make the first release build take longer.

### Windows 11

Double-click `build-windows.cmd` or run `.\build-windows.cmd` from the repository root. The script uses the Rust toolchain in `.tooling/` if present and checks for Rust, Visual Studio C++ Build Tools, the Windows SDK, and WebView2. It uses WinGet to install missing prerequisites. If WinGet is unavailable, install or update **App Installer** from the Microsoft Store. [Windows build script](build-windows.cmd) · [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/#windows)

Open `Bitstream.exe` in the repository root. It uses the system WebView2 runtime. To use the supplied plugins, compile the examples and keep `plugins/` beside the executable. [Compile the plugin examples](docs/PLUGIN.md#start-with-an-example)

### Linux

Run the build and launch the AppImage from the repository root.

```sh
sh ./build-linux.sh
./Bitstream.AppImage
```

On Debian and Ubuntu, the script checks for the system packages and uses `apt` to install any that are missing, including the FUSE library used by AppImage. On other distributions, install the equivalent Tauri and ALSA development packages, Node.js, and npm first. A first build may need network access for missing tools and dependencies. Rebuilds reuse a compatible Rust toolchain, the installed Tauri CLI when its version matches the npm lockfile, and cached Cargo dependencies. [Linux build script](build-linux.sh) · [Tauri AppImage guide](https://v2.tauri.app/distribute/appimage/)

If the script cannot run `apt-get`, open a terminal with administrator access and install the [Linux development packages](#linux-from-source), plus `curl`, `file`, `nodejs`, `npm`, and the FUSE 2 package (`libfuse2t64` or `libfuse2`, depending on your release). Then rerun the build script.

The script compiles missing or outdated `.wasm` modules into `plugins/` beside `Bitstream.AppImage`. After launching Bitstream, open **Plugins** to see the six supplied plugins under **Available plugins**. Keep the `plugins/` folder beside the AppImage when moving or sharing the portable build.

When sharing an AppImage, build on the oldest Linux distribution you intend to support. The build host's system libraries affect compatibility with older systems. [AppImage compatibility](https://v2.tauri.app/distribute/appimage/#limitations)

### Linux builds under WSL

Keep the checkout inside the WSL2 distribution's Linux filesystem so npm and Cargo have their own Linux build directories. Run the Linux build script there. With WSLg, run `APPIMAGE_EXTRACT_AND_RUN=1 ./Bitstream.AppImage` to launch without a FUSE mount. Use a native Linux system for physical DAC and direct ALSA playback tests. [WSL file storage](https://learn.microsoft.com/en-us/windows/wsl/filesystems)

### macOS

On an Apple silicon Mac, install the Apple Command Line Tools and wait for the installation dialog to finish. [Apple Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools/)

```sh
xcode-select --install
```

If Homebrew is missing, install it with the official installer. [Homebrew installation](https://brew.sh/)

```sh
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

Load Homebrew in the current terminal and install Node.js with npm and Rust with Cargo. [Node.js formula](https://formulae.brew.sh/formula/node) · [Rust formula](https://formulae.brew.sh/formula/rust)

```sh
eval "$(/opt/homebrew/bin/brew shellenv)"
brew install node rust
node --version
npm --version
rustc --version
cargo --version
```

Bitstream requires Rust 1.94 or newer. If you already manage Rust with Rustup, use `rustup update stable` to update that toolchain.

Build and open the app from the repository root.

```sh
sh ./build-macos.sh
open ./Bitstream.app
```

The script checks those prerequisites, installs the locked npm dependencies when needed, fetches Cargo dependencies, compiles the supplied plugins, and builds `Bitstream.app` for Apple silicon. Keep `plugins/` beside the bundle if you move it. Open **Plugins** to check discovery. The bundle is ad hoc signed for local use by default. Developer ID signing and notarization are separate distribution steps. [macOS build script](build-macos.sh) · [Tauri macOS signing](https://v2.tauri.app/distribute/sign/macos/)

## Run from source

Install Node.js with npm and Rust 1.94 or newer on your platform. Run the development and build commands from the repository root. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

On any platform, `npm run build -- --no-bundle` builds just the executable under `src-tauri/target/release/`. To use the example plugins, compile them and put the modules in the folder shown under **Available plugins**. [Compile the plugin examples](docs/PLUGIN.md#start-with-an-example)

### Windows from source

Install the Visual Studio C++ Build Tools with the Windows SDK, and Microsoft Edge WebView2. Start the development app from PowerShell.

```powershell
npm ci
npm run dev
```

Run `npm run build` to create an NSIS installer.

### Linux from source

Install the Tauri and ALSA development packages. On Debian or Ubuntu, run the command below. On other distributions, install the equivalent packages.

```sh
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev
```

Start the development app.

```sh
npm ci
npm run dev
```

Run `npm run build` to create a Debian package.

### macOS from source

Install the Apple Command Line Tools, Node.js with npm, and Rust with Cargo using the setup commands above. [Apple silicon prerequisites](#macos)

```sh
npm ci
npm run dev
```

Run `npm run build` to create a macOS app bundle.

### Reclaim build space

Reuse `src-tauri/target` for builds and tests in each checkout. Creating separate target directories duplicates compiled dependencies. With builds stopped, use `cargo clean --manifest-path src-tauri/Cargo.toml --profile dev` to reclaim debug build and test output. Run it without `--profile dev` to clear the whole Cargo target directory, including any bundled installers, AppImages, and macOS app bundles there.

The portable copies in the repository root are separate from the Cargo target directory. Remove those copies directly to reclaim their space. Keep `.tooling/` if you use its local Rust toolchain or test fixtures. Old target directories created with `--target-dir` can be cleaned separately by passing their path to `cargo clean --target-dir`.

## Play music

The main window starts at 1180 × 930 logical pixels. The **Now playing** panel shows the selected track's cover and metadata above the audio output controls, with the track title in bold. At the default width, the **DSD playback** label, mode selector, and PCM rate selector fit on one row when **Convert to PCM** is selected.

- Add files or drop files and folders. Bitstream scans folders and their subfolders for supported audio files, adds each batch alphabetically by filename, and plays the queue in its displayed order.
- Drag a row by its handle to reorder it. With the handle focused, Up and Down also move the row. Click a title to play it. Space toggles playback. Open the file picker with Ctrl+O on Windows and Linux or Command+O on macOS. **Stop** returns playback to the start.
- Choose a DAC or sound card under **Audio output → Output device**. Windows lists WASAPI endpoints and installed ASIO drivers (64-bit). Linux lists ALSA hardware outputs. macOS lists Core Audio outputs. On all platforms, choose **System default · OS mixer** or a specific **OS audio mixer** output to use system mixing. Use **Refresh audio devices** after connecting a device. Changing the output during playback reopens the track at its current position.
- The signal indicator shows the active route and backend, including **Bit-perfect**, **DSP active**, **OS audio mixer**, **OS audio fallback**, or **ASIO PCM conversion** for PCM. The output panel gives the reason when an automatic fallback occurs or an output fails.
- If an ASIO driver offers only 16-bit PCM, Bitstream plays converted DSD at 16 bits and reports the output depth. To retain all 24 bits of the conversion, choose a format with at least 24 bits in **ASIO settings**. On the Pioneer U‑05, the **32/32 Bits** setting is a compatible choice. [Pioneer ASIO setup](https://www.hysolid.com/howto.html)
- The empty **Play queue** lists DSD, FLAC, ALAC, WAV, AIFF, MP3, AAC-LC, and Ogg Vorbis below **Browse files**. When you add tracks, the queue shows each track's codec, sample rate, and source bit depth where available.

### DSD playback

Use **Audio output → DSD playback** to switch modes. Bitstream remembers the selected output and PCM conversion rate. Changing the mode or conversion rate during DSD playback reopens the track at its current position.

- **Convert to PCM** (default) works with all outputs and is the DSD route on macOS and with the OS mixer. It filters ultrasonic noise and converts DSD to 24-bit PCM before the plugin chain. The rate selector defaults to 96 kHz and offers 44.1, 48, 88.2, 96, 176.4, and 192 kHz.
- **DoP (DSD over PCM)** is available after you select a named WASAPI or ALSA hardware output. Choose a DAC that supports DoP, then enable it for that device. Bitstream stores the choice per device and uses **Convert to PCM** by default. DoP packs the original DSD bits into a 24-bit carrier at one-sixteenth of the source DSD rate and bypasses the plugin chain. [DoP open standard](https://dsd-guide.com/sites/default/files/white-papers/DoP_openStandard_1v1.pdf)
- **Native DSD (ASIO)** is available when you select an installed ASIO driver in **Output device** on 64-bit Windows. It sends packed DSD directly to the driver and bypasses the plugin chain. For a Pioneer U‑05 on USB, select **Pioneer USB D/A Converter ASIO**. If the driver rejects native DSD or the source rate, Bitstream reports an output error. [Pioneer U-05 drivers](https://www.pioneer-audiovisual.de/eu/firmware_update/206/)

DoP uses WASAPI exclusive on Windows or raw ALSA on Linux. If Bitstream cannot open the carrier, it attempts playback at the selected PCM conversion rate and shows the reason under **Audio output**. When the carrier opens, **Audio output** shows **DoP**, the carrier rate, and a prompt to confirm DSD lock on the DAC.

### Playback paths

| Output | Direct PCM | Conversion or fallback |
|---|---|---|
| Windows WASAPI | Exclusive mode at the source rate | Shared mode with conversion on the selected endpoint |
| Windows ASIO (64-bit) | The installed driver accepts the source rate and preserves sample values | Bitstream packs PCM into the driver's sample format and reports when the format cannot preserve the source precision. A rejected rate or unavailable driver produces an output error. |
| Linux ALSA | Raw `hw:` for mono or stereo, with hardware rate, format, channels, and significant bits checked | System default via PipeWire, PulseAudio, or the configured ALSA default, tried in that order |
| macOS Core Audio | Exclusive access on compatible hardware with one interleaved mono or stereo output stream. Both the hardware and non-mixing client PCM formats must match the source sample rate and bit depth. | Direct hardware reports an output error if the exact format is unavailable. Devices such as built-in speakers use shared playback. |
| OS audio mixer | | WASAPI shared mode on Windows. PipeWire, PulseAudio, or ALSA software mixing on Linux. Core Audio shared playback on macOS. |

WASAPI shared mode goes through the Windows audio engine. PulseAudio and PipeWire can mix and resample. On Linux, listing individual mixer outputs uses `pw-dump` with the PipeWire ALSA plugin, or `pactl` with the PulseAudio ALSA plugin. The mixer default can also use ALSA's `dmix` on systems without a sound server. On Linux, select an explicit hardware output when the system default cannot be matched to a hardware PCM. Another application or desktop sound server can keep a device busy. [WASAPI exclusive mode](https://learn.microsoft.com/windows/desktop/coreaudio/exclusive-mode-streams) · [ALSA PCM plugins](https://www.alsa-project.org/alsa-doc/alsa-lib/pcm_plugins.html) · [PipeWire stream rates](https://docs.pipewire.org/page_man_pipewire_1.html)

WASAPI exclusive and raw ALSA are attempted for 16- and 24-bit integer PCM at the track's rate. A wider device container can preserve the original sample bits through padding on those routes. On macOS, select a compatible DAC under **Core Audio** for exclusive 16-, 24-, or 32-bit integer PCM at the original rate and depth. Select the corresponding **OS audio mixer** entry to allow system mixing and conversion. Bitstream restores the device's previous format when it releases exclusive access. **Bit-perfect** indicates a direct PCM route with no DSP active or still buffered. Analyzers pass the samples through unchanged. Verification beyond the driver boundary requires digital loopback capture.

Exclusive Core Audio stays open across track changes and seeks when the output device, sample rate, bit depth, and channel layout match. If you skip or seek, Bitstream discards queued samples before starting at the new position. Pause, Stop, Quit, and the end of the queue release the device.

### Formats and dependencies

Tauri 2 provides the desktop application framework and native file dialogs. Its build crate and npm CLI support local builds and packaging. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

Standard builds use Symphonia to decode FLAC, Apple Lossless (ALAC) in M4A, AAC-LC in M4A, MP4, and ADTS, WAV, AIFF, MP3, and Ogg Vorbis. Without active DSP, Bitstream keeps integer PCM at its original depth. WASAPI and ALSA use their system routes for floating-point audio. On macOS, select an **OS audio mixer** entry for floating-point files. ASIO can preserve floating-point samples when the driver provides a floating-point format. [Symphonia](https://github.com/pdeljanov/Symphonia) · [AAC decoder source](https://github.com/pdeljanov/Symphonia/tree/v0.5.5/symphonia-codec-aac) · [AAC patent licensing program](https://www.via-la.com/licensing-programs/aac/)

Bitstream plays DSF and DSDIFF (`.dff`), including DST-compressed DSDIFF. It uses `dsd-file` to read DSD, `dsd-dst` to decode DST, `dsd-pcm` for PCM conversion and DoP packing, and Rubato for PCM resampling. [DSD file reader](https://docs.rs/dsd-file) · [DSD converter](https://docs.rs/dsd-pcm)

Bitstream reads embedded tags and artwork from DSD and other audio files. It uses Lofty as a fallback for WAV and AIFF metadata. [Lofty](https://github.com/Serial-ATA/lofty-rs)

On Linux, Bitstream uses `alsa`, `alsa-sys`, and `libc` for ALSA output, with PipeWire and PulseAudio available as fallback routes. On Windows, it uses `wasapi` for WASAPI output. For ASIO, it uses `windows` and `windows-registry` to find and open installed drivers, and `rtrb` to buffer audio for the driver callback. On macOS, a native module built with `cc` uses the Core Audio hardware interface for exclusive output and Audio Queues from Audio Toolbox for shared output. [alsa-rs](https://github.com/diwic/alsa-rs) · [wasapi-rs](https://github.com/HEnquist/wasapi-rs) · [Core Audio backend](src-tauri/src/output/core_audio/)

Wasmi runs WebAssembly plugins, and the `wat` crate compiles the example plugins from WebAssembly text. Python and FFmpeg generate codec verification fixtures. [Wasmi](https://github.com/wasmi-labs/wasmi) · [Verification](#verification)

Bitstream also uses `anyhow` for error handling, `serde` and `serde_json` for serialization, and `base64` to encode binary data. The manifests list direct dependencies, and the lockfiles record resolved versions, including indirect dependencies. [Cargo.toml](src-tauri/Cargo.toml) · [Cargo.lock](src-tauri/Cargo.lock) · [package.json](package.json) · [package-lock.json](package-lock.json)

## Plugins

Select **Plugins** to see available plugins and the path Bitstream watches. Place compatible `.wasm` files in that folder. The list picks up changes while Bitstream is running. Bitstream looks for a `plugins` folder beside the Linux AppImage, macOS app bundle, or executable. It then looks for the checkout's `plugins/` folder and falls back to the `plugins` folder in its per-user app data.

Drag an available plugin to any position in the active chain, or use its **+** button to activate it at the end. Drag active entries to reorder them or use their **×** buttons to remove them. With an active entry focused, Alt+Up and Alt+Down also move it. The plugin lists scroll when they exceed the available height, with the playback controls visible below. Replacing or removing a file refreshes the available list while existing active instances continue processing.

The chain holds up to 15 active instances and processes PCM, including converted DSD, from top to bottom. Analyzers measure the signal at their position and pass it through unchanged. DSP plugins pass their processed output to the next entry. You can add the same plugin multiple times and place separate analyzers before and after a DSP effect. When multiple copies are active, each copy shows its instance number in the chain and in its window and keeps that number when you reorder the chain.

Double-click an available entry to preview its controls. Double-click an active entry to open or focus its resizable window with live meters and settings. Choose **Back to player** to return to the queue while the plugin windows remain open.

With an active DSP stage, every plugin in the chain receives 32-bit floating-point PCM. A peak above 0 dBFS can pass to the next stage, where you can bring it back within range before output. Bitstream requantizes integer sources to their original bit depth after the last stage. Peaks still above full scale then clip at output. Analyzer-only chains keep the original PCM words.

To compile the supplied True Peak Meter, Variable Loudness, Vectorscope, FFT, Tube Stage, and Gain Control modules manually, run the following command. It writes the `.wasm` modules into the checkout's `plugins/` folder. Copy them to the folder shown under **Available plugins** if the app watches a different path.

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml --example compile_plugin -- plugins/true-peak.wat plugins/loudness.wat plugins/vectorscope.wat plugins/fft.wat plugins/tube-stage.wat plugins/gain-control.wat
```

### Gain Control

Open an active **Gain Control** to attenuate the left and right outputs from 0 to −60 dB in 0.5 dB steps. Both gains start at 0 dB. The stop below −60 dB is **Mute**. **Link left & right** starts checked so either slider moves both. Clear it to adjust the channels separately. Checking it again brings both sliders to the quieter setting.

The **Mid / Side transfer** slider starts at **Center**, where it leaves the stereo mix alone. Move it left toward **Side** to blend the shared stereo signal into the difference signal. Move it right toward **Mid** to blend the difference signal into the shared signal. At either end, only the selected component remains once the adjustment settles. Gain Control compensates for changes in average stereo energy before the Left and Right gains. Individual peaks can still change. Gain and transfer changes ramp over about 20 ms of PCM. Transfer uses the first two channels. For mono, use **Left gain**. Additional channels pass through.

### Variable Loudness

Open **Variable Loudness** from the active chain, set your listening volume, then raise **Strength** to give the bass more weight. The slider sets the bass lift relative to the midrange from 0 to 8 dB in 0.5 dB steps. **Bass only** is the default. **Bass + treble** also adds a gentle treble lift equal to one quarter of Strength. At 8 dB, that gives up to 2 dB of treble lift relative to the midrange.

The effect lowers the midrange to make room for the bass lift. Use **Makeup gain** to bring the overall level back up. It adds 0 to 8 dB in 0.5 dB steps after the filters. Leave some headroom on tracks with high peaks to avoid clipping. Both sliders start at 0 dB for neutral processing. The effect applies to PCM, including converted DSD.

Check **Bypass** to compare with the original signal. Clear the checkbox to hear the current filter and makeup gain settings. All control changes ramp over about 20 ms of PCM. Output buffering adds to the time before you hear the change. Bitstream counts the entry as an active DSP stage during pass-through.

### Tube Stage

Open an active **Tube Stage** and choose a **Tube** and **Stage** independently. All nine tubes, including **KT170**, support **Single-ended · Class A** and **Push-pull · Class AB**. The default is **300B** in single-ended Class A. Each combination uses its own bias and load, so you can switch stages on the same tube and hear how its harmonics change. The push-pull model uses a matched pair, which cancels even-order harmonics.

Raise **Drive** (−24 to +12 dB) to push more of the signal into the curved part of the tube response. Tube Stage compensates for Drive in the small-signal region. Use **Output trim** (−12 to +6 dB) to level-match the processed sound or make room for peaks. Both controls start at 0 dB. Check **Bypass** to compare with the signal entering the plugin. Changes ramp over about 20 ms of playback. Bitstream counts the entry as an active DSP stage while it is in the chain.

The **Transfer curve** shows normalized stage output against grid swing for the selected tube and stage. The orange segment highlights the range the audio recently drove across all channels. Raise **Drive** to see it reach the curved regions. The curve shows the tube response before output trim. The highlight clears on pause or once bypass settles.

Tube Stage applies to PCM and DSD converted to PCM. Place **FFT** or **True Peak Meter** after it to inspect the harmonics or output peaks. A 1 kHz sine that drives the single-ended **300B** to ±0.046× its reference swing produces peaks at 2 and 3 kHz about 53 and 92 dB below the 1 kHz tone. See the [tube stage design notes](docs/PLUGIN.md#tube-stage-curves) for the modeled operating points and test settings.

### True Peak Meter

Open an active **True Peak Meter** to see current and maximum levels in dBTP for Left, Right, Mid, and Side. The meter estimates peaks between PCM samples and highlights readings above 0 dBTP. **Peak distribution** counts each channel's highest peak per 25 ms window in 0.25 dB bins. Use the channel selector to inspect one channel or view them together.

The maximum readings and histogram stay visible after playback ends. Starting or reopening a stream, including when seeking, resets the measurements.

### Vectorscope

Open an active **Vectorscope** to view the stereo trace, correlation, and balance. **Linear** shows the standard Mid/Side diamond, and **Log** enlarges quieter signals. Choose **Line** to connect consecutive samples or **Dots** to show each sample on its own. Adjust **Glow time** from 50 ms to 2 s, or move the slider all the way right to **Hold** the trace. Use **Freeze** to pause the display or **Clear** to erase the trace.

### FFT

Open an active **FFT** to view the spectrum from the first nonzero bin through Nyquist, half the current PCM sample rate. The 960 × 440 window opens with all controls in one row, logarithmic amplitude and frequency axes, and **Both** channels selected. New instances start at **4096** resolution with **Averaging** and **Peak hold** off. The chart shows the spacing in Hz per bin for the displayed frame, including while frozen.

The axes appear as soon as the window opens. They use the current PCM format when available and start at 44.1 kHz and 16-bit when there is no PCM stream.

| FFT resolution | Samples per window | Bin spacing at 44.1 kHz | Updates per second |
|---|---:|---:|---:|
| 4096 | 8,192 | 5.38 Hz | Up to 20 |
| 8192 | 16,384 | 2.69 Hz | Up to 20 |

Both resolutions use a periodic four-term Blackman–Harris window to reduce leakage from strong tones. Each update computes a fresh FFT over the latest samples, so successive windows can overlap. The amplitude **Log** setting displays dBFS, with a floor of −140 dBFS for 16-bit and floating-point PCM (including decoded MP3), −160 dBFS for 24-bit PCM, and −100 dBFS for other integer depths. The amplitude **Linear** setting displays a percentage of full scale.

In **Log** amplitude mode, drag the dB labels down to spread out louder levels or up to spread out quieter levels. The other end compresses to keep the full dB range visible. Double-click the dB scale to restore even spacing. You can also focus the scale and use Up and Down to adjust it or Enter to reset it. These adjustments work while the spectrum is frozen.

**Log frequency** starts enabled and gives frequencies below 5 kHz more room while keeping the spacing near 0 Hz nearly linear. Click it to switch to linear spacing. Drag the spectrum left for more linear spacing or right for more logarithmic spacing, including while the spectrum is frozen.

Use the **Averaging** slider to select 0 (**Off**) through 50 spectra. Each update averages each bin's linear amplitude over that many recent spectra. While the average fills, it uses the spectra collected so far. A new stream or FFT resolution starts a fresh average. While the display is frozen, averaging continues and the latest result appears when you resume.

**Both** combines the first two channels by power so that opposite-polarity signals remain visible. Choose **Left** or **Right** to inspect one channel. On mono input, all three choices show the same spectrum. **Freeze** holds the displayed frame while playback continues. You can inspect another channel of that frame or press **Freeze** again to resume updates.

Turn on **Peak hold** to show the highest unaveraged level reached by each bin as a gold-orange trace. The analyzer keeps measuring while the display is frozen. Turn **Peak hold** off and on to start fresh. A change in sample rate or FFT resolution starts a new hold because it changes the bin frequencies.

Move the mouse over the plot to read the frequency to three decimal places in kHz and the level to one decimal place in dBFS beside the pointer. With **Peak hold** enabled, the readout also shows the held level at the same frequency.

See [the plugin development guide](docs/PLUGIN.md) to write a plugin and [AGENTS.md](AGENTS.md) for the application architecture.

## License

Copyright © 2026 Bitstream contributors. Bitstream is licensed under the GNU General Public License, version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE) for the full text.

If you distribute a program that incorporates Bitstream code into a combined work covered by the GPL, you must license the combined work under GPLv3 and make the corresponding source code available to recipients as required by the license. Dependencies retain their own licenses, including Symphonia's MPL-2.0.

## Verification

```sh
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

The codec fixture suite uses Python and FFmpeg to generate test files for decoded samples, seeking, tags, and artwork. Run it from the project root with Python and FFmpeg on your PATH.

Run these commands on Linux or macOS.

```sh
python3 scripts/generate-fixtures.py .tooling/fixtures
BITSTREAM_FIXTURES="$PWD/.tooling/fixtures" cargo test --locked --manifest-path src-tauri/Cargo.toml codec_fixtures -- --ignored
```

On Windows, run these commands in PowerShell.

```powershell
python scripts/generate-fixtures.py .tooling/fixtures
$env:BITSTREAM_FIXTURES = (Resolve-Path .tooling/fixtures).Path
cargo test --locked --manifest-path src-tauri/Cargo.toml codec_fixtures -- --ignored
```

## Verify audio output on hardware

Check the backend shown in Bitstream and the format reported by the DAC while playing supported 16- and 24-bit files. Use digital loopback to compare audio beyond the driver boundary.

| Platform | Playback checks |
|---|---|
| Windows 11 | Check WASAPI exclusive output and shared fallback on a rejected format. With an ASIO driver, check sample-preserving PCM, driver-required conversion, and native DSD if advertised. Confirm DAC lock and PCM fallback for DoP. |
| Linux | Check raw ALSA output and fallback to the system mixer on a rejected format. Confirm DAC lock and PCM fallback for DoP. |
| macOS | Check the exact source rate and bit depth in exclusive Core Audio, including 32-bit integer PCM when supported. Check that the DAC stays open across matching track changes and seeks, and that queue completion, Stop, and Quit restore the previous rate in Audio MIDI Setup. Try an unsupported format to verify the direct output error. |
