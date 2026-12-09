//! The studio's line to the host: a thread that asks for its status every
//! couple of seconds while the window is open, and runs commands.

use crossbeam_channel::{Receiver, Sender};
use std::time::Duration;
use walrus_ipc::{Client, IpcError, Status};

#[derive(Clone, Debug)]
pub enum HostState {
    Unknown,
    NotRunning,
    Running(Box<Status>),
    /// The host is there but something went wrong talking to it.
    Trouble(String),
}

#[derive(Debug)]
pub enum Command {
    /// Read the settings again.
    Reload,
    SetPaused(bool),
    Quit,
    /// Start the host program that sits next to the studio.
    Start,
    /// Ask now instead of at the next tick.
    Refresh,
}

#[derive(Debug)]
pub enum Event {
    State(HostState),
    /// What a command did, for a message in the window.
    Outcome(Result<String, String>),
}

#[derive(Debug)]
pub struct HostLink {
    commands: Sender<Command>,
    events: Receiver<Event>,
}

impl HostLink {
    pub fn start(repaint: impl Fn() + Send + 'static) -> HostLink {
        let (commands, command_rx) = crossbeam_channel::unbounded();
        let (event_tx, events) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("walrus-host-link".into())
            .spawn(move || run(&command_rx, &event_tx, &repaint))
            .expect("start the host link thread");
        HostLink { commands, events }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

fn state_of(client: &Client) -> HostState {
    match client.status() {
        Ok(status) => HostState::Running(Box::new(status)),
        Err(IpcError::NotRunning) => HostState::NotRunning,
        Err(e) => HostState::Trouble(e.to_string()),
    }
}

fn run(commands: &Receiver<Command>, events: &Sender<Event>, repaint: &dyn Fn()) {
    let client = Client::default();
    let mut last: Option<String> = None;
    let publish = |state: HostState, last: &mut Option<String>| {
        // Repaint only when something shows differently; the private-bytes
        // figure moves all the time, so it does not count.
        let shown = match &state {
            HostState::Running(s) => {
                let mut s = (**s).clone();
                s.private_bytes /= 8 * 1024 * 1024;
                format!("{s:?}")
            }
            other => format!("{other:?}"),
        };
        if last.as_ref() != Some(&shown) {
            *last = Some(shown);
            let _ = events.send(Event::State(state));
            repaint();
        }
    };
    publish(state_of(&client), &mut last);
    loop {
        let command = commands.recv_timeout(Duration::from_secs(2));
        let outcome = match command {
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) | Ok(Command::Refresh) => None,
            Ok(Command::Reload) => Some(client.reload().map(|()| "Settings applied.".to_owned()).map_err(|e| e.to_string())),
            Ok(Command::SetPaused(p)) => Some(
                client
                    .set_paused(p)
                    .map(|()| if p { "Wallpapers paused." } else { "Wallpapers resumed." }.to_owned())
                    .map_err(|e| e.to_string()),
            ),
            Ok(Command::Quit) => Some(client.quit().map(|()| "The host is closing.".to_owned()).map_err(|e| e.to_string())),
            Ok(Command::Start) => Some(start_host().map(|()| "Starting the host.".to_owned())),
        };
        if let Some(o) = outcome {
            let _ = events.send(Event::Outcome(o));
            repaint();
            std::thread::sleep(Duration::from_millis(400));
        }
        publish(state_of(&client), &mut last);
    }
}

/// The host program next to this one.
pub fn host_exe() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let host = exe.with_file_name("walrus-host.exe");
    host.is_file().then_some(host)
}

fn start_host() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let exe = host_exe().ok_or("walrus-host.exe was not found next to the studio")?;
    std::process::Command::new(exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start the host: {e}"))
}
