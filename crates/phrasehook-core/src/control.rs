//! The daemon's control protocol: a local socket at [`socket_path`] (a Unix socket, or a named
//! pipe on Windows) that takes one JSON [`Request`] per connection and answers with one JSON
//! [`Response`], each on its own line.
//!
//! The daemon serves it (`WakeWordDaemon::run_control_server`); [`send`] is the client.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{GenericFilePath, Name, Stream};
use serde::{Deserialize, Serialize};

#[cfg(unix)]
use crate::paths;

/// Where the running daemon listens.
#[cfg(unix)]
pub fn socket_path() -> PathBuf {
    paths::runtime_dir().join("control.sock")
}

/// Where the running daemon listens: a named pipe of the current user's. Pipe names are
/// machine-wide, so the user's SID keeps each user's daemon apart: unlike a name from the
/// environment, it's the same in every process of the user's, and nobody else's.
#[cfg(windows)]
pub fn socket_path() -> PathBuf {
    // Without a SID no pipe passes `pipe::verify_owner` either, so the name only has to exist.
    let user = pipe::user_sid().unwrap_or_else(|_| "unknown-user".to_string());
    PathBuf::from(format!(r"\\.\pipe\phrasehook-{user}"))
}

/// Who may use the control pipe on Windows. Any user can create a pipe of any name, so the
/// name alone says nothing: the daemon's pipe lets in only its user, who also owns it, and a
/// client checks that owner before it believes what answers.
#[cfg(windows)]
pub(crate) mod pipe {
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use std::sync::OnceLock;

    use interprocess::local_socket::Stream;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::U16CString;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// `sid` as text (`S-1-5-21-…`).
    ///
    /// # Safety
    /// `sid` must point to a valid SID.
    unsafe fn sid_string(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is valid (the caller's promise); on success `text` is a NUL-terminated
        // string of the system's, read before it's freed, once.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let string = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Ok(string)
        }
    }

    fn query_user_sid() -> io::Result<String> {
        // A TOKEN_USER and the SID it points to (68 bytes at most), aligned for the former.
        let mut buf = [0u64; 16];
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo-handle of this process needs no closing; `token` is closed once;
        // `buf` is writable for the size given, and holds a TOKEN_USER when the call succeeds.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0;
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                size_of_val(&buf) as u32,
                &mut len,
            );
            let err = io::Error::last_os_error();
            CloseHandle(token);
            if ok == 0 {
                return Err(err);
            }
            sid_string((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }

    /// The SID of the user this process runs as.
    pub fn user_sid() -> io::Result<String> {
        static SID: OnceLock<String> = OnceLock::new();
        if let Some(sid) = SID.get() {
            return Ok(sid.clone());
        }
        let sid = query_user_sid()?;
        Ok(SID.get_or_init(|| sid).clone())
    }

    /// The control pipe's security: owned by the user, whom alone it lets in.
    pub fn security_descriptor() -> io::Result<SecurityDescriptor> {
        let sid = user_sid()?;
        // The owner is spelled out because an elevated process would give Administrators by
        // default. `D:P`: a DACL that inherits nothing, with one entry, all access for the user.
        let sddl = U16CString::from_str(format!("O:{sid}D:P(A;;GA;;;{sid})"))
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
        SecurityDescriptor::deserialize(&sddl)
    }

    /// Fail unless the pipe `stream` is connected to belongs to this user: nobody else can
    /// create a pipe this user owns, short of an administrator.
    pub fn verify_owner(stream: &Stream) -> io::Result<()> {
        let Stream::NamedPipe(stream) = stream;
        let mut owner: PSID = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the handle is live for the call; on success `owner` points into `descriptor`,
        // which is the system's to free, once, after `owner` is read.
        let owner = unsafe {
            let status = GetSecurityInfo(
                stream.as_handle().as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            );
            if status != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let owner = sid_string(owner);
            LocalFree(descriptor);
            owner?
        };
        if owner != user_sid()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the pipe belongs to another user ({owner})"),
            ));
        }
        Ok(())
    }
}

/// The local socket name for `path`: a socket file, or on Windows a `\\.\pipe\` path.
pub(crate) fn socket_name(path: &Path) -> io::Result<Name<'_>> {
    path.to_fs_name::<GenericFilePath>()
}

/// Run `exchange` on its own thread and give up on it after `timeout`. Named pipes have no
/// read and write timeouts, so this bounds the whole exchange instead, on every platform.
fn with_timeout<T: Send + 'static>(
    timeout: Duration,
    exchange: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("hc-control-client".to_string())
        .spawn(move || {
            let _ = tx.send(exchange());
        })?;
    rx.recv_timeout(timeout)
        .map_err(|_| anyhow!("Timed out waiting for a response from the daemon"))?
}

/// What a client asks the daemon to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Status,
    Pause,
    Resume,
    Toggle,
    Reload,
    Stop,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub command: Command,
}

/// The daemon's answer. Which fields are set depends on the command: `paused` after
/// status/pause/resume/toggle, `message` after reload/stop, `status` after status, and `error`
/// when the request couldn't be read.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub status: Option<Status>,
}

impl Response {
    pub fn success() -> Self {
        Self {
            ok: true,
            ..Self::default()
        }
    }

    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

/// A snapshot of the running daemon, answered to [`Command::Status`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub uptime_seconds: f64,
    pub config_path: String,
    pub model: String,
    pub vad_enabled: bool,
    pub audio_backend: String,
    pub audio_device: String,
    /// Phrase rules after name expansion.
    pub triggers: usize,
    /// Acoustic variants the spotter listens for.
    pub variants: usize,
    pub detections_total: u64,
    pub last_detection: Option<Detection>,
}

/// The most recent wake word the daemon acted on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Detection {
    pub phrase: String,
    pub matched: String,
    pub name: String,
    /// Unix seconds.
    pub timestamp: f64,
}

/// Send `command` to the daemon listening on `socket_path` (default: [`socket_path`]) and wait
/// up to `timeout` for its answer.
pub fn send(command: Command, socket_path: Option<&Path>, timeout: Duration) -> Result<Response> {
    let sock_path = socket_path.map_or_else(self::socket_path, Path::to_path_buf);
    #[cfg(unix)]
    if !sock_path.exists() {
        bail!(
            "Daemon is not running (socket not found: {}).",
            sock_path.display()
        );
    }

    let mut line = serde_json::to_vec(&Request { command })?;
    line.push(b'\n');
    let raw = with_timeout(timeout, move || {
        let name = socket_name(&sock_path)?;
        let mut client = match Stream::connect(name) {
            Ok(client) => client,
            Err(err) if err.kind() == io::ErrorKind::NotFound => bail!(
                "Daemon is not running (nothing listens on {}).",
                sock_path.display()
            ),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("Could not connect to daemon socket {}", sock_path.display())
                });
            }
        };
        // Before a word is sent or believed: what listens there may not be this user's daemon.
        #[cfg(windows)]
        pipe::verify_owner(&client).with_context(|| {
            format!(
                "Not talking to {}: it is not this user's phrasehook daemon",
                sock_path.display()
            )
        })?;
        client.write_all(&line)?;
        client.flush()?;

        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match client.read(&mut buf) {
                Ok(n) => n,
                // A pipe the daemon closed after answering reads as broken, not as EOF.
                Err(err) if err.kind() == io::ErrorKind::BrokenPipe => 0,
                Err(err) => return Err(err).context("Failed to read the daemon's response"),
            };
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if buf[..n].contains(&b'\n') {
                break;
            }
        }
        Ok(raw)
    })?;

    let text = String::from_utf8_lossy(&raw);
    let text = text.trim();
    if text.is_empty() {
        bail!("Empty response from daemon.");
    }
    serde_json::from_str(text).context("Invalid response from daemon")
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::io::{AsHandle, AsRawHandle};

    use interprocess::local_socket::ListenerOptions;
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };

    use super::*;

    /// The owner and DACL of the pipe `stream` is connected to, as SDDL.
    fn security_of(stream: &Stream) -> String {
        const PARTS: u32 = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let Stream::NamedPipe(stream) = stream;
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: a live handle; both results are the system's, read and then freed once.
        unsafe {
            let status = GetSecurityInfo(
                stream.as_handle().as_raw_handle(),
                SE_KERNEL_OBJECT,
                PARTS,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            );
            assert_eq!(status, ERROR_SUCCESS);
            let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                PARTS,
                &mut text,
                std::ptr::null_mut(),
            );
            assert_ne!(converted, 0, "{}", io::Error::last_os_error());
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            LocalFree(descriptor);
            sddl
        }
    }

    #[test]
    fn the_control_pipe_is_named_for_the_user() {
        let sid = pipe::user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert_eq!(
            socket_path(),
            PathBuf::from(format!(r"\\.\pipe\phrasehook-{sid}"))
        );
    }

    fn assert_owner_only(stream: &Stream) {
        // Verify the numeric SID first. SDDL can abbreviate it (e.g. LA on CI).
        pipe::verify_owner(stream).unwrap();
        let sddl = security_of(stream);
        let (owner, dacl) = sddl.strip_prefix("O:").unwrap().split_once("D:").unwrap();
        // One entry, full access for the verified owner, and nothing inherited.
        assert_eq!(dacl, format!("P(A;;FA;;;{owner})"));
    }

    #[test]
    fn the_control_pipe_lets_in_only_its_owner() {
        let path = PathBuf::from(format!(
            r"\\.\pipe\phrasehook-test-security-{}",
            std::process::id()
        ));
        let listener = ListenerOptions::new()
            .name(socket_name(&path).unwrap())
            .security_descriptor(pipe::security_descriptor().unwrap())
            .create_sync()
            .unwrap();
        let client = Stream::connect(socket_name(&path).unwrap()).unwrap();

        assert_owner_only(&client);
        // Every later instance of the pipe is as closed as the first.
        drop(listener.accept().unwrap());
        let second = Stream::connect(socket_name(&path).unwrap()).unwrap();
        assert_owner_only(&second);
    }
}
