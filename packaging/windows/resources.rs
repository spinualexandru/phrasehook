// Windows resources for phrasehook's executables, `include!`d by the build scripts of
// `phrasehook` and `phrasehookw`: the app icon (which shortcuts, Explorer, Task Manager and the
// window use) and version information (the name and publisher Task Manager and Startup apps
// show). Elsewhere it does nothing.

/// Embed the icon at `icon` (relative to the crate) and version information describing the
/// executable as `description` into the crate's binaries, when building for Windows.
fn embed_windows_resources(icon: &str, description: &str) {
    use std::path::PathBuf;

    println!("cargo::rerun-if-changed={icon}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let icon = PathBuf::from(env("CARGO_MANIFEST_DIR")).join(icon);
    // "Name <email>, …": the first name, without the address.
    let authors = env("CARGO_PKG_AUTHORS");
    let publisher = authors.split([':', ',', '<']).next().unwrap_or_default().trim();
    let version = env("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        env("CARGO_PKG_VERSION_MAJOR"),
        env("CARGO_PKG_VERSION_MINOR"),
        env("CARGO_PKG_VERSION_PATCH")
    );
    let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\"\""));
    let script = format!(
        "1 ICON {icon}\n\
         1 VERSIONINFO\n\
         FILEVERSION {numeric}\n\
         PRODUCTVERSION {numeric}\n\
         FILEOS 0x40004\n\
         FILETYPE 0x1\n\
         BEGIN\n  \
           BLOCK \"StringFileInfo\"\n  \
           BEGIN\n    \
             BLOCK \"040904B0\"\n    \
             BEGIN\n      \
               VALUE \"CompanyName\", {publisher}\n      \
               VALUE \"FileDescription\", {description}\n      \
               VALUE \"FileVersion\", {version}\n      \
               VALUE \"InternalName\", {name}\n      \
               VALUE \"LegalCopyright\", {license}\n      \
               VALUE \"OriginalFilename\", {file}\n      \
               VALUE \"ProductName\", \"phrasehook\"\n      \
               VALUE \"ProductVersion\", {version}\n    \
             END\n  \
           END\n  \
           BLOCK \"VarFileInfo\"\n  \
           BEGIN\n    \
             VALUE \"Translation\", 0x409, 1200\n  \
           END\n\
         END\n",
        icon = quoted(&icon.to_string_lossy()),
        publisher = quoted(publisher),
        description = quoted(description),
        version = quoted(&version),
        name = quoted(&env("CARGO_PKG_NAME")),
        license = quoted(&format!("Licensed under {}", env("CARGO_PKG_LICENSE"))),
        file = quoted(&format!("{}.exe", env("CARGO_PKG_NAME"))),
    );
    let rc = PathBuf::from(env("OUT_DIR")).join("resources.rc");
    std::fs::write(&rc, script).expect("write resources.rc");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .expect("compile Windows resources");
}
