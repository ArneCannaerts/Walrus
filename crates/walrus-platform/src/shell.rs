//! Small shell services: single-instance guard, opening folders, the
//! current Windows wallpaper, standard per-user folders.

use crate::{PlatformError, Result, wide};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETDESKWALLPAPER, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{GUID, PCWSTR, w};

/// Holds a named mutex for as long as it lives. A second process asking for
/// the same name gets `None` from [`SingleInstance::acquire`].
#[derive(Debug)]
pub struct SingleInstance(HANDLE);

// SAFETY: a mutex handle is a plain kernel handle; we only close it.
unsafe impl Send for SingleInstance {}

impl SingleInstance {
    /// Returns `Ok(None)` when another process already holds `name`.
    /// The name is per session (`Local\`), so other users can run their own copy.
    pub fn acquire(name: &str) -> Result<Option<Self>> {
        let full = wide(&format!("Local\\{name}"));
        // SAFETY: creating (or opening) a named mutex; the handle is owned by the guard.
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(full.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Lets a GUI-subsystem process print to the console it was started from
/// (for command-line options such as `--list-monitors`). Does nothing when
/// there is no such console.
pub fn attach_parent_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: attaching to the parent's console, if it has one.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Asks a running Walrus host (in this session) to exit cleanly. Returns
/// false when none is running.
pub fn request_quit() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    // SAFETY: finding our own window class and posting it a message.
    unsafe {
        match FindWindowW(crate::service::MESSAGE_CLASS, PCWSTR::null()) {
            Ok(hwnd) => PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default()).is_ok(),
            Err(_) => false,
        }
    }
}

/// Opens `path` (a folder or a file) with its default handler.
pub fn open(path: &Path) -> Result<()> {
    let target = wide(&path.to_string_lossy());
    // SAFETY: null-terminated strings that outlive the call.
    let r = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // ShellExecute returns a value > 32 on success.
    if r.0 as isize > 32 { Ok(()) } else { Err(PlatformError::Win32("ShellExecuteW", r.0 as u32)) }
}

/// The image Windows itself shows as the desktop wallpaper, if any.
pub fn current_wallpaper() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    // SAFETY: the buffer length is passed in characters, as the API expects.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let path = crate::wide_to_string(&buf);
    (!path.is_empty()).then(|| PathBuf::from(path)).filter(|p| p.is_file())
}

/// `%APPDATA%` (roaming): settings that follow the user.
pub fn roaming_app_data() -> Result<PathBuf> {
    known_folder(&FOLDERID_RoamingAppData)
}

/// `%LOCALAPPDATA%`: caches and logs that stay on this machine.
pub fn local_app_data() -> Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

fn known_folder(id: &GUID) -> Result<PathBuf> {
    // SAFETY: the returned string is freed with CoTaskMemFree after copying.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let path = p.to_string().map_err(|_| PlatformError::Win32("SHGetKnownFolderPath", 0));
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        Ok(PathBuf::from(path?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_is_exclusive() {
        let name = format!("WalrusTest.{}", std::process::id());
        let first = SingleInstance::acquire(&name).unwrap();
        assert!(first.is_some());
        // Same process, same name: the mutex already exists.
        assert!(SingleInstance::acquire(&name).unwrap().is_none());
        drop(first);
        assert!(SingleInstance::acquire(&name).unwrap().is_some());
    }

    #[test]
    fn known_folders_exist() {
        assert!(roaming_app_data().unwrap().is_dir());
        assert!(local_app_data().unwrap().is_dir());
    }
}
