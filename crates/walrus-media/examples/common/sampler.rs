//! Tiny in-process sampling profiler for diagnosis (no admin rights needed,
//! unlike ETW): suspends the target thread every millisecond, records its
//! instruction pointer, the CPU cycles it used since the previous sample and a
//! raw copy of the top of its stack. Samples are weighted by cycles, so time
//! spent blocked counts for nothing and spinning counts fully. Addresses are
//! resolved to the nearest exported symbol of their module.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_FLAGS, GetThreadContext};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};
use windows::Win32::System::WindowsProgramming::QueryThreadCycleTime;

const STACK_WORDS: usize = 64;
const MAX_SAMPLES: usize = 100_000;

struct Sample {
    ip: usize,
    cycles: u64,
    stack: [usize; STACK_WORDS],
}

pub struct Sampler {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<Vec<Sample>>>,
}

#[repr(C, align(16))]
struct Ctx(CONTEXT);

impl Sampler {
    /// Starts sampling the calling thread.
    pub fn start() -> Self {
        // SAFETY: plain thread APIs on our own process.
        let tid = unsafe { GetCurrentThreadId() };
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::spawn(move || {
            // Nothing may allocate or take a lock while the target is
            // suspended (it may hold the heap or loader lock), so the
            // buffers are allocated up front.
            let mut samples: Vec<Sample> = Vec::with_capacity(MAX_SAMPLES);
            // SAFETY: CONTEXT is plain old data; all-zero is a valid value.
            let mut c: Box<Ctx> = Box::new(unsafe { std::mem::zeroed() });
            // SAFETY: the handle is closed at the end; the stack copy reads
            // the suspended thread's committed stack in our own process.
            unsafe {
                let h: HANDLE = OpenThread(THREAD_GET_CONTEXT | THREAD_SUSPEND_RESUME | THREAD_QUERY_INFORMATION, false, tid).unwrap();
                let mut prev = 0u64;
                let _ = QueryThreadCycleTime(h, &mut prev);
                while !s2.load(Ordering::Relaxed) && samples.len() < MAX_SAMPLES {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    if SuspendThread(h) == u32::MAX {
                        continue;
                    }
                    c.0.ContextFlags = CONTEXT_FLAGS(0x0010_0001); // CONTEXT_AMD64 | CONTEXT_CONTROL
                    let ok = GetThreadContext(h, &mut c.0).is_ok();
                    let mut stack = [0usize; STACK_WORDS];
                    if ok {
                        std::ptr::copy_nonoverlapping(c.0.Rsp as *const usize, stack.as_mut_ptr(), STACK_WORDS);
                    }
                    ResumeThread(h);
                    let mut now = 0u64;
                    let _ = QueryThreadCycleTime(h, &mut now);
                    if ok {
                        samples.push(Sample { ip: c.0.Rip as usize, cycles: now - prev, stack });
                    }
                    prev = now;
                }
                let _ = CloseHandle(h);
            }
            samples
        });
        Self { stop, thread: Some(thread) }
    }

    /// Stops and prints CPU-weighted hot spots.
    pub fn report(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let samples = self.thread.take().unwrap().join().unwrap();
        let mut syms = Symbols::default();
        let total: u64 = samples.iter().map(|s| s.cycles).sum::<u64>().max(1);
        let mut by_sym: HashMap<String, u64> = HashMap::new();
        let mut by_mod: HashMap<String, u64> = HashMap::new();
        // Hot spot -> callers (first code addresses found on the stack).
        let mut by_chain: HashMap<String, u64> = HashMap::new();
        for s in &samples {
            let Some((m, name)) = syms.resolve(s.ip) else { continue };
            *by_mod.entry(m).or_default() += s.cycles;
            *by_sym.entry(name.clone()).or_default() += s.cycles;
            let mut chain = vec![name];
            for &w in &s.stack {
                if chain.len() >= 6 {
                    break;
                }
                if let Some((_, n)) = syms.resolve_code(w)
                    && chain.last() != Some(&n)
                {
                    chain.push(n);
                }
            }
            *by_chain.entry(chain.join(" <- ")).or_default() += s.cycles;
        }
        let pct = |c: u64| c as f64 * 100.0 / total as f64;
        println!("samples: {}, cycles: {:.1}M", samples.len(), total as f64 / 1e6);
        for (title, map, n) in [("module", &by_mod, 8), ("symbol", &by_sym, 12), ("stack", &by_chain, 12)] {
            let mut v: Vec<_> = map.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            println!("-- by {title}");
            for (k, c) in v.into_iter().take(n) {
                println!("  {:5.1}%  {k}", pct(*c));
            }
        }
    }
}

/// Nearest-export symbolizer over the modules loaded in this process.
/// A loaded module: file name, image size and exports sorted by address.
type Module = (String, usize, Vec<(usize, String)>);

#[derive(Default)]
struct Symbols {
    modules: HashMap<usize, Module>, // keyed by base address
}

impl Symbols {
    fn module_of(&mut self, addr: usize) -> Option<usize> {
        let mut m = HMODULE::default();
        // SAFETY: address lookup only; the refcount is left unchanged.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                windows::core::PCWSTR(addr as *const u16),
                &mut m,
            )
            .ok()?;
        }
        let base = m.0 as usize;
        self.modules.entry(base).or_insert_with(|| {
            let mut buf = [0u16; 260];
            // SAFETY: valid module handle and buffer.
            let len = unsafe { GetModuleFileNameW(Some(m), &mut buf) } as usize;
            let full = String::from_utf16_lossy(&buf[..len]);
            let name = full.rsplit(std::path::MAIN_SEPARATOR).next().unwrap_or("").to_string();
            // SAFETY: `base` is a loaded PE image.
            let (size, exports) = unsafe { read_exports(base) };
            (name, size, exports)
        });
        Some(base)
    }

    fn resolve(&mut self, addr: usize) -> Option<(String, String)> {
        let base = self.module_of(addr)?;
        let (name, _, exports) = &self.modules[&base];
        let off = addr - base;
        let i = exports.partition_point(|e| e.0 <= off);
        let sym = if i > 0 { format!("{name}!{}+0x{:x}", exports[i - 1].1, off - exports[i - 1].0) } else { format!("{name}+0x{off:x}") };
        Some((name.clone(), sym))
    }

    /// Like `resolve`, but only for addresses that look like return
    /// addresses into a DLL or the executable (filters stack noise a bit).
    fn resolve_code(&mut self, addr: usize) -> Option<(String, String)> {
        if addr < 0x10000 {
            return None;
        }
        let base = self.module_of(addr)?;
        let (_, size, _) = &self.modules[&base];
        if addr - base >= *size {
            return None;
        }
        self.resolve(addr).map(|(m, s)| (m, s.split('+').next().unwrap_or("").to_string()))
    }
}

/// Reads the export table of a mapped PE image: (rva, name) sorted by rva.
unsafe fn read_exports(base: usize) -> (usize, Vec<(usize, String)>) {
    // SAFETY: reads the headers of an image mapped in this process (caller contract).
    unsafe {
        let rd32 = |o: usize| (base as *const u8).add(o).cast::<u32>().read_unaligned() as usize;
        let rd16 = |o: usize| (base as *const u8).add(o).cast::<u16>().read_unaligned() as usize;
        let nt = rd32(0x3c);
        let opt = nt + 24;
        let size = rd32(opt + 56); // SizeOfImage
        let export_rva = rd32(opt + 112); // DataDirectory[0] for PE32+
        let mut out = Vec::new();
        if export_rva != 0 {
            let n_names = rd32(export_rva + 24);
            let funcs = rd32(export_rva + 28);
            let names = rd32(export_rva + 32);
            let ords = rd32(export_rva + 36);
            for i in 0..n_names {
                let name_rva = rd32(names + i * 4);
                let ord = rd16(ords + i * 2);
                let rva = rd32(funcs + ord * 4);
                let p = (base + name_rva) as *const std::ffi::c_char;
                let name = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                out.push((rva, name));
            }
        }
        out.sort();
        (size, out)
    }
}
