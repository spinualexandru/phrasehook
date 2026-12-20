//! systemd --user service installation and lifecycle management for Linux.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::daemon::EXIT_ALREADY_RUNNING;
use crate::util::{home_dir, shell_quote, which};

pub const SERVICE_NAME: &str = "phrasehook.service";

/// Captured result of a `systemctl --user` invocation.
#[derive(Debug, Clone)]
pub struct ServiceOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub fn systemd_user_dir() -> PathBuf {
    let root = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(base) => PathBuf::from(base),
        None => home_dir().join(".config"),
    };
    root.join("systemd").join("user")
}

pub fn service_path() -> PathBuf {
    systemd_user_dir().join(SERVICE_NAME)
}

/// Whether the unit file exists.
pub fn service_installed() -> bool {
    service_path().is_file()
}

/// Where the unit lives, for messages.
pub fn service_location() -> String {
    service_path().display().to_string()
}

/// The `phrasehook` binary for the unit to run: the AppImage it runs from, if any; else the
/// running binary, or, when that has been replaced or removed on disk since it started, whatever
/// is at its path now; else the one on `$PATH`.
pub fn daemon_executable() -> Result<PathBuf> {
    resolve_executable(std::env::current_exe().ok(), AppImage::from_env(), || {
        which("phrasehook")
    })
    .context("Can't find the phrasehook binary: the running one is gone and none is on $PATH.")
}

/// What the AppImage runtime tells the program it runs: the image file, and where it mounted it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AppImage {
    image: PathBuf,
    mount: PathBuf,
}

impl AppImage {
    fn from_env() -> Option<Self> {
        let var = |name| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Some(Self {
            image: var("APPIMAGE")?,
            mount: var("APPDIR")?,
        })
    }
}

fn resolve_executable(
    running: Option<PathBuf>,
    appimage: Option<AppImage>,
    on_path: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    // A binary inside a mounted AppImage is gone once it exits: the unit has to run the image.
    // The variables alone don't say this binary is in it, as they are inherited by everything a
    // program started from an AppImage (an editor's terminal, say) runs.
    if let (Some(exe), Some(app)) = (&running, appimage)
        && exe.starts_with(&app.mount)
    {
        return Some(app.image)
            .filter(|image| image.is_file())
            .or_else(on_path);
    }
    running
        .and_then(|exe| {
            if exe.is_file() {
                return Some(exe);
            }
            // Linux reports a binary deleted or replaced since it started as `<path> (deleted)`.
            let path = exe.as_os_str().as_bytes().strip_suffix(b" (deleted)")?;
            Some(PathBuf::from(OsStr::from_bytes(path))).filter(|path| path.is_file())
        })
        .or_else(on_path)
}

fn absolute(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

/// Generate a systemd user unit tailored for PipeWire/PulseAudio & desktop actions, running the
/// daemon binary at `exe`.
pub fn render_service_unit(exe: &Path, config_path: Option<&Path>) -> String {
    let mut exec_cmd = format!("{} run", shell_quote(&exe.to_string_lossy()));
    if let Some(path) = config_path {
        exec_cmd.push_str(&format!(
            " --config {}",
            shell_quote(&absolute(path).to_string_lossy())
        ));
    }

    let current_path =
        std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string());

    format!(
        "[Unit]\n\
         Description=phrasehook local open-vocabulary wake word engine\n\
         Documentation=https://github.com/k2-fsa/sherpa-onnx\n\
         After=pipewire.service pipewire-pulse.service pulseaudio.service sound.target graphical-session.target\n\
         Wants=pipewire.service pipewire-pulse.service\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec_cmd}\n\
         ExecReload=/bin/kill -HUP $MAINPID\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         RestartPreventExitStatus={EXIT_ALREADY_RUNNING}\n\
         Environment=\"PATH={current_path}\"\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

fn run_systemctl(args: &[&str], check: bool) -> Result<ServiceOutput> {
    if which("systemctl").is_none() {
        bail!("systemctl is not available on this system.");
    }
    let output = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("Failed to run systemctl")?;
    let result = ServiceOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    if check && !result.success {
        let detail = result.stderr.trim();
        bail!(
            "'systemctl --user {}' failed{}{}",
            args.join(" "),
            if detail.is_empty() { "" } else { ": " },
            detail
        );
    }
    Ok(result)
}

/// Write ~/.config/systemd/user/phrasehook.service for the daemon binary at `exe`, reload
/// systemd, and optionally enable and start it.
pub fn install_service(
    exe: &Path,
    config_path: Option<&Path>,
    enable: bool,
    start: bool,
) -> Result<String> {
    let unit_path = service_path();
    if let Some(parent) = unit_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&unit_path, render_service_unit(exe, config_path))
        .with_context(|| format!("Failed to write {}", unit_path.display()))?;

    run_systemctl(&["daemon-reload"], true)?;
    match (enable, start) {
        (true, true) => run_systemctl(&["enable", "--now", SERVICE_NAME], true)?,
        (true, false) => run_systemctl(&["enable", SERVICE_NAME], true)?,
        (false, true) => run_systemctl(&["start", SERVICE_NAME], true)?,
        (false, false) => return Ok(unit_path.display().to_string()),
    };

    Ok(unit_path.display().to_string())
}

/// Disable, stop, and remove the user systemd service unit.
pub fn uninstall_service() -> Result<bool> {
    let unit_path = service_path();
    let existed = unit_path.is_file();
    let has_systemctl = which("systemctl").is_some();
    if has_systemctl {
        run_systemctl(&["disable", "--now", SERVICE_NAME], false)?;
    }
    if existed {
        std::fs::remove_file(&unit_path)
            .with_context(|| format!("Failed to remove {}", unit_path.display()))?;
    }
    if has_systemctl {
        run_systemctl(&["daemon-reload"], false)?;
    }
    Ok(existed)
}

/// Run start/stop/restart/reload/status via systemctl --user.
pub fn service_action(action: &str) -> Result<ServiceOutput> {
    if action == "status" {
        return run_systemctl(&["status", "--no-pager", SERVICE_NAME], false);
    }
    run_systemctl(&[action, SERVICE_NAME], true)
}

/// Start the service now and with every login, or stop it and keep it from starting.
pub fn set_service_enabled(enabled: bool) -> Result<()> {
    let verb = if enabled { "enable" } else { "disable" };
    run_systemctl(&[verb, "--now", SERVICE_NAME], true).map(drop)
}

/// Whether the service starts with the user's session.
pub fn service_enabled() -> bool {
    which("systemctl").is_some()
        && run_systemctl(&["is-enabled", SERVICE_NAME], false)
            .is_ok_and(|res| res.stdout.trim() == "enabled")
}

pub fn service_active_state() -> String {
    if which("systemctl").is_none() {
        return "systemd-unavailable".to_string();
    }
    if !service_path().is_file() {
        return "not-installed".to_string();
    }
    match run_systemctl(&["is-active", SERVICE_NAME], false) {
        Ok(res) => [res.stdout.trim(), res.stderr.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string(),
        Err(_) => "unknown".to_string(),
    }
}

/// Show journalctl logs for the service; returns journalctl's exit code.
pub fn show_service_logs(lines: u32, follow: bool) -> Result<i32> {
    if which("journalctl").is_none() {
        bail!("journalctl is not available on this system.");
    }
    let mut cmd = Command::new("journalctl");
    cmd.args([
        "--user",
        "-u",
        SERVICE_NAME,
        "-n",
        &lines.to_string(),
        "--no-pager",
    ]);
    if follow {
        cmd.arg("-f");
    }
    let status = cmd.status().context("Failed to run journalctl")?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_is_the_running_one_while_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("phrasehook");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(
            resolve_executable(Some(exe.clone()), None, || None),
            Some(exe)
        );
    }

    #[test]
    fn replaced_executable_resolves_to_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("phrasehook");
        std::fs::write(&exe, "").unwrap();
        let reported = dir.path().join("phrasehook (deleted)");
        assert_eq!(resolve_executable(Some(reported), None, || None), Some(exe));
    }

    #[test]
    fn removed_executable_falls_back_to_path() {
        let dir = tempfile::tempdir().unwrap();
        let reported = dir.path().join("phrasehook (deleted)");
        let on_path = PathBuf::from("/usr/bin/phrasehook");
        assert_eq!(
            resolve_executable(Some(reported.clone()), None, || Some(on_path.clone())),
            Some(on_path)
        );
        assert_eq!(resolve_executable(Some(reported), None, || None), None);
        assert_eq!(resolve_executable(None, None, || None), None);
    }

    #[test]
    fn executable_inside_an_appimage_is_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("phrasehook-x86_64.AppImage");
        std::fs::write(&image, "").unwrap();
        let mount = dir.path().join(".mount_phrasXYZ");
        let exe = mount.join("usr/bin/phrasehook");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let app = AppImage {
            image: image.clone(),
            mount,
        };
        assert_eq!(
            resolve_executable(Some(exe), Some(app), || None),
            Some(image)
        );
    }

    #[test]
    fn moved_appimage_falls_back_to_path_not_its_mount() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join(".mount_phrasXYZ");
        let exe = mount.join("usr/bin/phrasehook");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let app = AppImage {
            image: dir.path().join("moved.AppImage"),
            mount,
        };
        let on_path = PathBuf::from("/usr/bin/phrasehook");
        assert_eq!(
            resolve_executable(Some(exe.clone()), Some(app.clone()), || Some(
                on_path.clone()
            )),
            Some(on_path)
        );
        assert_eq!(resolve_executable(Some(exe), Some(app), || None), None);
    }

    #[test]
    fn appimage_variables_inherited_from_another_program_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("phrasehook");
        std::fs::write(&exe, "").unwrap();
        let editor = dir.path().join("editor.AppImage");
        std::fs::write(&editor, "").unwrap();
        let app = AppImage {
            image: editor,
            mount: PathBuf::from("/tmp/.mount_editorX"),
        };
        assert_eq!(
            resolve_executable(Some(exe.clone()), Some(app), || None),
            Some(exe)
        );
    }
}
