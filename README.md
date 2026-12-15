# Bitstream

Bitstream is a GPLv3-licensed desktop audio player for Windows, Linux, and macOS.

[Bitstream project page on WordPress](https://hotto.de/software-hardware/bitstream/)

- **Bit-perfect playback** preserves the original PCM samples when you use a compatible direct output with DSP inactive. All three platforms also support playback through the OS audio mixer.
- **Lossless and lossy playback** covers FLAC, Apple Lossless (ALAC), WAV, AIFF, Direct Stream Digital (DSD), MP3, and Ogg Vorbis. AAC-LC is available as a build option.
- **WebAssembly plugins** include analyzers for peaks, stereo imaging, and frequency content, plus DSP effects for gain, loudness, tube emulation, and room correction.

![Bitstream with six plugin windows open](docs/all_plugins.jpg)

## Play music

![Bitstream main window with the play queue and audio output controls](docs/Bitstream_view.jpg)

The **Now playing** panel shows the selected track's cover and metadata above the audio output controls, with the track title in bold.

- Add files or drop files and folders. Bitstream scans folders and their subfolders for supported audio files, adds each batch alphabetically by filename, and plays the queue in its displayed order.
- Drag a row by its handle to reorder it. Click a title to play it. Space toggles playback. Open the file picker with Ctrl+O on Windows and Linux or Command+O on macOS. **Stop** returns playback to the start.
- Choose a DAC or sound card under **Audio output → Output device**. Windows lists WASAPI endpoints and installed ASIO drivers (64-bit). Linux lists ALSA hardware outputs. macOS lists Core Audio outputs. On all platforms, choose **System default · OS mixer** or a specific **OS audio mixer** output to use system mixing. Use **Refresh audio devices** after connecting a device. Changing the output during playback reopens the track at its current position.
- The signal indicator shows the active route and backend, including **Bit-perfect**, **DSP active**, **OS audio mixer**, **OS audio fallback**, or **ASIO PCM conversion** for PCM. The output panel gives the reason when an automatic fallback occurs or an output fails.
- If an ASIO driver offers only 16-bit PCM, Bitstream plays converted DSD at 16 bits and reports the output depth. To retain all 24 bits of the conversion, choose a format with at least 24 bits in **ASIO settings**.
- The empty **Play queue** lists DSD, FLAC, ALAC, WAV, AIFF, MP3, and Ogg Vorbis below **Browse files**. AAC-enabled builds also list AAC-LC. When you add tracks, the queue shows each track's codec, sample rate, and source bit depth where available.

### DSD playback

Use **Audio output → DSD playback** to switch modes. Bitstream remembers the selected output and PCM conversion rate. Changing the mode or conversion rate during DSD playback reopens the track at its current position.

- **Convert to PCM** (default) works with all outputs, including the OS mixer. It filters ultrasonic noise and converts DSD to 24-bit PCM before the plugin chain. The rate selector defaults to 96 kHz and offers 44.1, 48, 88.2, 96, 176.4, and 192 kHz.
- **DoP (DSD over PCM)** is available after you select a named WASAPI, ALSA, or Core Audio hardware output. Choose a DAC that supports DoP, then enable it for that device. Bitstream stores the choice per device and uses **Convert to PCM** by default. DoP packs the original DSD bits into a 24-bit carrier at one-sixteenth of the source DSD rate and bypasses the plugin chain. [DoP open standard](https://dsd-guide.com/sites/default/files/white-papers/DoP_openStandard_1v1.pdf)
- **Native DSD (ASIO)** is available when you select an installed ASIO driver in **Output device** on 64-bit Windows. It sends packed DSD directly to the driver and bypasses the plugin chain. If the driver rejects native DSD or the source rate, Bitstream reports an output error.

DoP uses WASAPI exclusive on Windows, raw ALSA on Linux, and Core Audio exclusive on macOS. On macOS, the DAC must accept packed 24-bit PCM at the exact carrier rate, such as 176.4 kHz for DSD64 or 352.8 kHz for DSD128. If Bitstream cannot open the carrier, it attempts playback at the selected PCM conversion rate and shows the reason under **Audio output**. When the carrier opens, **Audio output** shows **DoP**, the carrier rate, and a prompt to confirm DSD lock on the DAC.

### Playback paths

| Output | Direct PCM | Conversion or fallback |
|---|---|---|
| Windows WASAPI | Exclusive mode at the source rate | Shared mode with conversion on the selected endpoint |
| Windows ASIO (64-bit) | The installed driver accepts the source rate and preserves sample values | Bitstream packs PCM into the driver's sample format and reports when the format cannot preserve the source precision. A rejected rate or unavailable driver produces an output error. |
| Linux ALSA | Raw `hw:` for mono or stereo, with hardware rate, format, channels, and significant bits checked | System default via PipeWire, PulseAudio, or the configured ALSA default, tried in that order |
| macOS Core Audio | Exclusive access on compatible hardware with one interleaved mono or stereo output stream. Both the hardware and non-mixing client PCM formats must match the source sample rate and bit depth. | Direct hardware reports an output error if the exact format is unavailable. Devices such as built-in speakers use shared playback. |
| OS audio mixer | | WASAPI shared mode on Windows. PipeWire, PulseAudio, or ALSA software mixing on Linux. Core Audio shared playback on macOS. |

For bit-perfect PCM, select a compatible hardware output and look for **Bit-perfect** in the signal indicator. Analyzer plugins leave the samples unchanged. When you turn off all DSP effects, the indicator returns to **Bit-perfect** after the remaining processed audio plays.

On Linux, choose your DAC or sound card from the ALSA hardware list if the system default falls back to the mixer. On macOS, a compatible **Core Audio** output supports exclusive playback of 16-, 24-, and 32-bit integer PCM at the track's original rate and bit depth. Pause or stop playback to release the device for other apps.

Choose **OS audio mixer** to share the device with other apps. If a hardware output is busy or cannot play the track's format, try its mixer entry.

## Plugins

![Bitstream Plugins view](docs/plugin_view.jpg)

Select **Plugins** to see available plugins and the path Bitstream watches. Place compatible `.wasm` files in that folder. The list picks up changes while Bitstream is running. Bitstream looks for a `plugins` folder beside the Linux AppImage, macOS app bundle, or executable. It then looks for the checkout's `plugins/` folder and falls back to the `plugins` folder in its per-user app data.

Drag an available plugin to any position in the active chain, or use its **+** button to activate it at the end. Drag active entries to reorder them or use their **×** buttons to remove them. With an active entry focused, Alt+Up and Alt+Down also move it. The plugin lists scroll when they exceed the available height, with the playback controls visible below. Replacing or removing a file refreshes the available list while existing active instances continue processing.

The chain holds up to 15 active instances and processes PCM, including converted DSD, from top to bottom. Analyzers measure the signal at their position and pass it through unchanged. DSP plugins pass their processed output to the next entry. You can add the same plugin multiple times and place separate analyzers before and after a DSP effect. When multiple copies are active, each copy shows its instance number in the chain and in its window and keeps that number when you reorder the chain.

Double-click an available entry to preview its controls. Double-click an active entry to open or focus its resizable window with live meters and settings. Choose **Back to player** to return to the queue while the plugin windows remain open.

With an active DSP stage, every plugin in the chain receives 32-bit floating-point PCM. A peak above 0 dBFS can pass to the next stage, where you can bring it back within range before output. Bitstream requantizes integer sources to their original bit depth after the last stage. Peaks still above full scale then clip at output. Analyzer-only chains keep the original PCM words.

### True Peak Meter

Open an active **True Peak Meter** to see current and maximum levels in dBTP for Left, Right, Mid, and Side. The meter estimates peaks between PCM samples and highlights readings above 0 dBTP. **Peak distribution** counts each channel's highest peak per 25 ms window in 0.25 dB bins. Use the channel selector to inspect one channel or view them together.

The maximum readings and histogram stay visible after playback ends. Starting or reopening a stream, including when seeking, resets the measurements.

![True Peak Meter plugin window](docs/True%20Peak%20Meter.jpg)

### Vectorscope

Open an active **Vectorscope** to view the stereo trace, correlation, and balance. **Linear** shows the standard Mid/Side diamond, and **Log** enlarges quieter signals. Choose **Line** to connect consecutive samples or **Dots** to show each sample on its own. Adjust **Glow time** from 50 ms to 2 s, or move the slider all the way right to **Hold** the trace. Use **Freeze** to pause the display or **Clear** to erase the trace.

![Vectorscope plugin window](docs/Vectorscope.jpg)

### FFT

Open an active **FFT** to view the spectrum from the first nonzero bin through Nyquist, half the current PCM sample rate. The window opens with logarithmic amplitude and frequency axes, and **Both** channels selected. New instances start at **4096** resolution with **Averaging** and **Peak hold** off. The chart shows the spacing in Hz per bin for the displayed frame, including while frozen.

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

![FFT plugin window](docs/FFT.jpg)

### Gain Control

Open an active **Gain Control** to attenuate the left and right outputs from 0 to −60 dB in 0.5 dB steps. Both gains start at 0 dB. The stop below −60 dB is **Mute**. **Link left & right** starts checked so either slider moves both. Clear it to adjust the channels separately. Checking it again brings both sliders to the quieter setting.

The **Mid / Side transfer** slider starts at **Center**, where it leaves the stereo mix alone. Move it left toward **Side** to blend the shared stereo signal into the difference signal. Move it right toward **Mid** to blend the difference signal into the shared signal. At either end, only the selected component remains once the adjustment settles. Gain Control compensates for changes in average stereo energy before the Left and Right gains. Individual peaks can still change. Gain and transfer changes ramp over about 20 ms of PCM. Transfer uses the first two channels. For mono, use **Left gain**. Additional channels pass through.

![Gain Control plugin window](docs/Gain%20Control.jpg)

### Room Correction EQ

Use **Room Correction EQ** to reduce bass peaks caused by room resonances. You can start with all three bands at 0 dB or load a preset based on measurements of your room. The orange curve shows the combined response of the three bands from 0 to 400 Hz.

![Room Correction EQ showing three cuts at 63, 150.5, and 251 Hz](docs/room_correction_eq.jpg)

- Drag a numbered handle horizontally to set its frequency (20–400 Hz) and vertically to set its gain (−18 to 0 dB).
- Scroll over a handle or its readout to adjust Q (0.5–20). Higher Q narrows the cut. Hold Shift to change Q in steps of 1 instead of 0.1.
- Select a band and use Left/Right for frequency, Up/Down for gain, and Page Up/Down for Q. Press Delete to return that band to 0 dB.

Check **Bypass** to hear the signal without room correction. Clear it to restore the correction. **Save** writes all three bands to a version 1 JSON preset compatible with Room Modes Analyzer. The preset omits the bypass setting.

#### Create a preset with Room Modes Analyzer

[Room Modes Analyzer](https://github.com/shotto42/room_modes_analyzer) measures your room’s frequency response and generates filter settings for all three bands. Choose **Save** in the analyzer to export a JSON preset. In Bitstream, double-click the active **Room Correction EQ** plugin, choose **Load**, and select the saved file.

![Room Modes Analyzer showing the original frequency response, the response with EQ, and three suggested bass cuts](docs/room_analyzer.jpg)

### Variable Loudness

Open **Variable Loudness** from the active chain, set your listening volume, then raise **Strength** to give the bass more weight. The slider sets the bass lift relative to the midrange from 0 to 8 dB in 0.5 dB steps. **Bass only** is the default. **Bass + treble** also adds a gentle treble lift equal to one quarter of Strength. At 8 dB, that gives up to 2 dB of treble lift relative to the midrange.

The effect lowers the midrange to make room for the bass lift. Use **Makeup gain** to bring the overall level back up. It adds 0 to 8 dB in 0.5 dB steps after the filters. Leave some headroom on tracks with high peaks to avoid clipping. Both sliders start at 0 dB for neutral processing. The effect applies to PCM, including converted DSD.

Check **Bypass** to compare with the original signal. Clear the checkbox to hear the current filter and makeup gain settings. Bitstream counts the entry as an active DSP stage during pass-through.

![Variable Loudness plugin window](docs/Variable%20Loudness.jpg)

### Tube Stage

Open an active **Tube Stage** and choose a **Tube** and **Stage** independently. All nine tubes, including **KT170**, support **Single-ended · Class A** and **Push-pull · Class AB**. The default is **300B** in single-ended Class A. Each combination uses its own bias and load, so you can switch stages on the same tube and hear how its harmonics change. The push-pull model uses a matched pair, which cancels even-order harmonics.

The presets follow these tubes and their typical roles in hardware amplifiers.

| Tube preset | Typical hardware use |
|---|---|
| 12AX7 / ECC83 | High-gain dual triode for voltage amplification in guitar and hi-fi preamps. |
| 12AU7 / ECC82 | Medium-gain dual triode used in preamps and phase inverters, which generate the two opposite-phase signals for a push-pull stage. |
| 6SN7 | Dual triode used for signal amplification and to drive output tubes in hi-fi amplifiers. |
| 300B | Directly heated power triode commonly used in lower-power single-ended hi-fi output stages. |
| EL84 / 6BQ5 | Power pentode used in lower-power guitar amplifiers and compact hi-fi amplifiers. |
| EL34 | Power pentode used in output stages of classic British guitar amplifiers. |
| 6L6GC | Beam power tube widely used in American guitar amplifier output stages. |
| KT88 | Beam power tube used in higher-power hi-fi output stages, often in push-pull designs. |
| KT170 | Beam power tube designed for high-power hi-fi output stages. |

Raise **Drive** (−24 to +12 dB) to push more of the signal into the curved part of the tube response. Tube Stage compensates for Drive in the small-signal region. Use **Output trim** (−12 to +6 dB) to level-match the processed sound or make room for peaks. Both controls start at 0 dB. Check **Bypass** to compare with the signal entering the plugin. Bitstream counts the entry as an active DSP stage while it is in the chain.

The **Transfer curve** shows normalized stage output against grid swing for the selected tube and stage. The orange segment highlights the range the audio recently drove across all channels. Raise **Drive** to see it reach the curved regions. The curve shows the tube response before output trim. The highlight clears on pause or once bypass settles.

Tube Stage applies to PCM and DSD converted to PCM. Place **FFT** or **True Peak Meter** after it to inspect the harmonics or output peaks. A 1 kHz sine that drives the single-ended **300B** to ±0.046× its reference swing produces peaks at 2 and 3 kHz about 53 and 92 dB below the 1 kHz tone. See the [tube stage design notes](docs/PLUGIN.md#tube-stage-curves) for the modeled operating points and test settings.

![Tube Stage plugin window](docs/Tube%20Stage.jpg)

See [the plugin development guide](docs/PLUGIN.md) to write a plugin and [AGENTS.md](AGENTS.md) for the application architecture.

## Build from source

Install Node.js with npm and Rust 1.94 or newer on your platform. Run the development and build commands from the repository root. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

On any platform, `npm run build -- --no-bundle` builds just the executable under `src-tauri/target/release/`. Pass `--features aac` after the npm argument separator to enable AAC-LC, for example `npm run build -- --no-bundle --features aac` or `npm run dev -- --features aac`. See [Compile the supplied plugins](#compile-the-supplied-plugins) to use the example plugins.

### Windows from source

- Install the standalone Microsoft C++ Build Tools. Select **Desktop development with C++** in the installer and include a Windows SDK. [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/#windows)
- Windows normally includes the Microsoft Edge WebView2 Runtime. If it is missing, install it with the Evergreen Bootstrapper. [WebView2 Runtime download](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)
- Use the MSVC Rust toolchain with Rust 1.94 or newer. If you already use Rustup, run `rustup default stable-msvc` to select the stable MSVC toolchain. [Tauri Rust setup](https://v2.tauri.app/start/prerequisites/#rust)

Open a new PowerShell window after installing the prerequisites. From the repository root, start the development app.

```powershell
npm ci
npm run dev
```

Run `npm run build` to create an NSIS installer.

### Linux from source

On a native Linux system, install the Tauri and ALSA development packages. On Debian or Ubuntu, run the command below. On other distributions, install the equivalent packages.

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

Follow the [Apple silicon setup instructions](#macos) to install the Apple Command Line Tools, Node.js with npm, and Rust with Cargo.

```sh
npm ci
npm run dev
```

Run `npm run build` to create a macOS app bundle.

### Compile the supplied plugins

To compile the supplied True Peak Meter, Variable Loudness, Vectorscope, FFT, Tube Stage, Gain Control, and Room Correction EQ modules manually, run the following command. It writes the `.wasm` modules into the checkout's `plugins/` folder. Copy them to the folder shown under **Available plugins** if the app watches a different path.

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml --example compile_plugin -- plugins/true-peak.wat plugins/loudness.wat plugins/vectorscope.wat plugins/fft.wat plugins/tube-stage.wat plugins/gain-control.wat plugins/room-correction.wat
```

### Reclaim build space

Reuse `src-tauri/target` for builds and tests in each checkout. Creating separate target directories duplicates compiled dependencies. With builds stopped, use `cargo clean --manifest-path src-tauri/Cargo.toml --profile dev` to reclaim debug build and test output. Run it without `--profile dev` to clear the whole Cargo target directory, including any bundled installers, AppImages, and macOS app bundles there.

The portable copies in the repository root are separate from the Cargo target directory. Remove those copies directly to reclaim their space. Keep `.tooling/` if you use its local Rust toolchain or test fixtures. Old target directories created with `--target-dir` can be cleaned separately by passing their path to `cargo clean --target-dir`.

## Build a portable copy

After cloning the repository, run the script for your platform. The scripts reuse `src-tauri/target` and place the finished app in the repository root.

| Platform | Portable build script | App | Direct audio backend |
|---|---|---|---|
| [Windows](#windows-11) | `build-windows.cmd` | `Bitstream.exe` | WASAPI and ASIO (64-bit) |
| [Linux](#linux) | `sh ./build-linux.sh` | `Bitstream.AppImage` | ALSA |
| [macOS](#macos) | `sh ./build-macos.sh` | `Bitstream.app` | Core Audio |

AAC-LC is disabled by default. To include it, pass `--aac` to your platform's script. Use `.\build-windows.cmd --aac` on Windows, `sh ./build-linux.sh --aac` on Linux, or `sh ./build-macos.sh --aac` on macOS.

The portable scripts and `npm run build` use the Cargo release profile with level 3 optimization, thin link-time optimization, and one code generation unit per crate. Release builds strip symbols and disable debug information, debug assertions, and Tauri's WebView inspector. The Windows linker also skips PDB generation. The extra optimization can make the first release build take longer.

### Windows

Double-click `build-windows.cmd` or run `.\build-windows.cmd` from the repository root. The script uses the Rust toolchain in `.tooling/` if present and checks for Rust, Visual Studio C++ Build Tools, the Windows SDK, and WebView2. It uses WinGet to install missing prerequisites. If WinGet is unavailable, install or update **App Installer** from the Microsoft Store. [Windows build script](build-windows.cmd) · [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/#windows)

Open `Bitstream.exe` in the repository root. It uses the system WebView2 runtime. To use the supplied plugins, compile the examples and keep `plugins/` beside the executable. [Compile the plugin examples](docs/PLUGIN.md#start-with-an-example)

### Linux

On a native Linux system, run the build and launch the AppImage from the repository root.

```sh
sh ./build-linux.sh
./Bitstream.AppImage
```

On Debian and Ubuntu, the script checks for the system packages and uses `apt` to install any that are missing, including the FUSE library used by AppImage. On other distributions, install the equivalent Tauri and ALSA development packages, Node.js, and npm first. A first build may need network access for missing tools and dependencies. Rebuilds reuse a compatible Rust toolchain, the installed Tauri CLI when its version matches the npm lockfile, and cached Cargo dependencies. [Linux build script](build-linux.sh) · [Tauri AppImage guide](https://v2.tauri.app/distribute/appimage/)

If the script cannot run `apt-get`, open a terminal with administrator access and install the [Linux development packages](#linux-from-source), plus `curl`, `file`, `nodejs`, `npm`, and the FUSE 2 package (`libfuse2t64` or `libfuse2`, depending on your release). Then rerun the build script.

The script compiles missing or outdated `.wasm` modules into `plugins/` beside `Bitstream.AppImage`. After launching Bitstream, open **Plugins** to see the seven supplied plugins under **Available plugins**. Keep the `plugins/` folder beside the AppImage when moving or sharing the portable build.

When sharing an AppImage, build on the oldest Linux distribution you intend to support. The build host's system libraries affect compatibility with older systems. [AppImage compatibility](https://v2.tauri.app/distribute/appimage/#limitations)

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

## Verification

```sh
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-features --all-targets -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml --all-features
node --check frontend/app.js
node --check frontend/plugin-interface.js
node --check frontend/plugin-room-eq.js
node --check frontend/plugin-window.js
node --check frontend/plugin-transfer-curve.js
node --check frontend/plugin-scope.js
node --check frontend/plugin-spectrum.js
node --check frontend/plugin-true-peak.js
```

The codec fixture suite uses Python and FFmpeg to generate test files for decoded samples, seeking, tags, and artwork. Run it from the project root with Python and FFmpeg on your PATH. Run the Cargo command again with `--features aac` before `codec_fixtures` to verify AAC decoding in addition to the default build's AAC rejection.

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
| Windows | Check WASAPI exclusive output and shared fallback on a rejected format. With an ASIO driver, check sample-preserving PCM, driver-required conversion, and native DSD if advertised. Confirm DAC lock and PCM fallback for DoP. |
| Linux | Check raw ALSA output and fallback to the system mixer on a rejected format. Confirm DAC lock and PCM fallback for DoP. |
| macOS | Check the exact source rate and bit depth in exclusive Core Audio |

## License

Copyright © 2026 Bitstream contributors. Bitstream is licensed under the GNU General Public License, version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE) for the full text.

Bitstream uses dependencies under GPLv3-compatible terms, including MIT and Apache 2.0. Symphonia uses the Mozilla Public License 2.0 (MPL-2.0). Section 3.3 allows Symphonia to be distributed in a GPLv3 combined work. Preserve its MPL notices and make its source available to recipients. [Apache license compatibility](https://apache.org/licenses/GPL-compatibility.html) · [Mozilla's MPL and GPL guidance](https://www.mozilla.org/en-US/MPL/2.0/combining-mpl-and-gpl/)

Distribute combined works covered by GPLv3 under GPLv3. When offering binary downloads, provide equivalent access at no extra charge to the corresponding source for that exact build, including the scripts needed to build and install it. Preserve the required third-party license texts and notices. If your Linux AppImage bundles GTK, WebKitGTK, or other system libraries, follow each bundled component's redistribution terms, including any source-code requirements. [GPLv3 §6](https://opensource.org/license/gpl-3.0) · [AppImage distribution guidance](https://docs.appimage.org/packaging-guide/distribution.html#complying-with-licenses)

AAC-enabled builds include Symphonia's AAC-LC decoder. Third-party patent rights are separate from the decoder's copyright license. For AAC-enabled releases, check which patent rights apply in the jurisdictions where you distribute them. [Via Licensing Alliance AAC program](https://www.via-la.com/licensing-programs/aac/)
