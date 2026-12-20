//! Timekeeping and timers, the job of Linux kernel/time/:
//! jiffies tick at the PIT rate (100 Hz), timer_list callbacks fire
//! when their deadline passes, and monotonic time is derived from
//! ticks plus the calibrated TSC rate from init/.

use crate::arch_kernel::idt;
use core::sync::atomic::Ordering;

pub const HZ: u64 = 100;

pub fn jiffies() -> u64 {
    idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed)
}

pub fn monotonic_ms() -> u64 {
    jiffies() * 1000 / HZ
}

pub type TimerFn = fn(u64);

#[derive(Clone, Copy)]
struct Timer {
    deadline: u64,
    func: Option<TimerFn>,
    arg: u64,
}

const MAX_TIMERS: usize = 16;
static mut TIMERS: [Timer; MAX_TIMERS] = [Timer {
    deadline: 0,
    func: None,
    arg: 0,
}; MAX_TIMERS];

/// Arm a one-shot timer `delay_ticks` from now. Returns false when
/// the timer table is full — never silently dropped.
pub fn add_timer(delay_ticks: u64, func: TimerFn, arg: u64) -> bool {
    // SAFETY: single CPU; timer table is only touched from task
    // context (schedule points), never from the IRQ stub.
    let timers = unsafe { &mut *core::ptr::addr_of_mut!(TIMERS) };
    for timer in timers.iter_mut() {
        if timer.func.is_none() {
            timer.deadline = jiffies() + delay_ticks.max(1);
            timer.func = Some(func);
            timer.arg = arg;
            return true;
        }
    }
    false
}

pub fn pending_timers() -> u64 {
    // SAFETY: read-only scan, single CPU.
    let timers = unsafe { &*core::ptr::addr_of!(TIMERS) };
    timers.iter().filter(|t| t.func.is_some()).count() as u64
}

/// Fire every expired timer. Called from scheduler points; the
/// callback runs in the caller's context, like a Linux softirq
/// timer, so callbacks must not sleep.
pub fn run_expired() {
    loop {
        let now = jiffies();
        let mut due: Option<(TimerFn, u64)> = None;
        // SAFETY: scoped table access; callback runs after release.
        let timers = unsafe { &mut *core::ptr::addr_of_mut!(TIMERS) };
        for timer in timers.iter_mut() {
            if let Some(func) = timer.func {
                if now >= timer.deadline {
                    due = Some((func, timer.arg));
                    timer.func = None;
                    break;
                }
            }
        }
        match due {
            Some((func, arg)) => func(arg),
            None => return,
        }
    }
}
