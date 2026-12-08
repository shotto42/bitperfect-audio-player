# Bitstream plugin examples

- [true-peak.wat](true-peak.wat) estimates inter-sample peaks and displays Left, Right, Mid, and Side levels in dBTP with a peak histogram.
- [loudness.wat](loudness.wat) implements variable loudness compensation with bass lift and makeup gain sliders in dB and an optional treble shelf.
- [vectorscope.wat](vectorscope.wat) implements a stereo goniometer with correlation and balance meters.
- [fft.wat](fft.wat) implements a 1,024-bin live FFT and a 4,096-bin measurement FFT. The host provides adjustable frequency scaling and moving averages of up to 50 spectra.

See [docs/PLUGIN.md](../docs/PLUGIN.md) for build commands, the WebAssembly ABI, GUI metadata, and verification steps.
