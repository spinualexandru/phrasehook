//! The daemon's control protocol: a local socket at [`socket_path`] (a Unix socket, or a named
//! pipe on Windows) that takes one JSON [`Request`] per connection and answers with one JSON
//! [`Response`], each on its own line.
//!
//! The daemon serves it (`WakeWordDaemon::run_control_server`); [`send`] is the client.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
#[cfg(unix)]
use interprocess::ConnectWaitMode;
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
    use std::path::Path;
    use std::sync::OnceLock;
    use std::time::Duration;

    use interprocess::ConnectWaitMode;
    use interprocess::local_socket::Stream;
    use interprocess::local_socket::traits::Stream as _;
    use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode::Bytes};
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::U16CString;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_NOT_CONNECTED, ERROR_SUCCESS, HANDLE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub(super) fn connect_now(path: &Path) -> io::Result<Stream> {
        // Opening a remote pipe can block on network I/O even with a zero wait.
        if !path
            .as_os_str()
            .as_encoded_bytes()
            .starts_with(br"\\.\pipe\")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                r"expected a local named pipe path (\\.\pipe\...)",
            ));
        }
        // The local-socket wrapper in interprocess 2.4.11 ignores connect wait mode on Windows.
        let pipe = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(
            path.as_os_str(),
            ConnectWaitMode::Timeout(Duration::ZERO),
        )
        .map_err(super::connect_would_block)?;
        let stream = Stream::NamedPipe(pipe.into());
        stream.set_nonblocking(true)?;
        Ok(stream)
    }

    pub(super) fn readable_bytes(stream: &Stream) -> io::Result<usize> {
        let Stream::NamedPipe(stream) = stream;
        let mut available = 0;
        // SAFETY: this is a live overlapped pipe handle. The call writes one DWORD and
        // the null buffer and other null outputs request only the available byte count.
        let ok = unsafe {
            PeekNamedPipe(
                stream.as_handle().as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::BrokenPipe
                || err.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32)
            {
                return Ok(0);
            }
            return Err(err);
        }
        if available == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(available as usize)
    }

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

struct Deadline {
    start: Instant,
    timeout: Duration,
}

impl Deadline {
    fn new(timeout: Duration) -> Self {
        Self {
            start: Instant::now(),
            timeout,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.timeout
            .checked_sub(self.start.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Timed out waiting for a response from the daemon",
                )
            })
    }

    /// Attempt only nonblocking operations. The caller owns the connection throughout.
    fn retry<T>(&self, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            self.remaining()?;
            match attempt() {
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(self.remaining()?.min(Duration::from_millis(5)));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                result => {
                    self.remaining()?;
                    return result;
                }
            }
        }
    }
}

fn connect_would_block(err: io::Error) -> io::Error {
    // Both interprocess constructors report a busy endpoint as a timeout with a zero wait.
    if err.kind() == io::ErrorKind::TimedOut {
        io::ErrorKind::WouldBlock.into()
    } else {
        err
    }
}

#[cfg(unix)]
fn connect_now(path: &Path) -> io::Result<Stream> {
    use interprocess::local_socket::ConnectOptions;

    let stream = ConnectOptions::new()
        .name(socket_name(path)?)
        .nonblocking_stream(true)
        .wait_mode(ConnectWaitMode::Timeout(Duration::ZERO))
        .connect_sync()
        .map_err(connect_would_block)?;
    let Stream::UdSocket(socket) = &stream;
    // Linux can report a full accept queue as EAGAIN from connect. Interprocess treats that
    // as a pending connection, but poll can report the still-unconnected socket as writable.
    match socket.inner().peer_addr() {
        Ok(_) => Ok(stream),
        Err(err) if err.kind() == io::ErrorKind::NotConnected => {
            Err(io::ErrorKind::WouldBlock.into())
        }
        Err(err) => Err(err),
    }
}

fn write_request(client: &mut Stream, mut line: &[u8], deadline: &Deadline) -> io::Result<()> {
    while !line.is_empty() {
        let n = deadline.retry(|| {
            let written = client.write(line);
            #[cfg(windows)]
            {
                let Stream::NamedPipe(pipe) = &*client;
                // Closing an unflushed interprocess pipe otherwise passes the handle to a
                // background flusher. Discard any unread bytes when our connection closes.
                pipe.inner().assume_flushed();
            }
            match written {
                // A full nonblocking named pipe can report a successful zero-byte write.
                #[cfg(windows)]
                Ok(0) => Err(io::ErrorKind::WouldBlock.into()),
                #[cfg(unix)]
                Ok(0) => Err(io::ErrorKind::WriteZero.into()),
                result => result,
            }
        })?;
        line = &line[n..];
    }
    Ok(())
}

fn read_available(client: &mut Stream, buf: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    let buf = {
        // Interprocess translates ERROR_NO_DATA to EOF. Peek first to distinguish an
        // empty live pipe from a disconnect. This client is the sole reader of its end.
        let len = pipe::readable_bytes(client)?.min(buf.len());
        if len == 0 {
            return Ok(0);
        }
        &mut buf[..len]
    };
    match client.read(buf) {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        result => result,
    }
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
    let deadline = Deadline::new(timeout);
    let sock_path = socket_path.map_or_else(self::socket_path, Path::to_path_buf);
    #[cfg(unix)]
    if !sock_path.exists() {
        bail!(
            "Daemon is not running (socket not found: {}).",
            sock_path.display()
        );
    }

    #[cfg(windows)]
    use pipe::connect_now;
    let mut client = match deadline.retry(|| connect_now(&sock_path)) {
        Ok(client) => client,
        Err(err) if err.kind() == io::ErrorKind::TimedOut => return Err(err.into()),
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

    let mut line = serde_json::to_vec(&Request { command })?;
    line.push(b'\n');
    write_request(&mut client, &line, &deadline)?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match deadline.retry(|| read_available(&mut client, &mut buf)) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::TimedOut => return Err(err.into()),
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
    drop(client);

    let text = String::from_utf8_lossy(&raw);
    let text = text.trim();
    if text.is_empty() {
        bail!("Empty response from daemon.");
    }
    serde_json::from_str(text).context("Invalid response from daemon")
}

#[cfg(test)]
mod tests {
    use interprocess::local_socket::{Listener, ListenerNonblockingMode, ListenerOptions};

    use super::*;

    #[cfg(windows)]
    use pipe::connect_now;

    fn test_path(dir: &Path) -> PathBuf {
        #[cfg(unix)]
        {
            dir.join("control.sock")
        }
        #[cfg(windows)]
        {
            PathBuf::from(format!(
                r"\\.\pipe\phrasehook-test-control-{}-{}",
                std::process::id(),
                dir.file_name().unwrap().to_str().unwrap()
            ))
        }
    }

    fn listen(path: &Path) -> Listener {
        let options = ListenerOptions::new()
            .name(socket_name(path).unwrap())
            .nonblocking(ListenerNonblockingMode::Both);
        #[cfg(windows)]
        let options = {
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            options.security_descriptor(pipe::security_descriptor().unwrap())
        };
        options.create_sync().unwrap()
    }

    fn assert_timed_out(error: &anyhow::Error) {
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::TimedOut),
            "{error:#}"
        );
    }

    #[test]
    fn reads_a_fragmented_response_before_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = test_path(dir.path());
        let listener = listen(&path);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Deadline::new(Duration::from_secs(3));
                let mut server = deadline.retry(|| listener.accept()).unwrap();
                let expected = b"{\"command\":\"status\"}\n";
                let mut request = Vec::new();
                let mut buf = [0; 32];
                while !request.ends_with(b"\n") {
                    let n = deadline
                        .retry(|| read_available(&mut server, &mut buf))
                        .unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&buf[..n]);
                }
                assert_eq!(&request, expected);
                server.write_all(b"{\"ok\":").unwrap();
                std::thread::sleep(Duration::from_millis(30));
                server.write_all(b"true}\n").unwrap();
            });
            let response = send(Command::Status, Some(&path), Duration::from_secs(3)).unwrap();
            assert!(response.ok);
        });
    }

    #[test]
    fn timeout_closes_a_connection_even_while_an_incomplete_response_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let path = test_path(dir.path());
        let listener = listen(&path);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Deadline::new(Duration::from_secs(3));
                let mut server = deadline.retry(|| listener.accept()).unwrap();
                let mut buf = [0; 32];
                assert_ne!(
                    deadline
                        .retry(|| read_available(&mut server, &mut buf))
                        .unwrap(),
                    0
                );
                // Keep delivering chunks without a newline. A per-read timeout would never
                // expire. Closing with unread bytes can cause a reset instead of EOF on Unix.
                let closed = deadline.retry(|| {
                    let read = read_available(&mut server, &mut buf);
                    if read
                        .as_ref()
                        .is_err_and(|err| err.kind() == io::ErrorKind::WouldBlock)
                    {
                        let _ = server.write(b" ");
                    }
                    read
                });
                match closed {
                    Ok(0) => {}
                    #[cfg(unix)]
                    Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
                    other => panic!("expected the timed-out client to disconnect, got {other:?}"),
                }
            });
            assert_timed_out(
                &send(Command::Status, Some(&path), Duration::from_millis(300)).unwrap_err(),
            );
        });
    }

    #[test]
    fn write_respects_the_deadline_when_the_peer_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = test_path(dir.path());
        let listener = listen(&path);
        let setup = Deadline::new(Duration::from_secs(3));
        let mut client = setup.retry(|| connect_now(&path)).unwrap();
        let server = setup.retry(|| listener.accept()).unwrap();
        std::thread::scope(|scope| {
            let (finished, wait) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let _server = server;
                // Release the client even if a regression makes it block in write.
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
            });
            let data = vec![0; 8 * 1024 * 1024];
            let deadline = Deadline::new(Duration::from_millis(100));
            let error = write_request(&mut client, &data, &deadline).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
            finished.send(()).unwrap();
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_timed_out_client_does_not_connect_when_a_pipe_instance_becomes_free() {
        let dir = tempfile::tempdir().unwrap();
        let path = test_path(dir.path());
        let listener = listen(&path);
        // The listener has one available instance until it accepts this connection.
        let _holder = connect_now(&path).unwrap();
        assert_timed_out(
            &send(Command::Stop, Some(&path), Duration::from_millis(100)).unwrap_err(),
        );
        let _accepted = listener.accept().unwrap();
        let error = Deadline::new(Duration::from_millis(200))
            .retry(|| listener.accept())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_timed_out_client_does_not_connect_when_a_unix_accept_queue_has_room() {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::{UnixListener, UnixStream};

        let dir = tempfile::tempdir().unwrap();
        let path = test_path(dir.path());
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        // SAFETY: this live listening socket is ours. A backlog of zero queues one client on Linux.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let _holder = UnixStream::connect(&path).unwrap();
        assert_timed_out(
            &send(Command::Stop, Some(&path), Duration::from_millis(100)).unwrap_err(),
        );
        let _accepted = listener.accept().unwrap();
        let error = Deadline::new(Duration::from_millis(200))
            .retry(|| listener.accept())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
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
