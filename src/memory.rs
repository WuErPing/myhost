//! Current resident memory of the running service, in bytes. No sampler thread.

#[cfg(target_os = "macos")]
pub fn rss_bytes() -> Option<u64> {
    use std::mem::{MaybeUninit, size_of};

    let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: PROC_PIDTASKINFO writes a proc_taskinfo to this aligned buffer.
    // Read it only after libproc reports a full structure. See sys/proc_info.h.
    unsafe {
        let written = libc::proc_pidinfo(
            std::process::id() as libc::pid_t,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        );
        (written == size).then(|| info.assume_init().pti_resident_size)
    }
}

#[cfg(target_os = "linux")]
pub fn rss_bytes() -> Option<u64> {
    // /proc/self/status reports VmRSS in KiB, independent of page size.
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    value
        .trim()
        .strip_suffix(" kB")?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn rss_bytes() -> Option<u64> {
    None
}
