//! Kernel address sanitizer, the job of Linux mm/kasan/: catch
//! use-after-free and heap corruption instead of letting them
//! silently corrupt the kernel.
//!
//! Full KASAN shadows every byte. Our own Rust version starts
//! with the checks that pay for themselves today: every slab
//! object carries a magic header, freed objects are poisoned
//! and quarantined before reuse, and the poison is verified
//! before an object is handed out again — a write after free
//! is detected, counted, and the object is retired, never
//! recycled. Shadow-memory KASAN is parked in PROGRESS.md.

use core::sync::atomic::{AtomicU64, Ordering};

pub const MAGIC_ALLOC: u64 = 0xFE22_0001_A110_C001;
pub const MAGIC_FREE: u64 = 0xFE22_0002_F2EE_D002;
pub const MAGIC_LARGE: u64 = 0xFE22_0003_1A26_E003;
pub const POISON: u8 = 0xDE;

static REPORTS: AtomicU64 = AtomicU64::new(0);
static QUARANTINED: AtomicU64 = AtomicU64::new(0);

pub fn report() {
    REPORTS.fetch_add(1, Ordering::Relaxed);
}

pub fn reports() -> u64 {
    REPORTS.load(Ordering::Relaxed)
}

pub fn note_quarantined() {
    QUARANTINED.fetch_add(1, Ordering::Relaxed);
}

pub fn quarantined() -> u64 {
    QUARANTINED.load(Ordering::Relaxed)
}

/// Poison a freed object's user area so a later write shows up
/// as a poison mismatch before reuse.
/// SAFETY: caller owns the object and it is not live.
pub unsafe fn poison(ptr: *mut u8, len: usize) {
    // SAFETY: forwarded from the caller's ownership guarantee.
    unsafe { core::ptr::write_bytes(ptr, POISON, len) };
}

/// True when the poison pattern is intact (nobody wrote after
/// free). A false result is a use-after-free write.
/// SAFETY: ptr/len describe a quarantined slab object.
pub unsafe fn poison_intact(ptr: *const u8, len: usize) -> bool {
    for i in 0..len {
        // SAFETY: forwarded from the caller's bounds guarantee.
        if unsafe { *ptr.add(i) } != POISON {
            return false;
        }
    }
    true
}
