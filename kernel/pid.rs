//! PID allocation, the job of Linux kernel/pid.c: a bitmap over the
//! PID space, allocation is find-first-free + set-bit, freeing is
//! O(1). PID 0 is the idle task and is never handed out again.

use core::sync::atomic::{AtomicU64, Ordering};

pub const PID_MAX: u64 = 4096;
const WORDS: usize = (PID_MAX / 64) as usize;

static BITMAP: [AtomicU64; WORDS] = [const { AtomicU64::new(0) }; WORDS];
static NEXT_HINT: AtomicU64 = AtomicU64::new(1);

/// Reserve a specific pid (the idle task takes 0 at boot).
pub fn reserve(pid: u64) -> bool {
    if pid >= PID_MAX {
        return false;
    }
    let word = &BITMAP[(pid / 64) as usize];
    let bit = 1u64 << (pid % 64);
    word.fetch_or(bit, Ordering::SeqCst) & bit == 0
}

pub fn alloc() -> Option<u64> {
    let start = NEXT_HINT.load(Ordering::Relaxed);
    for probe in 0..PID_MAX {
        let pid = 1 + (start - 1 + probe) % (PID_MAX - 1);
        if reserve(pid) {
            NEXT_HINT.store(pid + 1, Ordering::Relaxed);
            return Some(pid);
        }
    }
    None
}

pub fn free(pid: u64) {
    if pid == 0 || pid >= PID_MAX {
        return; // idle pid is never recycled
    }
    BITMAP[(pid / 64) as usize].fetch_and(!(1u64 << (pid % 64)), Ordering::SeqCst);
}

pub fn in_use(pid: u64) -> bool {
    pid < PID_MAX && BITMAP[(pid / 64) as usize].load(Ordering::Relaxed) & (1u64 << (pid % 64)) != 0
}

pub fn allocated_count() -> u64 {
    BITMAP
        .iter()
        .map(|w| w.load(Ordering::Relaxed).count_ones() as u64)
        .sum()
}
