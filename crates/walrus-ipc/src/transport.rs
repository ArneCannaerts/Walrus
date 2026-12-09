//! The named pipe: a client that asks one thing at a time, and a server
//! thread that answers through a handler.

use crate::{IpcError, PROTOCOL, Request, Response, read_frame, write_frame};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use walrus_platform::pipe;

/// The pipe's name for the signed-in user.
pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).collect();
    format!("Walrus.Host.{user}")
}

/// Asks the host things. Cheap to make; every call opens its own connection,
/// so a host that restarts between two calls is no problem.
#[derive(Clone, Debug)]
pub struct Client {
    name: String,
    timeout: Duration,
}

impl Default for Client {
    fn default() -> Self {
        Self { name: pipe_name(), timeout: Duration::from_secs(5) }
    }
}

impl Client {
    /// For a pipe of another name (tests).
    pub fn with_name(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sends `request` and waits for the answer. The exchange runs on a
    /// thread of its own, so a host that is stuck costs a thread, not a
    /// frozen window.
    pub fn call(&self, request: Request) -> Result<Response, IpcError> {
        let (name, timeout) = (self.name.clone(), self.timeout);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("walrus-ipc-call".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let _ = tx.send(exchange(&name, timeout, &request));
            })
            .map_err(IpcError::Io)?;
        match rx.recv_timeout(self.timeout + Duration::from_millis(500)) {
            Ok(result) => result,
            Err(_) => Err(IpcError::Timeout),
        }
    }

    /// Like [`call`](Self::call), turning `Error` answers into errors.
    pub fn request(&self, request: Request) -> Result<Response, IpcError> {
        match self.call(request)? {
            Response::Error(message) => Err(IpcError::Host(message)),
            other => Ok(other),
        }
    }

    pub fn status(&self) -> Result<crate::Status, IpcError> {
        match self.request(Request::Status)? {
            Response::Status(s) => Ok(*s),
            other => Err(IpcError::Protocol(format!("unexpected answer {other:?}"))),
        }
    }

    pub fn reload(&self) -> Result<(), IpcError> {
        self.request(Request::Reload).map(drop)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), IpcError> {
        self.request(Request::SetPaused(paused)).map(drop)
    }

    pub fn quit(&self) -> Result<(), IpcError> {
        self.request(Request::Quit).map(drop)
    }
}

fn exchange(name: &str, timeout: Duration, request: &Request) -> Result<Response, IpcError> {
    let mut pipe = pipe::connect(name, timeout)
        .map_err(|e| if e.kind() == io::ErrorKind::NotFound { IpcError::NotRunning } else { IpcError::Io(e) })?;
    write_frame(&mut pipe, request)?;
    read_frame(&mut pipe)
}

/// The host's end: a thread that serves one client after another and calls
/// the handler for each request.
#[derive(Debug)]
pub struct Server {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Serves the user's pipe. Fails if another host already does.
    pub fn start(handler: impl Fn(Request) -> Response + Send + 'static) -> io::Result<Server> {
        Self::start_named(&pipe_name(), handler)
    }

    pub fn start_named(name: &str, handler: impl Fn(Request) -> Response + Send + 'static) -> io::Result<Server> {
        let mut listener = pipe::Listener::bind(name)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new().name("walrus-ipc".into()).stack_size(256 * 1024).spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let mut connection = match listener.accept() {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!("ipc: could not accept a client: {e}");
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                };
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                let answer = match read_frame::<Request>(&mut connection) {
                    Ok(request) => handler(request),
                    Err(IpcError::Protocol(message)) => Response::Error(message),
                    // The client left or never spoke; nothing to answer.
                    Err(_) => continue,
                };
                if let Err(e) = write_frame(&mut connection, &answer) {
                    tracing::debug!("ipc: the client left before the answer: {e}");
                }
            }
        })?;
        Ok(Server { name: name.to_owned(), stop, thread: Some(thread) })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // The thread waits in `accept`; a visit wakes it up to see the flag.
        let _ = pipe::connect(&self.name, Duration::from_millis(200));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const _: () = assert!(PROTOCOL > 0);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn name(tag: &str) -> String {
        format!("Walrus.Test.ipc.{tag}.{}", std::process::id())
    }

    #[test]
    fn a_client_gets_answers_and_the_host_can_restart() {
        let name = name("answers");
        let client = Client::with_name(&name).with_timeout(Duration::from_secs(2));
        assert!(matches!(client.status(), Err(IpcError::NotRunning)), "nobody serves yet");

        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let server = Server::start_named(&name, move |request| {
            log.lock().unwrap().push(request.clone());
            match request {
                Request::Status => Response::Error("not today".into()),
                Request::Quit => Response::Error("no".into()),
                _ => Response::Done,
            }
        })
        .unwrap();
        client.reload().unwrap();
        client.set_paused(true).unwrap();
        assert!(matches!(client.status(), Err(IpcError::Host(m)) if m == "not today"));
        assert!(matches!(client.quit(), Err(IpcError::Host(_))));
        assert_eq!(*seen.lock().unwrap(), vec![Request::Reload, Request::SetPaused(true), Request::Status, Request::Quit]);

        // The host goes away and a new one starts: the same client works again.
        drop(server);
        assert!(matches!(client.reload(), Err(IpcError::NotRunning)));
        let _server = Server::start_named(&name, |_| Response::Done).unwrap();
        client.reload().unwrap();
    }

    #[test]
    fn two_hosts_cannot_serve_one_pipe() {
        let name = name("twice");
        let _first = Server::start_named(&name, |_| Response::Done).unwrap();
        assert_eq!(Server::start_named(&name, |_| Response::Done).unwrap_err().kind(), io::ErrorKind::AddrInUse);
    }

    #[test]
    fn a_client_that_talks_nonsense_gets_an_error_and_the_server_carries_on() {
        use std::io::Write;
        let name = name("nonsense");
        let _server = Server::start_named(&name, |_| Response::Done).unwrap();
        // Wrong protocol number.
        let mut raw = pipe::connect(&name, Duration::from_secs(2)).unwrap();
        raw.write_all(&[1, 0, 0, 0, 99, 0, 0, 0, 0]).unwrap();
        match read_frame::<Response>(&mut raw).unwrap() {
            Response::Error(m) => assert!(m.contains("different versions"), "{m}"),
            other => panic!("{other:?}"),
        }
        drop(raw);
        // A client that connects and leaves.
        drop(pipe::connect(&name, Duration::from_secs(2)).unwrap());
        Client::with_name(&name).reload().unwrap();
    }
}
