//! Kernel threads, the job of Linux kernel/kthread.c: named tasks
//! that live in kernel space, created with root cred, stoppable by
//! a flag the thread checks (kthread_should_stop in Linux).

use crate::kernel::cred::Cred;
use crate::kernel::sched::{self, TaskFn};
use core::sync::atomic::{AtomicBool, Ordering};

pub fn create(comm: &'static str, entry: TaskFn, arg: u64) -> Option<u64> {
    sched::spawn(comm, entry, arg, 0, Cred::root())
}

/// Stop flag handed to a kthread by pointer-as-arg.
pub struct StopFlag(pub AtomicBool);

impl StopFlag {
    pub const fn new() -> Self {
        StopFlag(AtomicBool::new(false))
    }
    pub fn request_stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn should_stop(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Default for StopFlag {
    fn default() -> Self {
        Self::new()
    }
}
