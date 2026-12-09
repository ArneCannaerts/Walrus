//! A named pipe between two programs of the same user (the host and the
//! studio).
//!
//! The server side makes a pipe that only the user who runs it can open, and
//! turns away other machines. One client is served at a time. A client is an
//! ordinary [`File`] opened on the pipe's path, so nothing but the server
//! needs the Windows API.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

/// The path of the pipe called `name`.
pub fn path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// Opens the pipe called `name`, waiting up to `timeout` while the server is
/// busy with another client. Fails with `NotFound` when nobody serves it.
pub fn connect(name: &str, timeout: Duration) -> io::Result<File> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let path = path(name);
    let start = Instant::now();
    loop {
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => return Ok(file),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

/// A client being served. Dropping it hangs up (after the client has read
/// everything that was written).
#[derive(Debug)]
pub struct Connection {
    file: File,
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let handle = HANDLE(self.file.as_raw_handle());
        // SAFETY: the handle is a pipe this struct owns; flushing waits for
        // the client to read what was written, and only then is it cut off.
        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = DisconnectNamedPipe(handle);
        }
    }
}

/// The server end: hands out one [`Connection`] per client.
#[derive(Debug)]
pub struct Listener {
    name: Vec<u16>,
    /// The instance the next client will connect to; always made ahead, so
    /// a client never finds the pipe missing between two others.
    next: Option<File>,
    sddl: Vec<u16>,
}

impl Listener {
    /// Claims `name`. Fails if another process already serves it.
    pub fn bind(name: &str) -> io::Result<Listener> {
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let mut listener = Listener { name: wide(&path(name)), next: None, sddl: wide(&current_user_only()?) };
        listener.next = Some(listener.instance(true)?);
        Ok(listener)
    }

    fn instance(&self, first: bool) -> io::Result<File> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a null-terminated SDDL string; the descriptor it allocates is freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(self.sddl.as_ptr()), SDDL_REVISION_1, &mut descriptor, None)
                .map_err(io::Error::other)?;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let open_mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { Default::default() };
        // SAFETY: the name and attributes outlive the call; the handle is owned by the File made from it.
        let made = unsafe {
            CreateNamedPipeW(
                PCWSTR(self.name.as_ptr()),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                Some(&attributes),
            )
        };
        // SAFETY: allocated by the call above.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
        if made.is_invalid() {
            let e = io::Error::last_os_error();
            // Another server holds the first instance: access denied or busy.
            return Err(if first && matches!(e.raw_os_error(), Some(5 | 231)) { io::Error::new(io::ErrorKind::AddrInUse, e) } else { e });
        }
        // SAFETY: a valid pipe handle that nothing else owns.
        Ok(unsafe { File::from_raw_handle(made.0 as RawHandle) })
    }

    /// Waits for a client.
    pub fn accept(&mut self) -> io::Result<Connection> {
        let file = match self.next.take() {
            Some(f) => f,
            None => self.instance(false)?,
        };
        // SAFETY: a pipe handle this struct owns, in blocking mode.
        let connected = unsafe { ConnectNamedPipe(HANDLE(file.as_raw_handle()), None) };
        // A client that connected and left before we got here is no error:
        // it is a connection whose reads fail, which the caller handles.
        if let Err(e) = connected
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            && e.code() != ERROR_NO_DATA.to_hresult()
        {
            return Err(io::Error::other(e));
        }
        self.next = self.instance(false).ok();
        Ok(Connection { file })
    }
}

/// An SDDL string that gives the pipe to the user running this process only.
fn current_user_only() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: querying this process's own token; the handle is closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(io::Error::other)? };
    let mut buffer = vec![0u64; 64]; // 512 bytes, aligned for TOKEN_USER
    let mut length = 0u32;
    // SAFETY: the buffer is as long as the call is told; the SID it points
    // to lives inside the buffer.
    let sid = unsafe {
        let r = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), (buffer.len() * 8) as u32, &mut length);
        let _ = CloseHandle(token);
        r.map_err(io::Error::other)?;
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).map_err(io::Error::other)?;
        let sid = text.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid?
    };
    // Protected DACL: full access for this user, nobody else.
    Ok(format!("D:P(A;;GA;;;{sid})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(tag: &str) -> String {
        format!("Walrus.Test.{tag}.{}", std::process::id())
    }

    #[test]
    fn a_client_talks_to_the_server_one_after_another() {
        let name = unique("echo");
        let mut listener = Listener::bind(&name).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let mut conn = listener.accept().unwrap();
                let mut buf = [0u8; 5];
                conn.read_exact(&mut buf).unwrap();
                conn.write_all(&buf.map(|b| b.to_ascii_uppercase())).unwrap();
            }
        });
        for word in [b"hello", b"world", b"again"] {
            let mut client = connect(&name, Duration::from_secs(2)).unwrap();
            client.write_all(word).unwrap();
            let mut reply = [0u8; 5];
            client.read_exact(&mut reply).unwrap();
            assert_eq!(&reply, &word.map(|b| b.to_ascii_uppercase()));
        }
        server.join().unwrap();
    }

    #[test]
    fn only_one_server_can_hold_a_name_and_a_missing_one_is_not_found() {
        let name = unique("single");
        let _first = Listener::bind(&name).unwrap();
        assert_eq!(Listener::bind(&name).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        let e = connect(&unique("nobody"), Duration::from_millis(50)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
    }

    #[test]
    fn a_client_that_hangs_up_does_not_stop_the_server() {
        let name = unique("hangup");
        let mut listener = Listener::bind(&name).unwrap();
        let server = std::thread::spawn(move || {
            let mut first = listener.accept().unwrap();
            let mut buf = [0u8; 4];
            assert!(first.read_exact(&mut buf).is_err(), "the first client left without saying anything");
            drop(first);
            let mut second = listener.accept().unwrap();
            second.read_exact(&mut buf).unwrap();
            buf
        });
        drop(connect(&name, Duration::from_secs(2)).unwrap());
        let mut client = connect(&name, Duration::from_secs(2)).unwrap();
        client.write_all(b"ping").unwrap();
        assert_eq!(&server.join().unwrap(), b"ping");
    }
}
