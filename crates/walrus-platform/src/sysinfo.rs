//! Cheap system readings for widgets: processor time, memory, network
//! counters, uptime. Each call is a single system call (the network one
//! reads the adapter table), so sampling once a second costs nothing
//! measurable.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

/// Processor time since boot, in 100 ns units, summed over all processors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    /// Time spent idle.
    pub idle: u64,
    /// Idle plus busy time.
    pub total: u64,
}

impl CpuTimes {
    /// Load between two readings, 0 to 100. `None` if no time has passed.
    pub fn load_since(self, earlier: CpuTimes) -> Option<f64> {
        let total = self.total.checked_sub(earlier.total)?;
        let idle = self.idle.checked_sub(earlier.idle)?;
        (total > 0).then(|| (100.0 * (1.0 - idle as f64 / total as f64)).clamp(0.0, 100.0))
    }
}

fn ticks(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Reads the processor times.
pub fn cpu_times() -> Option<CpuTimes> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: three valid out-pointers to local FILETIMEs.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    // Kernel time includes idle time.
    Some(CpuTimes { idle: ticks(idle), total: ticks(kernel) + ticks(user) })
}

/// Physical memory in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

pub fn memory() -> Option<Memory> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `status` has its length set, as the call requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(Memory { total: status.ullTotalPhys, available: status.ullAvailPhys })
}

/// Private bytes of this process (what it has committed for itself, without
/// shared libraries): the figure the memory budget is about.
pub fn process_private_bytes() -> Option<u64> {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: the structure is the one the call fills in, with its size set.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), counters.cb) }.ok()?;
    Some(counters.PrivateUsage as u64)
}

/// Bytes received and sent since boot, summed over the physical adapters
/// that are connected (virtual adapters, VPNs and loopback would count the
/// same traffic twice).
pub fn network_bytes() -> Option<(u64, u64)> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: the call allocates a table and stores its address in `table`.
    if unsafe { GetIfTable2(&mut table) }.is_err() || table.is_null() {
        return None;
    }
    // SAFETY: on success `table` points to `NumEntries` rows, valid until freed below.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let (mut rx, mut tx) = (0u64, 0u64);
    for row in rows {
        // The first bit of the flags is "hardware interface".
        let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
        if hardware && row.OperStatus == IfOperStatusUp {
            rx += row.InOctets;
            tx += row.OutOctets;
        }
    }
    // SAFETY: `table` came from GetIfTable2 and is not used afterwards.
    unsafe { FreeMibTable(table.cast()) };
    Some((rx, tx))
}

/// Milliseconds since Windows started.
pub fn uptime_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_are_plausible() {
        let a = cpu_times().expect("cpu times");
        assert!(a.total > 0 && a.idle <= a.total);
        let burn = std::time::Instant::now();
        while burn.elapsed().as_millis() < 60 {
            std::hint::black_box(0u64.wrapping_add(1));
        }
        let b = cpu_times().unwrap();
        let load = b.load_since(a).expect("time has passed");
        assert!((0.0..=100.0).contains(&load), "{load}");
        assert_eq!(a.load_since(a), None, "no time passed");

        let m = memory().expect("memory");
        assert!(m.total > 1 << 30 && m.available <= m.total, "{m:?}");
        assert!(uptime_ms() > 1000);
        let (rx, tx) = network_bytes().expect("adapter table");
        assert!(rx >= tx / 1_000_000 || tx >= rx / 1_000_000, "{rx} {tx}");
    }

    #[test]
    fn load_is_the_busy_share_of_the_elapsed_time() {
        let a = CpuTimes { idle: 100, total: 200 };
        let b = CpuTimes { idle: 150, total: 300 };
        assert_eq!(b.load_since(a), Some(50.0));
        assert_eq!(CpuTimes { idle: 100, total: 300 }.load_since(a), Some(100.0));
    }
}
