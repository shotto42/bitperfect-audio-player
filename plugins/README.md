# Bitstream plugin examples

- [true-peak.wat](true-peak.wat) estimates inter-sample peaks and displays Left, Right, Mid, and Side levels in dBTP with a peak histogram.
- [loudness.wat](loudness.wat) implements variable loudness compensation with bass lift and makeup gain sliders in dB and an optional treble shelf.
- [vectorscope.wat](vectorscope.wat) implements a stereo goniometer with correlation and balance meters.
- [fft.wat](fft.wat) implements 4,096-bin and 8,192-bin FFT resolutions with a four-term Blackman–Harris window. The host provides adjustable frequency scaling and moving averages of up to 50 spectra.
- [tube-stage.wat](tube-stage.wat) adds drive-dependent saturation from eight single-ended and push-pull tube stage models, with output trim and bypass.

See [docs/PLUGIN.md](../docs/PLUGIN.md) for build commands, the WebAssembly ABI, GUI metadata, and verification steps.
