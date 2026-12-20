//! Softirqs and tasklets, the job of Linux kernel/softirq.c: work
//! deferred out of hard IRQ context. Raising sets a pending bit;
//! the scheduler runs handlers at scheduling points, in task
//! context, where they may wake tasks but must not sleep.

use core::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)] // Linux softirq vector numbers, ABI surface
pub const TIMER_SOFTIRQ: u64 = 1;
#[allow(dead_code)] // ABI constant, used by later folders
pub const NET_TX_SOFTIRQ: u64 = 2;
#[allow(dead_code)] // ABI constant, used by later folders
pub const NET_RX_SOFTIRQ: u64 = 3;
#[allow(dead_code)] // ABI constant, used by later folders
pub const BLOCK_SOFTIRQ: u64 = 4;
pub const TASKLET_SOFTIRQ: u64 = 6;
#[allow(dead_code)] // ABI constant, used by later folders
pub const SCHED_SOFTIRQ: u64 = 7;
#[allow(dead_code)] // ABI constant, used by later folders
pub const HRTIMER_SOFTIRQ: u64 = 8;
#[allow(dead_code)] // ABI constant, used by later folders
pub const RCU_SOFTIRQ: u64 = 9;

pub type SoftirqFn = fn();

static PENDING: AtomicU64 = AtomicU64::new(0);
static mut HANDLERS: [Option<SoftirqFn>; 10] = [None; 10];
static RAISED: AtomicU64 = AtomicU64::new(0);
static RUN: AtomicU64 = AtomicU64::new(0);

pub fn register(vector: u64, handler: SoftirqFn) {
    if vector < 10 {
        // SAFETY: registration happens at init, single CPU.
        unsafe { (*core::ptr::addr_of_mut!(HANDLERS))[vector as usize] = Some(handler) };
    }
}

pub fn raise(vector: u64) {
    RAISED.fetch_add(1, Ordering::Relaxed);
    PENDING.fetch_or(1u64 << vector, Ordering::SeqCst);
}

pub fn raised_count() -> u64 {
    RAISED.load(Ordering::Relaxed)
}

pub fn run_count() -> u64 {
    RUN.load(Ordering::Relaxed)
}

pub fn do_softirq() {
    loop {
        let pending = PENDING.swap(0, Ordering::SeqCst);
        if pending == 0 {
            return;
        }
        for vector in 0..10u64 {
            if pending & (1u64 << vector) != 0 {
                // SAFETY: handler table is write-once at init.
                let handler = unsafe { (*core::ptr::addr_of!(HANDLERS))[vector as usize] };
                if let Some(handler) = handler {
                    RUN.fetch_add(1, Ordering::Relaxed);
                    handler();
                }
            }
        }
    }
}
