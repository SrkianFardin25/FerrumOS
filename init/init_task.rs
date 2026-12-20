//! The boot task, the job of Linux init/init_task.c: task zero exists
//! before any scheduler, so early code always has a current task.
//! Ours is the idle/swapper task for CPU 0; kernel/ will grow it into
//! a real schedulable task.

use crate::arch_kernel::{write_u64, Writer};
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
}

pub struct InitTask {
    pub pid: u64,
    pub comm: &'static str,
    pub state: TaskState,
    pub cpu: u64,
}

static INIT_TASK: InitTask = InitTask {
    pid: 0,
    comm: "swapper/0",
    state: TaskState::Running,
    cpu: 0,
};

static IDLE_ITERATIONS: AtomicU64 = AtomicU64::new(0);

pub fn current() -> &'static InitTask {
    &INIT_TASK
}

pub fn note_idle_iteration() {
    IDLE_ITERATIONS.fetch_add(1, Ordering::Relaxed);
}

pub fn idle_iterations() -> u64 {
    IDLE_ITERATIONS.load(Ordering::Relaxed)
}

/// Prove the boot task is sane: pid 0, running, on CPU 0.
pub fn init(write: Writer) -> bool {
    let task = current();
    let ok = task.pid == 0 && task.state == TaskState::Running && task.cpu == 0;
    write("init_task: pid ");
    write_u64(write, task.pid);
    write(" ");
    write(task.comm);
    write(if ok { " running\r\n" } else { " BROKEN\r\n" });
    ok
}
