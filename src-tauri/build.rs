fn main() {
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let source = "src/output/core_audio/native.c";
        println!("cargo::rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .std("c11")
            .warnings_into_errors(true)
            .compile("bitstream_core_audio");
        for framework in ["CoreAudio", "AudioToolbox", "CoreFoundation"] {
            println!("cargo::rustc-link-lib=framework={framework}");
        }
    }

    #[cfg(feature = "desktop")]
    {
        tauri_build::build();

        if std::env::var("PROFILE").as_deref() == Ok("release")
            && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        {
            println!("cargo::rustc-link-arg-bin=bitstream-player=/DEBUG:NONE");
        }
    }
}
