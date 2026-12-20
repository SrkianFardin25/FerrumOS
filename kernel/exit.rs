//! Task exit, the job of Linux kernel/exit.c: release what the task
//! held, tell the parent (SIGCHLD), become a zombie until reaped.
//! Resource release grows as mm/ and fs/ land; today the contract
//! is exit code + parent notification + zombie/reap.

use crate::kernel::{sched, signal};

pub fn do_exit(code: i32) -> ! {
    let ppid = sched::task_mut(sched::current_slot()).ppid;
    if ppid != 0 {
        // Best effort: parent may already be gone.
        let _ = signal::send_signal(ppid, signal::SIGCHLD);
    }
    sched::exit_current(code)
}

pub fn wait() -> Option<(u64, i32)> {
    sched::wait_child()
}

pub fn wait_pid(pid: u64) -> Option<i32> {
    sched::wait_pid(pid)
}
