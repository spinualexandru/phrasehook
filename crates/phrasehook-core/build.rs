//! Sets `native_audio` when this build captures through cpal: always on Windows (WASAPI), and on
//! Linux with the `alsa` feature.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(native_audio)");
    let windows = std::env::var("CARGO_CFG_WINDOWS").is_ok();
    let alsa = std::env::var("CARGO_FEATURE_ALSA").is_ok();
    if windows || alsa {
        println!("cargo::rustc-cfg=native_audio");
    }
}
