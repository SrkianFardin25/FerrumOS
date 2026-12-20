//! Futexes, the job of Linux kernel/futex/: sleep only if the word
//! still holds the expected value, wake by address. This is the
//! primitive user-space mutexes are built on; here it is real in
//! kernel space today and becomes the syscall with mm/ + entry.

use crate::kernel::sched;
use core::sync::atomic::{AtomicU32, Ordering};

/// Block while `word == expected`. Returns false immediately when
/// the value already changed (the race futex exists to close).
pub fn futex_wait(word: &AtomicU32, expected: u32) -> bool {
    if word.load(Ordering::SeqCst) != expected {
        return false;
    }
    sched::block_on(word as *const AtomicU32 as usize as u64);
    true
}

pub fn futex_wake(word: &AtomicU32, count: u64) -> u64 {
    let key = word as *const AtomicU32 as usize as u64;
    let mut woken = 0;
    while woken < count && sched::wake_one(key) {
        woken += 1;
    }
    woken
}
