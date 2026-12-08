use serde::Serialize;
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::System::Performance::*;
use windows::Win32::System::WindowsProgramming::{SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION};
use windows::core::{PCWSTR, w};

#[derive(Debug, Serialize)]
struct Report {
    label: String,
    seconds: f64,
    cpu_percent: f64,
    wakeups_per_s: f64,
    threads: u32,
    private_mb: f64,
    working_set_mb: f64,
    gpu_3d_percent: f64,
    gpu_video_percent: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    top_threads: Vec<ThreadReport>,
}

#[derive(Clone, Debug, Default)]
struct ProcSample {
    cpu_100ns: i64,
    context_switches: u64,
    threads: u32,
    private_bytes: usize,
    working_set: usize,
    /// (thread id, cpu 100ns, context switches)
    per_thread: Vec<(usize, i64, u64)>,
}

#[derive(Debug, Serialize)]
struct ThreadReport {
    tid: usize,
    name: String,
    /// Module and offset the thread started in, e.g. `amdxc64.dll+0x1a2b0`.
    start: String,
    cpu_percent: f64,
    wakeups_per_s: f64,
}

/// Where thread `tid` of process `pid` started: the module containing its
/// Win32 start address, plus the offset. Tells unnamed driver and runtime
/// threads apart.
fn thread_start(pid: u32, tid: usize) -> String {
    use windows::Wdk::System::Threading::{NtQueryInformationThread, ThreadQuerySetWin32StartAddress};
    use windows::Win32::Foundation::{CloseHandle, HMODULE};
    use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW, GetModuleInformation, MODULEINFO};
    use windows::Win32::System::Threading::{
        OpenProcess, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, THREAD_QUERY_INFORMATION,
    };
    // SAFETY: plain queries on handles we open and close here; buffers are
    // sized as the APIs require.
    unsafe {
        let Ok(th) = OpenThread(THREAD_QUERY_INFORMATION, false, tid as u32) else { return String::new() };
        let mut start = 0usize;
        let status = NtQueryInformationThread(
            th,
            ThreadQuerySetWin32StartAddress,
            (&mut start as *mut usize).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(th);
        if status.is_err() || start == 0 {
            return String::new();
        }
        let Ok(ph) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) else { return format!("{start:#x}") };
        let mut modules = vec![HMODULE::default(); 1024];
        let mut needed = 0u32;
        let mut found = format!("{start:#x}");
        if EnumProcessModules(ph, modules.as_mut_ptr(), (modules.len() * size_of::<HMODULE>()) as u32, &mut needed).is_ok() {
            let count = (needed as usize / size_of::<HMODULE>()).min(modules.len());
            for m in &modules[..count] {
                let mut info = MODULEINFO::default();
                if GetModuleInformation(ph, *m, &mut info, size_of::<MODULEINFO>() as u32).is_err() {
                    continue;
                }
                let base = info.lpBaseOfDll as usize;
                if (base..base + info.SizeOfImage as usize).contains(&start) {
                    let mut name = [0u16; 260];
                    let len = GetModuleBaseNameW(ph, Some(*m), &mut name) as usize;
                    found = format!("{}+{:#x}", String::from_utf16_lossy(&name[..len]), start - base);
                    break;
                }
            }
        }
        let _ = CloseHandle(ph);
        found
    }
}

fn thread_name(tid: usize) -> String {
    use windows::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: handle is closed on drop; description buffer is freed with LocalFree.
    unsafe {
        let Ok(h) = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, tid as u32) else { return String::new() };
        let name = GetThreadDescription(h).ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(p.0 as *mut _)));
            s
        });
        let _ = windows::Win32::Foundation::CloseHandle(h);
        name.unwrap_or_default()
    }
}

/// Reads CPU time and per-thread context switches for `pid` from the kernel.
fn sample(pid: u32) -> Option<ProcSample> {
    let mut buf: Vec<u8> = vec![0; 1 << 20];
    loop {
        let mut len = 0u32;
        // SAFETY: buffer and length describe valid writable memory.
        let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), buf.len() as u32, &mut len) };
        if status.0 == 0xC000_0004u32 as i32 {
            buf.resize((len as usize).max(buf.len() * 2), 0);
            continue;
        }
        if status.0 < 0 {
            return None;
        }
        break;
    }
    let mut offset = 0usize;
    loop {
        // SAFETY: the kernel filled `buf` with a chain of entries; offsets come from it.
        let p = unsafe { &*(buf.as_ptr().add(offset) as *const SYSTEM_PROCESS_INFORMATION) };
        if p.UniqueProcessId.0 as usize == pid as usize {
            // Undocumented but stable layout: Reserved1 holds WorkingSetPrivateSize,
            // HardFaultCount, NumberOfThreadsHighWatermark, CycleTime, CreateTime,
            // UserTime, KernelTime.
            let r = &p.Reserved1;
            let user = i64::from_le_bytes(r[32..40].try_into().ok()?);
            let kernel = i64::from_le_bytes(r[40..48].try_into().ok()?);
            let threads_ptr = (p as *const SYSTEM_PROCESS_INFORMATION as usize + size_of::<SYSTEM_PROCESS_INFORMATION>())
                as *const SYSTEM_THREAD_INFORMATION;
            let mut switches = 0u64;
            let mut per_thread = Vec::new();
            for i in 0..p.NumberOfThreads as usize {
                // SAFETY: NumberOfThreads entries follow the process entry.
                let t = unsafe { &*threads_ptr.add(i) };
                switches += t.Reserved3 as u64; // ContextSwitches
                // Reserved1 = KernelTime, UserTime, CreateTime
                per_thread.push((t.ClientId.UniqueThread.0 as usize, t.Reserved1[0] + t.Reserved1[1], t.Reserved3 as u64));
            }
            return Some(ProcSample {
                cpu_100ns: user + kernel,
                context_switches: switches,
                threads: p.NumberOfThreads,
                private_bytes: p.PrivatePageCount,
                working_set: p.WorkingSetSize,
                per_thread,
            });
        }
        if p.NextEntryOffset == 0 {
            return None;
        }
        offset += p.NextEntryOffset as usize;
    }
}

/// GPU engine utilization for one process through PDH.
struct GpuCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl GpuCounter {
    fn new() -> Option<Self> {
        // SAFETY: PDH query/counter handles owned by this struct.
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut counter) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    /// Average utilization since the last call: (3D, video decode) in percent.
    fn read(&self, pid: u32) -> (f64, f64) {
        let tag = format!("pid_{pid}_");
        let mut three_d = 0.0;
        let mut video = 0.0;
        // SAFETY: two-call pattern for the formatted counter array.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (0.0, 0.0);
            }
            let mut size = 0u32;
            let mut count = 0u32;
            let _ = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            if size == 0 {
                return (0.0, 0.0);
            }
            let mut buf = vec![0u8; size as usize];
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(buf.as_mut_ptr().cast())) != 0 {
                return (0.0, 0.0);
            }
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize);
            for it in items {
                let name = it.szName.to_string().unwrap_or_default().to_ascii_lowercase();
                if !name.contains(&tag) {
                    continue;
                }
                let v = it.FmtValue.Anonymous.doubleValue;
                if name.ends_with("engtype_3d") {
                    three_d += v;
                } else if name.contains("engtype_video") {
                    video += v;
                }
            }
        }
        (three_d, video)
    }
}

impl Drop for GpuCounter {
    fn drop(&mut self) {
        // SAFETY: closes the query opened in `new`.
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn usage() -> i32 {
    eprintln!("usage: walrus-bench [--threads] [--warmup S] [--seconds S] [--label NAME] -- <command> [args...]");
    2
}

pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(sep) = args.iter().position(|a| a == "--") else { return usage() };
    let (opts, cmd) = (&args[..sep], &args[sep + 1..]);
    if cmd.is_empty() {
        return usage();
    }
    let mut warmup = 3.0;
    let mut seconds = 20.0;
    let mut label = cmd[0].clone();
    let mut show_threads = false;
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        if o == "--threads" {
            show_threads = true;
            continue;
        }
        let v = it.next();
        match (o.as_str(), v) {
            ("--warmup", Some(v)) => warmup = v.parse().unwrap_or(warmup),
            ("--seconds", Some(v)) => seconds = v.parse().unwrap_or(seconds),
            ("--label", Some(v)) => label = v.clone(),
            _ => return usage(),
        }
    }

    let mut child: Child = match Command::new(&cmd[0]).args(&cmd[1..]).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("could not start {}: {e}", cmd[0]);
            return 1;
        }
    };
    let pid = child.id();
    std::thread::sleep(Duration::from_secs_f64(warmup));
    let gpu = GpuCounter::new();
    let Some(a) = sample(pid) else {
        eprintln!("process exited during warm-up");
        return 1;
    };
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let b = sample(pid);
    let elapsed = t0.elapsed().as_secs_f64();
    let (g3d, gvid) = gpu.as_ref().map(|g| g.read(pid)).unwrap_or_default();
    let mut top_threads = Vec::new();
    if show_threads && let Some(b) = &b {
        for &(tid, cpu, sw) in &b.per_thread {
            let (c0, s0) = a.per_thread.iter().find(|t| t.0 == tid).map(|t| (t.1, t.2)).unwrap_or((0, 0));
            top_threads.push(ThreadReport {
                tid,
                name: thread_name(tid),
                start: thread_start(pid, tid),
                cpu_percent: (cpu - c0) as f64 / 1e7 / elapsed * 100.0,
                wakeups_per_s: sw.saturating_sub(s0) as f64 / elapsed,
            });
        }
        top_threads.sort_by(|x, y| y.cpu_percent.total_cmp(&x.cpu_percent));
        top_threads.truncate(8);
    }
    let _ = child.kill();
    let _ = child.wait();
    let Some(b) = b else {
        eprintln!("process exited during measurement");
        return 1;
    };
    let report = Report {
        label,
        seconds: elapsed,
        cpu_percent: (b.cpu_100ns - a.cpu_100ns) as f64 / 1e7 / elapsed * 100.0,
        wakeups_per_s: b.context_switches.saturating_sub(a.context_switches) as f64 / elapsed,
        threads: b.threads,
        private_mb: b.private_bytes as f64 / 1048576.0,
        working_set_mb: b.working_set as f64 / 1048576.0,
        gpu_3d_percent: g3d,
        gpu_video_percent: gvid,
        top_threads,
    };
    println!("{}", serde_json::to_string(&report).unwrap());
    0
}
