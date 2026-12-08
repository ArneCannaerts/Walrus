//! Precise, zero-CPU waiting for the render thread.
//!
//! The scheduler sleeps until the earliest output deadline *or* until another
//! thread wakes it. Channel timeouts on Windows round to the system timer
//! interval (often 15.6 ms), which is too coarse for 60 fps video. A
//! high-resolution waitable timer plus an auto-reset event gives sub-millisecond
//! wakeups without raising the global timer resolution.

use std::sync::Arc;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::*;
use windows::core::PCWSTR;

#[derive(Debug)]
struct Handles {
    event: HANDLE,
    timer: HANDLE,
}

// SAFETY: kernel event and timer handles may be used from any thread.
unsafe impl Send for Handles {}
// SAFETY: as above; all operations on them are thread-safe kernel calls.
unsafe impl Sync for Handles {}

impl Drop for Handles {
    fn drop(&mut self) {
        // SAFETY: handles were created by us and are closed exactly once.
        unsafe {
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.timer);
        }
    }
}

/// The sleeping side. Cloneable [`Wake`] handles wake it from other threads.
#[derive(Debug)]
pub struct Waiter {
    handles: Arc<Handles>,
}

/// Wakes a [`Waiter`]. Cheap to clone and send between threads.
#[derive(Clone, Debug)]
pub struct Wake {
    handles: Arc<Handles>,
}

/// Why [`Waiter::wait_until`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeReason {
    Woken,
    Deadline,
}

impl Wake {
    pub fn wake(&self) {
        // SAFETY: valid event handle owned by `Handles`.
        unsafe {
            let _ = SetEvent(self.handles.event);
        }
    }
}

impl Waiter {
    pub fn new() -> crate::Result<Self> {
        // SAFETY: creating unnamed kernel objects; handles are owned by `Handles`.
        unsafe {
            let event = CreateEventW(None, false, false, PCWSTR::null())?;
            let timer = match CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0) {
                Ok(t) => t,
                // Windows before 1803: fall back to a normal waitable timer.
                Err(_) => CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0)?,
            };
            Ok(Self { handles: Arc::new(Handles { event, timer }) })
        }
    }

    pub fn waker(&self) -> Wake {
        Wake { handles: self.handles.clone() }
    }

    /// Sleeps until `deadline` (or forever when `None`) or until woken.
    pub fn wait_until(&self, deadline: Option<Instant>) -> WakeReason {
        let handles = [self.handles.event, self.handles.timer];
        // SAFETY: valid handles; due time is a relative interval in 100 ns units.
        unsafe {
            match deadline {
                None => {
                    let r = WaitForSingleObject(self.handles.event, INFINITE);
                    debug_assert_eq!(r, WAIT_OBJECT_0);
                    WakeReason::Woken
                }
                Some(d) => {
                    let now = Instant::now();
                    if d <= now {
                        // Still consume a pending wake so it is not lost.
                        return if WaitForSingleObject(self.handles.event, 0) == WAIT_OBJECT_0 {
                            WakeReason::Woken
                        } else {
                            WakeReason::Deadline
                        };
                    }
                    let due = -(((d - now).as_nanos() / 100).max(1) as i64);
                    if SetWaitableTimerEx(self.handles.timer, &due, 0, None, None, None, 0).is_err() {
                        // Should not happen; degrade to a millisecond wait.
                        let ms = (d - now).as_millis().max(1) as u32;
                        return if WaitForSingleObject(self.handles.event, ms) == WAIT_OBJECT_0 {
                            WakeReason::Woken
                        } else {
                            WakeReason::Deadline
                        };
                    }
                    let r = WaitForMultipleObjects(&handles, false, INFINITE);
                    if r == WAIT_OBJECT_0 {
                        let _ = CancelWaitableTimer(self.handles.timer);
                        WakeReason::Woken
                    } else {
                        WakeReason::Deadline
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn deadline_is_reasonably_precise() {
        let w = Waiter::new().unwrap();
        for _ in 0..5 {
            let start = Instant::now();
            let r = w.wait_until(Some(start + Duration::from_millis(4)));
            let el = start.elapsed();
            assert_eq!(r, WakeReason::Deadline);
            assert!(el >= Duration::from_millis(4), "woke early: {el:?}");
            assert!(el < Duration::from_millis(12), "woke late: {el:?}");
        }
    }

    #[test]
    fn wake_from_other_thread() {
        let w = Waiter::new().unwrap();
        let k = w.waker();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            k.wake();
        });
        let r = w.wait_until(Some(Instant::now() + Duration::from_secs(5)));
        assert_eq!(r, WakeReason::Woken);
        t.join().unwrap();
    }

    #[test]
    fn wake_before_wait_is_not_lost() {
        let w = Waiter::new().unwrap();
        w.waker().wake();
        assert_eq!(w.wait_until(None), WakeReason::Woken);
    }
}
