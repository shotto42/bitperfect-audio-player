# Bitstream plugin examples

- [sample-peak.wat](sample-peak.wat) implements an analyzer with a live sample-peak meter.
- [true-peak.wat](true-peak.wat) estimates inter-sample peaks and displays Left, Right, Mid, and Side levels in dBTP with a peak histogram.
- [gain.wat](gain.wat) implements a DSP effect with an adjustable gain control.
- [loudness.wat](loudness.wat) implements variable loudness compensation with bass lift and makeup gain sliders in dB and an optional treble shelf.
- [vectorscope.wat](vectorscope.wat) implements a stereo goniometer with correlation and balance meters.
- [fft.wat](fft.wat) implements a 1,024-bin live FFT and a 4,096-bin measurement FFT with linear and logarithmic amplitude views.

See [docs/PLUGIN.md](../docs/PLUGIN.md) for build commands, the WebAssembly ABI, GUI metadata, and verification steps.
