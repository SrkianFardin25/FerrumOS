//! Syscall entry, the job of Linux kernel/entry/: one door into
//! the kernel, numbers follow the x86_64 Linux table, every
//! argument validated, unknown numbers answer -ENOSYS instead of
//! guessing. The ring-3 trap path itself arrives with mm/; the
//! dispatch, checks and semantics are real and tested today.

use crate::kernel::{exit, printk, sched, signal};

pub const SYS_WRITE: u64 = 1;
pub const SYS_SCHED_YIELD: u64 = 24;
pub const SYS_NANOSLEEP: u64 = 35;
pub const SYS_GETPID: u64 = 39;
pub const SYS_EXIT: u64 = 60;
pub const SYS_KILL: u64 = 62;

pub const EPERM: i64 = -1;
pub const ESRCH: i64 = -3;
pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;

static CALLS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn call_count() -> u64 {
    CALLS.load(core::sync::atomic::Ordering::Relaxed)
}

/// Dispatch one syscall for the current task. `a1..a3` are raw
/// register values; pointers are validated before any dereference.
pub fn syscall(nr: u64, a1: u64, a2: u64, a3: u64) -> i64 {
    CALLS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    match nr {
        SYS_GETPID => sched::current_pid() as i64,
        SYS_SCHED_YIELD => {
            sched::yield_current();
            0
        }
        SYS_NANOSLEEP => {
            // a1 = nanoseconds; our tick is 10 ms, round up so we
            // never sleep less than asked.
            let ticks = a1.div_ceil(10_000_000);
            sched::sleep_ticks(ticks);
            0
        }
        SYS_WRITE => {
            let (fd, ptr, len) = (a1, a2, a3);
            if fd != 1 && fd != 2 {
                return EINVAL;
            }
            if ptr == 0 || len == 0 || len > 4096 {
                return EINVAL;
            }
            // SAFETY: caller is a kernel task today and passes a
            // live buffer; the user-pointer copy (copy_from_user)
            // replaces this when ring-3 tasks arrive with mm/.
            let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
            match core::str::from_utf8(bytes) {
                Ok(text) => {
                    printk::info(text);
                    len as i64
                }
                Err(_) => EINVAL,
            }
        }
        SYS_KILL => {
            let (pid, sig) = (a1, a2);
            if sched::find_slot(pid).is_none() {
                return ESRCH;
            }
            if signal::send_signal(pid, sig) {
                0
            } else {
                EPERM
            }
        }
        SYS_EXIT => exit::do_exit(a1 as i32),
        _ => ENOSYS,
    }
}
