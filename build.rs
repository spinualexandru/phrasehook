//! Embeds the icon and version information in `phrasehook.exe` on Windows.

include!("packaging/windows/resources.rs");

fn main() {
    println!("cargo::rerun-if-changed=packaging/windows/resources.rs");
    embed_windows_resources(
        "assets/brand/icons/phrasehook.ico",
        "phrasehook wake word engine",
    );
}
