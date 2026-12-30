//! This process's own CPU and memory use.

use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

#[derive(Clone, Copy, Debug)]
pub struct Usage {
    at: Instant,
    cpu: Duration,
    pub private_bytes: usize,
    pub working_set: usize,
}

impl Usage {
    pub fn now() -> Self {
        let memory = memory();
        Self {
            at: Instant::now(),
            cpu: cpu_time(),
            private_bytes: memory.PrivateUsage,
            working_set: memory.WorkingSetSize,
        }
    }

    /// CPU use since `earlier` as a percentage of the whole processor (all cores = 100).
    pub fn cpu_percent_since(&self, earlier: &Usage) -> f64 {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let wall = (self.at - earlier.at).as_secs_f64().max(1e-6);
        (self.cpu.saturating_sub(earlier.cpu)).as_secs_f64() / wall / cores as f64 * 100.0
    }
}

fn duration(time: FILETIME) -> Duration {
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks * 100)
}

fn cpu_time() -> Duration {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the pseudo-handle is always valid and all four out-parameters are live.
    match unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) } {
        Ok(()) => duration(*kernel) + duration(*user),
        Err(_) => Duration::ZERO,
    }
}

fn memory() -> PROCESS_MEMORY_COUNTERS_EX {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the extended struct starts with the basic one, and `size` tells Windows which
    // of the two it was given. On failure the zeroed values are kept.
    let _ = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    counters
}
