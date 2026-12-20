//! RCU, the job of Linux kernel/rcu/: readers never lock, writers
//! publish a new version and defer freeing the old one until a
//! grace period passes — every task has passed a quiescent state
//! (a context switch) since the callback was queued.

use crate::kernel::sched;
use core::sync::atomic::{AtomicU64, Ordering};

pub type RcuFn = fn(u64);

const MAX_CALLBACKS: usize = 16;

#[derive(Clone, Copy)]
struct Callback {
    func: Option<RcuFn>,
    arg: u64,
    grace_target: u64,
}

static mut CALLBACKS: [Callback; MAX_CALLBACKS] = [Callback {
    func: None,
    arg: 0,
    grace_target: 0,
}; MAX_CALLBACKS];
static READERS: AtomicU64 = AtomicU64::new(0);
static COMPLETED: AtomicU64 = AtomicU64::new(0);

pub fn read_lock() {
    READERS.fetch_add(1, Ordering::SeqCst);
}

pub fn read_unlock() {
    READERS.fetch_sub(1, Ordering::SeqCst);
}

pub fn active_readers() -> u64 {
    READERS.load(Ordering::Relaxed)
}

/// Queue `func(arg)` to run after the next grace period: enough
/// context switches that every runnable task has been off-CPU.
pub fn call_rcu(func: RcuFn, arg: u64) -> bool {
    let target = sched::total_switches() + sched::MAX_TASKS as u64;
    // SAFETY: single CPU, task-context table access.
    let callbacks = unsafe { &mut *core::ptr::addr_of_mut!(CALLBACKS) };
    for cb in callbacks.iter_mut() {
        if cb.func.is_none() {
            cb.func = Some(func);
            cb.arg = arg;
            cb.grace_target = target;
            return true;
        }
    }
    false
}

/// Called at every context switch (quiescent state). Runs callbacks
/// whose grace period has passed and no reader is active.
pub fn note_quiescent() {
    if active_readers() > 0 {
        return;
    }
    let switches = sched::total_switches();
    loop {
        let mut due: Option<(RcuFn, u64)> = None;
        // SAFETY: scoped table access; callback runs after release.
        let callbacks = unsafe { &mut *core::ptr::addr_of_mut!(CALLBACKS) };
        for cb in callbacks.iter_mut() {
            if let Some(func) = cb.func {
                if switches >= cb.grace_target {
                    due = Some((func, cb.arg));
                    cb.func = None;
                    break;
                }
            }
        }
        match due {
            Some((func, arg)) => {
                func(arg);
                COMPLETED.fetch_add(1, Ordering::Relaxed);
            }
            None => return,
        }
    }
}

pub fn completed_count() -> u64 {
    COMPLETED.load(Ordering::Relaxed)
}

/// Block until all currently queued callbacks have run.
pub fn synchronize_rcu() {
    let mut guard = 0u64;
    loop {
        // SAFETY: read-only scan, single CPU.
        let pending = unsafe { &*core::ptr::addr_of!(CALLBACKS) }
            .iter()
            .any(|cb| cb.func.is_some());
        if !pending || guard > 100_000 {
            return;
        }
        guard += 1;
        sched::yield_current();
    }
}
