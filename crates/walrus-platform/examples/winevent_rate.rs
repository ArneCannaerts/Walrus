//! Diagnostic: counts the out-of-context WinEvents the platform thread
//! subscribes to, by event and object id, for a few seconds. Shows which
//! events cost wakeups on a busy desktop.

use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    static COUNTS: RefCell<HashMap<(u32, i32, bool), u32>> = RefCell::new(HashMap::new());
}

unsafe extern "system" fn proc_(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    // SAFETY: plain query on the given handle.
    let top = !hwnd.is_invalid() && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
    COUNTS.with(|c| *c.borrow_mut().entry((event, id_object, top)).or_default() += 1);
}

fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    // SAFETY: hooks and message loop on this thread; unhooked at the end.
    unsafe {
        // With `fg` as argument: LOCATIONCHANGE only for the foreground window's thread.
        let fg_only = std::env::args().nth(2).as_deref() == Some("fg");
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        println!("foreground thread {tid} process {pid}, thread filter: {fg_only}");
        let hooks: Vec<_> = ranges
            .iter()
            .map(|&(a, b)| {
                let (p, t) = if fg_only && a == EVENT_OBJECT_LOCATIONCHANGE { (pid, tid) } else { (0, 0) };
                SetWinEventHook(a, b, None, Some(proc_), p, t, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
            })
            .collect();
        let _ = SetTimer(None, 1, (secs * 1000) as u32, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER {
                break;
            }
            DispatchMessageW(&msg);
        }
        for h in hooks {
            let _ = UnhookWinEvent(h);
        }
    }
    let mut v: Vec<_> = COUNTS.with(|c| c.borrow().clone()).into_iter().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1));
    let total: u32 = v.iter().map(|x| x.1).sum();
    println!("{total} events in {secs} s ({:.1}/s)", total as f64 / secs as f64);
    for ((event, obj, top), n) in v.iter().take(15) {
        println!("  {n:6}  event 0x{event:04X}  object {obj:>3}  top-level window: {top}");
    }
}
