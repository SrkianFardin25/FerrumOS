//! Scheduler and tasks, the job of Linux kernel/sched/ (core.c picks
//! the next task, fair.c accounts vruntime by weight, idle.c is the
//! fallback when nothing can run).
//!
//! Our own Rust version: real tasks on real stacks, switched by
//! saving the callee-saved registers. Fairness is vruntime exactly
//! in spirit: every run charges `base / weight(nice)`, the runnable
//! task with the smallest vruntime runs next, so a nice -5 task
//! gets proportionally more CPU than a nice 5 task. Sleeping tasks
//! wake on PIT ticks (100 Hz from arch/x86/kernel/). The idle task
//! (pid 0, swapper) is the boot context and the fallback runner.
//!
//! Honest limits today: one CPU, cooperative switch points (yield,
//! sleep, block, exit). Timer-preemptive switching and user tasks
//! arrive with mm/; nothing here pretends they already exist.

use crate::arch_kernel::{idt, setup, time as arch_time};
use crate::kernel::cred::Cred;
use crate::kernel::{pid, rcu, softirq, time};
use core::sync::atomic::Ordering;

pub const MAX_TASKS: usize = 16;
const STACK_SIZE: usize = 16 * 1024;
pub const WAIT_CHILD_KEY: u64 = 0xFFFF_FFFF_0000_0001;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Empty,
    Runnable,
    Running,
    Sleeping,
    Blocked,
    Zombie,
}

pub type TaskFn = fn(u64);
pub type SignalHandler = fn(u64);

#[derive(Clone, Copy)]
pub struct Task {
    pub state: State,
    pub pid: u64,
    pub ppid: u64,
    pub comm: &'static str,
    sp: u64,
    pub nice: i8,
    pub vruntime: u64,
    wake_tick: u64,
    pub exit_code: i32,
    pub cred: Cred,
    pub pending: u64,
    pub blocked: u64,
    pub handlers: [Option<SignalHandler>; 32],
    wait_key: u64,
    pub switches: u64,
    pub yields: u64,
}

impl Task {
    const fn empty() -> Self {
        Task {
            state: State::Empty,
            pid: 0,
            ppid: 0,
            comm: "",
            sp: 0,
            nice: 0,
            vruntime: 0,
            wake_tick: 0,
            exit_code: 0,
            cred: Cred::root(),
            pending: 0,
            blocked: 0,
            handlers: [None; 32],
            wait_key: 0,
            switches: 0,
            yields: 0,
        }
    }
}

#[repr(align(16))]
struct Stack([u8; STACK_SIZE]);

static mut TASKS: [Task; MAX_TASKS] = [Task::empty(); MAX_TASKS];
static mut STACKS: [Stack; MAX_TASKS] = {
    const EMPTY: Stack = Stack([0; STACK_SIZE]);
    [EMPTY; MAX_TASKS]
};
static mut CURRENT: usize = 0;
static mut SWITCHES: u64 = 0;

// The context switch itself is assembly because the CPU demands it:
// save callee-saved registers, swap stack pointers, restore, and
// return into the other task exactly where it left off.
// x86_64-unknown-uefi uses the Microsoft x64 ABI: arguments in
// rcx/rdx, and rbx, rbp, rdi, rsi, r12-r15 are callee-saved. The
// switch must save every one of them or Rust code holding values
// in rdi/rsi across a yield would be silently corrupted.
core::arch::global_asm!(
    ".global ferrum_switch",
    "ferrum_switch:",
    "push rbx",
    "push rbp",
    "push rdi",
    "push rsi",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov [rcx], rsp",
    "mov rsp, rdx",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rsi",
    "pop rdi",
    "pop rbp",
    "pop rbx",
    "ret",
    // First entry into a fresh task: r13 = entry fn, r14 = argument,
    // both planted in the initial stack frame by spawn(). The
    // argument goes in rcx, the Microsoft x64 first-argument slot.
    ".global ferrum_task_trampoline",
    "ferrum_task_trampoline:",
    "mov rcx, r14",
    "call r13",
    "call ferrum_task_exit",
    "2: hlt",
    "jmp 2b",
);

extern "C" {
    fn ferrum_switch(prev_sp: *mut u64, next_sp: u64);
    fn ferrum_task_trampoline();
}

/// A task function returned: exit with code 0, never come back.
#[no_mangle]
pub extern "C" fn ferrum_task_exit() -> ! {
    exit_current(0)
}

fn tasks() -> *mut [Task; MAX_TASKS] {
    core::ptr::addr_of_mut!(TASKS)
}

/// SAFETY: single CPU; IRQ handlers never touch the task table, so
/// one &mut at a time exists as long as callers do not hold it
/// across a context switch. Every use below is scoped that way.
pub(crate) fn task_mut(slot: usize) -> &'static mut Task {
    unsafe { &mut (*tasks())[slot] }
}

pub(crate) fn current_slot() -> usize {
    // SAFETY: plain read of the current-slot index, single CPU.
    unsafe { *core::ptr::addr_of!(CURRENT) }
}

pub fn current_pid() -> u64 {
    task_mut(current_slot()).pid
}

pub fn current_cred() -> Cred {
    task_mut(current_slot()).cred
}

pub fn now_ticks() -> u64 {
    idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed)
}

pub fn total_switches() -> u64 {
    // SAFETY: plain read, single CPU.
    unsafe { *core::ptr::addr_of!(SWITCHES) }
}

/// Linux prio_to_weight, sampled: nice -5/0/5/19.
fn weight(nice: i8) -> u64 {
    match nice {
        i8::MIN..=-10 => 9548,
        -9..=-5 => 3121,
        -4..=-1 => 1586,
        0 => 1024,
        1..=4 => 655,
        5..=9 => 335,
        10..=18 => 110,
        _ => 15,
    }
}

fn charge(slot: usize) {
    let task = task_mut(slot);
    task.vruntime += 1_000_000 / weight(task.nice);
    task.yields += 1;
}

/// Create the idle task (pid 0) out of the boot context. Called
/// once from kernel::init before any spawn.
pub fn init_idle() {
    pid::reserve(0);
    let idle = task_mut(0);
    idle.state = State::Running;
    idle.pid = 0;
    idle.ppid = 0;
    idle.comm = "swapper/0";
    idle.nice = 19;
    idle.cred = Cred::root();
    // SAFETY: CURRENT starts at slot 0 by construction.
    unsafe { *core::ptr::addr_of_mut!(CURRENT) = 0 };
}

/// Spawn a kernel task on its own stack. Returns the new pid.
pub fn spawn(comm: &'static str, entry: TaskFn, arg: u64, nice: i8, cred: Cred) -> Option<u64> {
    let parent = current_slot();
    let parent_pid = task_mut(parent).pid;
    let parent_vruntime = task_mut(parent).vruntime;
    let slot = (1..MAX_TASKS).find(|&s| task_mut(s).state == State::Empty)?;
    let new_pid = pid::alloc()?;

    // Plant the initial frame ferrum_switch will pop:
    // [r15, r14=arg, r13=entry, r12, rsi, rdi, rbp, rbx,
    //  return=trampoline].
    // SAFETY: slot is Empty, so its stack belongs to nobody; the
    // frame sits at the very top, 16-byte aligned, so the
    // trampoline's `call` meets the ABI alignment rule.
    let sp = unsafe {
        let stacks = &mut *core::ptr::addr_of_mut!(STACKS);
        let top = stacks[slot].0.as_mut_ptr().add(STACK_SIZE) as u64;
        let frame = (top - 9 * 8) as *mut u64;
        *frame = 0; // r15
        *frame.add(1) = arg; // r14
        *frame.add(2) = entry as usize as u64; // r13
        *frame.add(3) = 0; // r12
        *frame.add(4) = 0; // rsi
        *frame.add(5) = 0; // rdi
        *frame.add(6) = 0; // rbp
        *frame.add(7) = 0; // rbx
        *frame.add(8) = ferrum_task_trampoline as *const () as usize as u64;
        frame as u64
    };

    let task = task_mut(slot);
    *task = Task::empty();
    task.state = State::Runnable;
    task.pid = new_pid;
    task.ppid = parent_pid;
    task.comm = comm;
    task.sp = sp;
    task.nice = nice.clamp(-20, 19);
    // Start at the parent's vruntime: a new task neither jumps the
    // queue nor starves, the same placement fair.c does.
    task.vruntime = parent_vruntime;
    task.cred = cred;
    Some(new_pid)
}

pub fn find_slot(pid_wanted: u64) -> Option<usize> {
    (0..MAX_TASKS).find(|&s| {
        let t = task_mut(s);
        t.state != State::Empty && t.pid == pid_wanted
    })
}

pub fn task_state(pid_wanted: u64) -> Option<State> {
    find_slot(pid_wanted).map(|s| task_mut(s).state)
}

pub fn task_yields(pid_wanted: u64) -> u64 {
    find_slot(pid_wanted).map(|s| task_mut(s).yields).unwrap_or(0)
}

fn wake_sleepers() {
    let now = now_ticks();
    // Slot 0 included: idle sleeps too, and must wake like anyone.
    for slot in 0..MAX_TASKS {
        let task = task_mut(slot);
        if task.state == State::Sleeping && now >= task.wake_tick {
            task.state = State::Runnable;
        }
    }
}

fn pick_next() -> Option<usize> {
    let mut best: Option<usize> = None;
    for slot in 0..MAX_TASKS {
        let task = task_mut(slot);
        if task.state != State::Runnable && task.state != State::Running {
            continue;
        }
        match best {
            None => best = Some(slot),
            Some(b) if task.vruntime < task_mut(b).vruntime => best = Some(slot),
            _ => {}
        }
    }
    best
}

fn any_sleeping() -> bool {
    (0..MAX_TASKS).any(|s| task_mut(s).state == State::Sleeping)
}

fn switch_to(next: usize) {
    let prev = current_slot();
    if prev == next {
        return;
    }
    if task_mut(prev).state == State::Running {
        task_mut(prev).state = State::Runnable;
    }
    if task_mut(next).state == State::Runnable {
        task_mut(next).state = State::Running;
    }
    // A Sleeping idle woken as fallback keeps its Sleeping state so
    // its sleep does not return early; schedule() re-checks it.
    task_mut(next).switches += 1;
    let next_sp = task_mut(next).sp;
    // SAFETY: single CPU; prev_sp points into the task table, which
    // outlives every switch; next_sp is either a planted frame or a
    // stack saved by an earlier ferrum_switch.
    unsafe {
        *core::ptr::addr_of_mut!(CURRENT) = next;
        *core::ptr::addr_of_mut!(SWITCHES) += 1;
        let prev_sp = &mut (*tasks())[prev].sp as *mut u64;
        ferrum_switch(prev_sp, next_sp);
    }
    // Resumed here when somebody switches back to us.
    rcu::note_quiescent();
}

/// The scheduler proper. Loops until this task is the one that
/// should run; waiting on the timer as idle when nothing can run.
pub fn schedule() {
    loop {
        time::run_expired();
        softirq::do_softirq();
        wake_sleepers();
        let me = current_slot();
        match pick_next() {
            Some(next) if next != me => {
                switch_to(next);
                // Back again. If we were only woken as the idle
                // fallback while still asleep, keep waiting.
                let task = task_mut(current_slot());
                if task.state == State::Sleeping && now_ticks() < task.wake_tick {
                    continue;
                }
                if task.state == State::Sleeping {
                    task.state = State::Running;
                }
                crate::kernel::signal::deliver_pending();
                return;
            }
            Some(_) => {
                // Only we can run. If others sleep, wait for the
                // timer instead of spinning the CPU hot.
                if any_sleeping() {
                    wait_one_tick();
                    continue;
                }
                crate::kernel::signal::deliver_pending();
                return;
            }
            None => {
                if me != 0 {
                    // We are going to sleep/block/exit and nobody
                    // else can run: fall back to idle, which waits
                    // on the timer.
                    switch_to(0);
                    let task = task_mut(current_slot());
                    if task.state == State::Sleeping && now_ticks() < task.wake_tick {
                        continue;
                    }
                    if task.state == State::Sleeping {
                        task.state = State::Running;
                    }
                    crate::kernel::signal::deliver_pending();
                    return;
                }
                if any_sleeping() {
                    wait_one_tick();
                    continue;
                }
                // Nothing runnable, nothing sleeping, idle is us:
                // every other task is blocked forever. That is a
                // kernel bug; panic loudly like Linux, never hang
                // silently or pretend to recover.
                crate::kernel::panic::kernel_panic("sched: deadlock, no runnable task");
            }
        }
    }
}

fn wait_one_tick() {
    let start = now_ticks();
    setup::enable_interrupts();
    let mut spins: u64 = 0;
    while now_ticks() == start {
        spins += 1;
        if spins > 2_000_000_000 {
            break;
        }
        core::hint::spin_loop();
    }
}

pub fn yield_current() {
    charge(current_slot());
    schedule();
}

/// Sleep until `ticks` PIT ticks have passed (100 Hz, so 100 = 1 s).
pub fn sleep_ticks(ticks: u64) {
    if ticks == 0 {
        yield_current();
        return;
    }
    let me = current_slot();
    let task = task_mut(me);
    task.wake_tick = now_ticks() + ticks;
    task.state = State::Sleeping;
    charge(me);
    schedule();
}

/// Block on a wait key (futex, mutex, completion, child exit).
/// Whoever wakes us sets us Runnable again.
pub fn block_on(key: u64) {
    let me = current_slot();
    let task = task_mut(me);
    task.wait_key = key;
    task.state = State::Blocked;
    charge(me);
    schedule();
}

pub fn wake_one(key: u64) -> bool {
    for slot in 0..MAX_TASKS {
        let task = task_mut(slot);
        if task.state == State::Blocked && task.wait_key == key {
            task.state = State::Runnable;
            task.wait_key = 0;
            return true;
        }
    }
    false
}

pub fn wake_all(key: u64) -> u64 {
    let mut woken = 0;
    for slot in 0..MAX_TASKS {
        let task = task_mut(slot);
        if task.state == State::Blocked && task.wait_key == key {
            task.state = State::Runnable;
            task.wait_key = 0;
            woken += 1;
        }
    }
    woken
}

/// Exit the current task: become a zombie for the parent to reap,
/// wake a waiting parent, and never run again.
pub fn exit_current(code: i32) -> ! {
    let me = current_slot();
    let task = task_mut(me);
    task.exit_code = code;
    task.state = State::Zombie;
    wake_all(WAIT_CHILD_KEY);
    loop {
        schedule();
        // schedule() returns only if we are somehow picked again;
        // a zombie must never run, so loop back into it.
        task_mut(current_slot()).state = State::Zombie;
    }
}

/// Wait for a child to exit and reap it. Returns (pid, exit code),
/// or None when there is no child. Linux wait4 in miniature.
pub fn wait_child() -> Option<(u64, i32)> {
    let my_pid = current_pid();
    loop {
        let mut have_child = false;
        for slot in 1..MAX_TASKS {
            let task = task_mut(slot);
            if task.state != State::Empty && task.ppid == my_pid {
                have_child = true;
                if task.state == State::Zombie {
                    let result = (task.pid, task.exit_code);
                    pid::free(task.pid);
                    *task = Task::empty();
                    return Some(result);
                }
            }
        }
        if !have_child {
            return None;
        }
        block_on(WAIT_CHILD_KEY);
    }
}

/// Wait for one specific child. Bounded by the caller yielding;
/// returns its exit code once reaped.
pub fn wait_pid(pid_wanted: u64) -> Option<i32> {
    loop {
        let slot = find_slot(pid_wanted)?;
        let task = task_mut(slot);
        if task.state == State::Zombie {
            let code = task.exit_code;
            pid::free(task.pid);
            *task = Task::empty();
            return Some(code);
        }
        block_on(WAIT_CHILD_KEY);
    }
}

/// Measured context-switch cost: ping-pong yields between the
/// caller and a partner task, TSC cycles per switch. A number,
/// not a slogan; compared against nothing until a baseline exists.
pub fn measure_switch_cycles(write: crate::arch_kernel::Writer) -> u64 {
    static PARTNER_DONE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    fn partner(_arg: u64) {
        for _ in 0..500 {
            yield_current();
        }
        PARTNER_DONE.store(1, Ordering::Relaxed);
    }
    let partner_pid = match spawn("switch-bench", partner, 0, 0, Cred::root()) {
        Some(p) => p,
        None => return 0,
    };
    // Bench at equal nice: idle normally runs at nice 19 and would
    // (correctly) lose every vruntime comparison, measuring the
    // timer instead of the switch.
    let me = current_slot();
    let saved_nice = task_mut(me).nice;
    task_mut(me).nice = 0;
    let switches_before = total_switches();
    let tsc_before = arch_time::read_tsc();
    for _ in 0..500 {
        yield_current();
    }
    let tsc_after = arch_time::read_tsc();
    let switches = total_switches() - switches_before;
    let _ = wait_pid(partner_pid);
    task_mut(me).nice = saved_nice;
    if switches == 0 {
        return 0;
    }
    let per_switch = tsc_after.wrapping_sub(tsc_before) / switches;
    write("sched: context switch measured ");
    crate::arch_kernel::write_u64(write, per_switch);
    write(" TSC cycles/switch over ");
    crate::arch_kernel::write_u64(write, switches);
    write(" switches\r\n");
    per_switch
}
