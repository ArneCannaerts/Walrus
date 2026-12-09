//! A minimal blocking HTTPS GET on WinHTTP: the system's TLS stack, proxy
//! settings and certificate store, with nothing added to the binary and
//! nothing loaded until the first request.

use crate::wide;
use std::time::Duration;
use windows::Win32::Networking::WinHttp::*;
use windows::core::PCWSTR;

/// Why a request failed.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("not an https URL: {0}")]
    BadUrl(String),
    #[error("request failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("the server answered {0}")]
    Status(u32),
    #[error("the response is larger than {0} bytes")]
    TooLarge(usize),
}

/// Closes a WinHTTP handle when dropped.
struct Handle(*mut std::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a WinHttp* open call and is closed once.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Fetches `https://host/path` and returns the body. Gives up after
/// `timeout` per step (connect, send, receive), and after `limit` bytes.
pub fn get(url: &str, timeout: Duration, limit: usize) -> Result<Vec<u8>, HttpError> {
    let rest = url.strip_prefix("https://").ok_or_else(|| HttpError::BadUrl(url.to_owned()))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains(':') {
        return Err(HttpError::BadUrl(url.to_owned()));
    }
    let (agent, host, path, verb) = (wide("Walrus"), wide(host), wide(path), wide("GET"));
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    // SAFETY: every pointer passed below refers to a NUL-terminated buffer
    // that outlives the call; handles are wrapped so they are closed on every path.
    unsafe {
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        WinHttpSetTimeouts(session.0, ms, ms, ms, ms)?;
        let connection = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if connection.0.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let mut status = 0u32;
        let mut len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut len,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(HttpError::Status(status));
        }

        let mut body = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut read = 0u32;
            WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > limit {
                return Err(HttpError::TooLarge(limit));
            }
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_urls_are_accepted() {
        for bad in ["http://example.com/", "ftp://x/", "https://", "https://host:8080/x", "example.com"] {
            assert!(matches!(get(bad, Duration::from_secs(1), 10), Err(HttpError::BadUrl(_))), "{bad}");
        }
    }

    /// Needs the network: `cargo test -p walrus-platform -- --ignored`.
    #[test]
    #[ignore]
    fn fetches_a_page() {
        let body = get("https://api.open-meteo.com/v1/forecast?latitude=51.05&longitude=3.72&current=temperature_2m", Duration::from_secs(10), 1 << 20)
            .expect("open-meteo answers");
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("temperature_2m"), "{text}");
    }
}
