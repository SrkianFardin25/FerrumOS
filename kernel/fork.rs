//! Task creation, the job of Linux kernel/fork.c: a child starts
//! as a copy of its parent — same cred, same nice, vruntime placed
//! at the parent's — then runs its own entry. User-process fork
//! (copying an address space) is parked until mm/ exists; kernel
//! task fork is real today and is what kthread/workqueue use.

use crate::kernel::sched::{self, TaskFn};

pub fn kernel_fork(comm: &'static str, entry: TaskFn, arg: u64) -> Option<u64> {
    let parent = sched::task_mut(sched::current_slot());
    let (nice, cred) = (parent.nice, parent.cred);
    sched::spawn(comm, entry, arg, nice, cred)
}
