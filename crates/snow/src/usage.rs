//! This process's own CPU time and memory.

use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
};
use windows::core::Result;

/// Kernel and user time used so far by all threads.
pub fn cpu_time() -> Result<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the pseudo handle is always valid and the out pointers are live locals.
    unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) }?;
    Ok(sum(kernel, user))
}

/// The part of `cpu_time` spent by the calling thread. The rest belongs to the graphics driver's threads.
pub fn thread_cpu_time() -> Result<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the pseudo handle is always valid and the out pointers are live locals.
    unsafe { GetThreadTimes(GetCurrentThread(), created, exited, kernel, user) }?;
    Ok(sum(kernel, user))
}

fn sum(kernel: &FILETIME, user: &FILETIME) -> Duration {
    let ticks = |time: &FILETIME| (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64;
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// Working set in bytes.
pub fn memory() -> Result<usize> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the pseudo handle is always valid and the pointer and size describe a live local.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }?;
    Ok(counters.WorkingSetSize)
}
