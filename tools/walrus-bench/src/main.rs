//! Benchmark harness.
//!
//! ```text
//! walrus-bench [--warmup 3] [--seconds 20] [--label name] -- <command> [args...]
//! ```
//!
//! Starts the command, waits for the warm-up, then samples it for the given
//! time and prints one JSON line:
//!
//! * `cpu_percent`: CPU time / wall time, as a percentage of **one** core
//! * `wakeups_per_s`: context switches into the process's threads per second
//!   (the number that decides battery drain at idle)
//! * `private_mb` / `working_set_mb`: memory at the end
//! * `gpu_3d_percent`, `gpu_video_percent`: GPU engine utilization of the process
//!   (Windows' "GPU Engine" counters, the same Task Manager uses)
//!
//! The process is killed afterwards. Run the same command several times and
//! compare medians; single runs are noisy.

#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    std::process::exit(win::main());
    #[cfg(not(windows))]
    eprintln!("walrus-bench only supports Windows for now");
}
