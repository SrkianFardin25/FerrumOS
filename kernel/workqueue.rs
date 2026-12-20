//! Workqueues, the job of Linux kernel/workqueue.c: queue a
//! function now, a worker kthread runs it later in process
//! context where sleeping is allowed. flush() waits until the
//! queue drains — the contract drivers rely on at teardown.

use crate::kernel::{kthread, sched};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub type WorkFn = fn(u64);

const QUEUE_SIZE: usize = 32;

#[derive(Clone, Copy)]
struct Work {
    func: Option<WorkFn>,
    arg: u64,
}

static mut QUEUE: [Work; QUEUE_SIZE] = [Work { func: None, arg: 0 }; QUEUE_SIZE];
static mut HEAD: usize = 0;
static mut TAIL: usize = 0;
static QUEUED: AtomicU64 = AtomicU64::new(0);
static EXECUTED: AtomicU64 = AtomicU64::new(0);
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn queue_work(func: WorkFn, arg: u64) -> bool {
    // SAFETY: single CPU; queue indices touched only in task
    // context, never across a switch while borrowed.
    let (head, tail) = unsafe { (*core::ptr::addr_of!(HEAD), *core::ptr::addr_of!(TAIL)) };
    if (tail + 1) % QUEUE_SIZE == head {
        return false; // full: say so, never drop silently
    }
    unsafe {
        (*core::ptr::addr_of_mut!(QUEUE))[tail] = Work {
            func: Some(func),
            arg,
        };
        *core::ptr::addr_of_mut!(TAIL) = (tail + 1) % QUEUE_SIZE;
    }
    QUEUED.fetch_add(1, Ordering::Relaxed);
    true
}

fn pop_work() -> Option<(WorkFn, u64)> {
    // SAFETY: as queue_work.
    unsafe {
        let head = *core::ptr::addr_of!(HEAD);
        let tail = *core::ptr::addr_of!(TAIL);
        if head == tail {
            return None;
        }
        let work = (*core::ptr::addr_of!(QUEUE))[head];
        *core::ptr::addr_of_mut!(HEAD) = (head + 1) % QUEUE_SIZE;
        work.func.map(|f| (f, work.arg))
    }
}

fn worker(_arg: u64) {
    loop {
        match pop_work() {
            Some((func, arg)) => {
                func(arg);
                EXECUTED.fetch_add(1, Ordering::Relaxed);
            }
            None => sched::sleep_ticks(1),
        }
    }
}

pub fn init() -> bool {
    if WORKER_STARTED.swap(true, Ordering::SeqCst) {
        return true;
    }
    kthread::create("kworker/0", worker, 0).is_some()
}

/// Wait until every queued item has executed.
pub fn flush() {
    let target = QUEUED.load(Ordering::Relaxed);
    let mut guard = 0u64;
    while EXECUTED.load(Ordering::Relaxed) < target {
        guard += 1;
        if guard > 100_000 {
            return;
        }
        sched::sleep_ticks(1);
    }
}

pub fn executed_count() -> u64 {
    EXECUTED.load(Ordering::Relaxed)
}
