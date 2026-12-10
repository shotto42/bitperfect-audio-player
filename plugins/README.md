# Bitstream plugin examples

- [true-peak.wat](true-peak.wat) estimates inter-sample peaks and displays Left, Right, Mid, and Side levels in dBTP with a peak histogram.
- [loudness.wat](loudness.wat) implements variable loudness compensation with bass lift and makeup gain sliders in dB and an optional treble shelf.
- [vectorscope.wat](vectorscope.wat) implements a stereo goniometer with correlation and balance meters.
- [fft.wat](fft.wat) implements 4,096-bin and 8,192-bin FFT resolutions with a four-term Blackman–Harris window. The host opens the plot with logarithmic frequency spacing and provides adjustable axes, moving averages of up to 50 spectra, Peak Hold, and a measurement readout beside the pointer.
- [tube-stage.wat](tube-stage.wat) models nine tubes, including KT170, in both single-ended Class A and push-pull Class AB. It includes drive, output trim, bypass, and a live transfer curve.
- [gain-control.wat](gain-control.wat) provides linkable left and right attenuation and mute, with average stereo power compensation for Mid/Side transfer before the output gains.

The Linux and macOS portable scripts compile these examples into `.wasm` modules in this directory. Keep it beside `Bitstream.AppImage` or `Bitstream.app`. For Windows and other build workflows, compile the examples manually and place them in the folder shown under **Available plugins**. [Build commands and plugin ABI](../docs/PLUGIN.md)
