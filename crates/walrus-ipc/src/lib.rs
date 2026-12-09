//! The studio asks the host what it is doing and tells it what to do.
//!
//! Settings do not travel over the pipe: the studio edits the settings file
//! and asks the host to read it again. That keeps the file the one source of
//! truth, so a host that restarts (or is not running yet) loses nothing. The
//! pipe carries only questions and nudges:
//!
//! * [`Request::Status`]: monitors, what each shows, whether the host is paused;
//! * [`Request::Reload`]: read the settings (and profiles) again;
//! * [`Request::SetPaused`] and [`Request::Quit`], like the tray menu.
//!
//! One request per connection: connect, send, read the answer, hang up. A
//! frame is a little-endian length, the protocol version and a postcard body.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use walrus_core::MonitorInfo;

#[cfg(windows)]
mod transport;
#[cfg(windows)]
pub use transport::{Client, Server, pipe_name};

/// Bumped when a message changes shape. Host and studio come from one
/// install, so they match; the check turns a stale pairing into a clear
/// message instead of garbage.
pub const PROTOCOL: u32 = 1;

/// Largest frame accepted (a status with many monitors is a few kilobytes).
const MAX_FRAME: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Status,
    /// Read the settings file and the profiles again.
    Reload,
    SetPaused(bool),
    /// Shut the host down.
    Quit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Status(Box<Status>),
    Done,
    Error(String),
}

/// What the host is doing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub host_version: String,
    pub pid: u32,
    /// The settings file (the profile in use, if any, was read from `profiles\` next to it).
    pub config_file: PathBuf,
    /// The profile in use, if the connected monitors called for one.
    pub profile: Option<String>,
    /// Why the last reload failed, if it did (the host keeps its previous settings).
    pub config_error: Option<String>,
    /// Paused from the tray or the studio.
    pub paused: bool,
    /// Paused for the displays, the lock screen or the battery rules.
    pub held_back: Option<String>,
    pub monitors: Vec<MonitorStatus>,
    /// Private memory of the host process.
    pub private_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorStatus {
    pub monitor: MonitorInfo,
    /// What it shows, in words ("Scene aurora", "Image sky.jpg", "Windows wallpaper").
    pub showing: String,
    /// The group it belongs to, if any.
    pub group: Option<String>,
    /// A window covers it, so animation is paused there.
    pub covered: bool,
    /// What it shows moves or changes by itself.
    pub animated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// Nobody serves the pipe: the host is not running.
    #[error("the Walrus host is not running")]
    NotRunning,
    #[error("the Walrus host did not answer in time")]
    Timeout,
    #[error("{0}")]
    Protocol(String),
    #[error("could not talk to the Walrus host: {0}")]
    Io(#[from] io::Error),
    /// The host understood and refused.
    #[error("{0}")]
    Host(String),
}

/// Writes `message` as one frame.
pub fn write_frame<T: Serialize>(out: &mut impl Write, message: &T) -> Result<(), IpcError> {
    let body = postcard::to_stdvec(message).map_err(|e| IpcError::Protocol(e.to_string()))?;
    if body.len() > MAX_FRAME {
        return Err(IpcError::Protocol("message too large".into()));
    }
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&PROTOCOL.to_le_bytes());
    frame.extend_from_slice(&body);
    out.write_all(&frame)?;
    out.flush()?;
    Ok(())
}

/// Reads one frame.
pub fn read_frame<T: for<'de> Deserialize<'de>>(input: &mut impl Read) -> Result<T, IpcError> {
    let mut header = [0u8; 8];
    input.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let protocol = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if protocol != PROTOCOL {
        return Err(IpcError::Protocol(format!(
            "the other side speaks protocol {protocol}, this one {PROTOCOL}: Walrus Studio and the host come from different versions"
        )));
    }
    if len > MAX_FRAME {
        return Err(IpcError::Protocol(format!("a frame of {len} bytes is too large")));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    postcard::from_bytes(&body).map_err(|e| IpcError::Protocol(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::{MonitorId, RectI, Rotation};

    fn status() -> Status {
        let monitor = MonitorInfo {
            id: MonitorId { manufacturer: "IVM".into(), product: 0x5641, connector: 4, device_path: r"\\?\DISPLAY#IVM#4".into() },
            name: "PL2230HS".into(),
            gdi_name: r"\\.\DISPLAY1".into(),
            desktop_rect: RectI { x: 0, y: 0, width: 1920, height: 1080 },
            work_rect: RectI { x: 0, y: 0, width: 1920, height: 1040 },
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: Some(glam::Vec2::new(477.0, 268.0)),
            primary: true,
        };
        Status {
            host_version: "0.1.0".into(),
            pid: 42,
            config_file: PathBuf::from(r"C:\Users\x\AppData\Roaming\Walrus\settings.toml"),
            profile: Some("Docked".into()),
            config_error: None,
            paused: false,
            held_back: Some("the displays are off".into()),
            monitors: vec![MonitorStatus { monitor, showing: "Scene aurora".into(), group: None, covered: false, animated: true }],
            private_bytes: 170_000_000,
        }
    }

    #[test]
    fn messages_round_trip_through_frames() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Response::Status(Box::new(status()))).unwrap();
        write_frame(&mut wire, &Request::SetPaused(true)).unwrap();
        let mut input = wire.as_slice();
        assert_eq!(read_frame::<Response>(&mut input).unwrap(), Response::Status(Box::new(status())));
        assert_eq!(read_frame::<Request>(&mut input).unwrap(), Request::SetPaused(true));
        assert!(input.is_empty());
    }

    #[test]
    fn a_stale_peer_or_a_corrupt_frame_is_reported_not_trusted() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Request::Reload).unwrap();
        // Another protocol version.
        let mut other = wire.clone();
        other[4..8].copy_from_slice(&(PROTOCOL + 1).to_le_bytes());
        let e = read_frame::<Request>(&mut other.as_slice()).unwrap_err();
        assert!(e.to_string().contains("different versions"), "{e}");
        // A huge length.
        let mut huge = wire.clone();
        huge[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_frame::<Request>(&mut huge.as_slice()).unwrap_err().to_string().contains("too large"));
        // Garbage that is not a request, and a frame cut short.
        let mut garbage = wire.clone();
        garbage[8] = 0xff;
        assert!(matches!(read_frame::<Request>(&mut garbage.as_slice()), Err(IpcError::Protocol(_))));
        assert!(matches!(read_frame::<Request>(&mut &wire[..wire.len() - 1]), Err(IpcError::Io(_))));
    }
}
