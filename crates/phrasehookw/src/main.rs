//! `phrasehookw.exe`: runs `phrasehook.exe` from the same folder, with the same arguments (`gui`
//! when there are none), and without a console window.
//!
//! `phrasehook.exe` is a console program, so Windows opens a console window for it whenever
//! nothing else gave it one: at login, or from a shortcut. This launcher is a GUI program, which
//! gets none, and it starts `phrasehook.exe` with a hidden console of its own.
//!
//! For `run` it also stays to start the daemon again when it fails; see [`supervisor`].

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod supervisor;

#[cfg(windows)]
fn main() {
    use std::ffi::OsString;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    /// `CREATE_NO_WINDOW`: the child gets a console, but no window for it.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        args.push("gui".into());
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path.with_file_name("phrasehook.exe"),
        Err(err) => fail(&format!(
            "Can't find where phrasehookw.exe runs from: {err}"
        )),
    };
    if args[0] == "run" {
        std::process::exit(supervisor::run(&exe, &args));
    }
    match Command::new(&exe)
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
    {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => fail(&format!("Can't start {}: {err}", exe.display())),
    }
}

/// Show `message`, the one way a windowless program can say something.
#[cfg(windows)]
fn message_box(message: &str, warning: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONWARNING, MB_OK, MessageBoxW,
    };

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide("phrasehook"));
    let icon = if warning {
        MB_ICONWARNING
    } else {
        MB_ICONERROR
    };
    // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | icon,
        )
    };
}

/// Say what went wrong, and exit.
#[cfg(windows)]
fn fail(message: &str) -> ! {
    message_box(message, false);
    std::process::exit(1)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("phrasehookw is the Windows launcher; run `phrasehook` instead.");
    std::process::exit(1);
}
