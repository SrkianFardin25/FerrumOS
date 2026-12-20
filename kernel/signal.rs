//! Signals, the job of Linux kernel/signal.c: send queues a pending
//! bit on the target (after the cred check), delivery happens at a
//! scheduling point in the target's own context, blocked signals
//! wait, SIGKILL can neither be blocked nor caught.

use crate::kernel::sched::{self, State};

pub const SIGHUP: u64 = 1;
pub const SIGINT: u64 = 2;
pub const SIGQUIT: u64 = 3;
pub const SIGKILL: u64 = 9;
pub const SIGUSR1: u64 = 10;
pub const SIGUSR2: u64 = 12;
pub const SIGTERM: u64 = 15;
pub const SIGCHLD: u64 = 17;
#[allow(dead_code)] // ABI constant, used by later folders
pub const SIGCONT: u64 = 18;
pub const SIGSTOP: u64 = 19;

fn bit(sig: u64) -> u64 {
    1u64 << (sig - 1)
}

/// Queue a signal. Returns false when the target does not exist or
/// the sender's cred may not signal it.
pub fn send_signal(pid: u64, sig: u64) -> bool {
    if sig == 0 || sig > 31 {
        return false;
    }
    let slot = match sched::find_slot(pid) {
        Some(s) => s,
        None => return false,
    };
    // SAFETY: task table access is single-CPU, scoped, and does not
    // cross a context switch; see sched::task_mut.
    let target = sched::task_mut(slot);
    if target.state == State::Zombie || target.state == State::Empty {
        return false;
    }
    if !sched::current_cred().may_signal(&target.cred) {
        return false;
    }
    target.pending |= bit(sig);
    // A sleeping/blocked task must wake to notice the signal.
    if target.state == State::Sleeping || target.state == State::Blocked {
        target.state = State::Runnable;
    }
    true
}

pub fn block_signal(sig: u64) {
    if sig == SIGKILL || sig == SIGSTOP || sig == 0 || sig > 31 {
        return; // unblockable, as in Linux
    }
    let slot = sched::current_slot();
    // SAFETY: scoped task-table access, see send_signal.
    let task = sched::task_mut(slot);
    task.blocked |= bit(sig);
}

pub fn unblock_signal(sig: u64) {
    if sig == 0 || sig > 31 {
        return;
    }
    let slot = sched::current_slot();
    // SAFETY: scoped task-table access, see send_signal.
    let task = sched::task_mut(slot);
    task.blocked &= !bit(sig);
}

pub fn set_handler(sig: u64, handler: sched::SignalHandler) {
    if sig == SIGKILL || sig == SIGSTOP || sig == 0 || sig > 31 {
        return; // uncatchable, as in Linux
    }
    let slot = sched::current_slot();
    // SAFETY: scoped task-table access, see send_signal.
    let task = sched::task_mut(slot);
    task.handlers[sig as usize] = Some(handler);
}

fn default_terminates(sig: u64) -> bool {
    matches!(
        sig,
        SIGHUP | SIGINT | SIGQUIT | SIGKILL | SIGUSR1 | SIGUSR2 | SIGTERM
    )
}

/// Deliver every pending, unblocked signal to the current task.
/// Called by the scheduler when this task resumes.
pub fn deliver_pending() {
    loop {
        let slot = sched::current_slot();
        // SAFETY: scoped task-table access, see send_signal. The
        // handler runs after the borrow ends.
        let (sig, handler) = {
            let task = sched::task_mut(slot);
            let deliverable = task.pending & !task.blocked;
            if deliverable == 0 {
                return;
            }
            let sig = deliverable.trailing_zeros() as u64 + 1;
            task.pending &= !bit(sig);
            (sig, task.handlers[sig as usize])
        };
        match handler {
            Some(h) => h(sig),
            None if default_terminates(sig) => {
                crate::kernel::exit::do_exit(128 + sig as i32);
            }
            None => {} // SIGCHLD/SIGCONT and friends: default ignore
        }
    }
}
