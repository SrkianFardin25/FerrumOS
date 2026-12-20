//! FerrumOS core kernel folder (kernel/).
//!
//! In Linux this folder is the heart: scheduler and tasks
//! (sched/), process creation and exit (fork.c, exit.c), signals
//! (signal.c), PIDs (pid.c), kernel threads (kthread.c),
//! credentials and capabilities (cred.c, capability.c), time and
//! timers (time/), locking (locking/), printk (printk/), softirqs
//! (softirq.c), workqueues (workqueue.c), futexes (futex/), RCU
//! (rcu/), the generic IRQ layer (irq/), syscall entry (entry/)
//! and panic (panic.c). Our own Rust version does those jobs for
//! real on the one CPU we boot: tasks on their own stacks, vruntime
//! fairness, sleeping/waking on the PIT, signals with cred checks,
//! blocking mutexes, timers, a worker thread, futex wait/wake, RCU
//! grace periods and a validated syscall dispatch — each proved in
//! the boot output below, with measured numbers where we claim
//! speed. Nothing is copied file by file.
//!
//! Parked with reasons in PROGRESS.md: user processes and
//! fork/exec (need mm/ + fs/), bpf/, cgroup/, module/, trace/,
//! livepatch/ and friends (need fs/, mm/ or user space first).

pub mod capability;
pub mod cred;
pub mod entry;
pub mod exit;
pub mod fork;
pub mod futex;
pub mod irq;
pub mod kthread;
pub mod locking;
pub mod panic;
pub mod pid;
pub mod printk;
pub mod rcu;
pub mod sched;
pub mod signal;
pub mod softirq;
pub mod time;
pub mod workqueue;

use crate::arch_kernel::{write_u64, Writer};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

fn report(write: Writer, name: &str, ok: bool) -> bool {
    write("kernel: ");
    write(name);
    write(if ok { " OK\r\n" } else { " FAILED\r\n" });
    ok
}

// --- fairness workers -------------------------------------------------
static FAIR_STOP: AtomicBool = AtomicBool::new(false);
static FAIR_COUNTS: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

fn fair_worker(arg: u64) {
    while !FAIR_STOP.load(Ordering::Relaxed) {
        FAIR_COUNTS[arg as usize].fetch_add(1, Ordering::Relaxed);
        sched::yield_current();
    }
}

fn test_fairness(write: Writer) -> bool {
    FAIR_STOP.store(false, Ordering::Relaxed);
    let nices = [-5i8, 0, 5];
    let mut pids = [0u64; 3];
    for (i, nice) in nices.iter().enumerate() {
        match sched::spawn("fair-worker", fair_worker, i as u64, *nice, cred::Cred::root()) {
            Some(p) => pids[i] = p,
            None => return report(write, "sched fairness spawn", false),
        }
    }
    sched::sleep_ticks(30);
    FAIR_STOP.store(true, Ordering::Relaxed);
    let yields_seen = sched::task_yields(pids[0]);
    let _ = sched::task_state(pids[0]);
    for _ in pids {
        let _ = exit::wait(); // wait(): reap any child, Linux style
    }
    let _ = yields_seen;
    let counts = [
        FAIR_COUNTS[0].load(Ordering::Relaxed),
        FAIR_COUNTS[1].load(Ordering::Relaxed),
        FAIR_COUNTS[2].load(Ordering::Relaxed),
    ];
    write("sched: vruntime fairness nice -5/0/5 ran ");
    write_u64(write, counts[0]);
    write("/");
    write_u64(write, counts[1]);
    write("/");
    write_u64(write, counts[2]);
    write(" times in 30 ticks\r\n");
    // Weight ratio is about 9:3:1; require ordering and a clear
    // priority effect, not an exact ratio (timer granularity).
    report(
        write,
        "sched fairness (priority gets more CPU)",
        counts[0] > counts[1] && counts[1] > counts[2] && counts[0] > counts[2] * 2,
    )
}

// --- signals ----------------------------------------------------------
static SIG_READY: AtomicBool = AtomicBool::new(false);
static SIG_UNBLOCK: AtomicBool = AtomicBool::new(false);
static SIG_USR1: AtomicU64 = AtomicU64::new(0);
static SIG_USR2: AtomicU64 = AtomicU64::new(0);

fn on_usr1(_sig: u64) {
    SIG_USR1.fetch_add(1, Ordering::Relaxed);
}
fn on_usr2(_sig: u64) {
    SIG_USR2.fetch_add(1, Ordering::Relaxed);
}

fn signal_child(_arg: u64) {
    signal::set_handler(signal::SIGUSR1, on_usr1);
    signal::set_handler(signal::SIGUSR2, on_usr2);
    signal::block_signal(signal::SIGUSR2);
    SIG_READY.store(true, Ordering::Relaxed);
    let mut guard = 0u64;
    while SIG_USR2.load(Ordering::Relaxed) == 0 && guard < 1_000_000 {
        if SIG_UNBLOCK.load(Ordering::Relaxed) {
            signal::unblock_signal(signal::SIGUSR2);
        }
        guard += 1;
        sched::yield_current();
    }
    exit::do_exit(42);
}

fn sleeper_child(_arg: u64) {
    loop {
        sched::sleep_ticks(5);
    }
}

fn test_signals(write: Writer) -> bool {
    let child = match kthread::create("signal-child", signal_child, 0) {
        Some(p) => p,
        None => return report(write, "signal spawn", false),
    };
    let mut guard = 0;
    while !SIG_READY.load(Ordering::Relaxed) && guard < 1000 {
        guard += 1;
        sched::sleep_ticks(1);
    }
    let sent1 = signal::send_signal(child, signal::SIGUSR1);
    let sent2 = signal::send_signal(child, signal::SIGUSR2);
    sched::sleep_ticks(3);
    let blocked_held = SIG_USR1.load(Ordering::Relaxed) == 1 && SIG_USR2.load(Ordering::Relaxed) == 0;
    SIG_UNBLOCK.store(true, Ordering::Relaxed);
    let code = exit::wait_pid(child);
    let delivered = SIG_USR2.load(Ordering::Relaxed) == 1 && code == Some(42);

    // Default action: SIGTERM kills a sleeping task, exit 128+15.
    let victim = kthread::create("term-victim", sleeper_child, 0);
    let term_code = match victim {
        Some(p) => {
            sched::sleep_ticks(2);
            let _ = signal::send_signal(p, signal::SIGTERM);
            exit::wait_pid(p)
        }
        None => None,
    };
    // Cred check: an unprivileged user may not signal root's task.
    let mut dropped = cred::Cred::root();
    dropped.drop_caps(capability::CAP_KILL);
    let drop_ok = !dropped.has_cap(capability::CAP_KILL)
        && dropped.has_cap(capability::CAP_SYS_ADMIN);
    let user = cred::Cred::user(1000, 1000);
    let cred_ok = !user.may_signal(&cred::Cred::root())
        && cred::Cred::root().may_signal(&user)
        && user.may_signal(&cred::Cred::user(1000, 1000))
        && drop_ok;
    report(
        write,
        "signals (handler, blocked, SIGTERM=143, cred check)",
        sent1 && sent2 && blocked_held && delivered && term_code == Some(143) && cred_ok,
    )
}

// --- locking, futex, completion ---------------------------------------
static TEST_MUTEX: locking::Mutex<u64> = locking::Mutex::new(0);
static MUTEX_HELD: AtomicBool = AtomicBool::new(false);

fn mutex_holder(_arg: u64) {
    let mut guard = TEST_MUTEX.lock();
    *guard += 1;
    MUTEX_HELD.store(true, Ordering::Relaxed);
    sched::sleep_ticks(6);
    drop(guard);
}

static FUTEX_WORD: AtomicU32 = AtomicU32::new(0);
static FUTEX_WOKE: AtomicBool = AtomicBool::new(false);

fn futex_waiter(_arg: u64) {
    let blocked = futex::futex_wait(&FUTEX_WORD, 0);
    FUTEX_WOKE.store(blocked, Ordering::Relaxed);
    exit::do_exit(7);
}

fn test_locking(write: Writer) -> bool {
    // Spinlock: held means try_lock fails, released means it works.
    let spin = locking::SpinLock::new(41u64);
    let spin_ok = {
        let mut guard = spin.lock();
        *guard += 1;
        let contended = spin.try_lock().is_none();
        drop(guard);
        contended && spin.try_lock().map(|g| *g).unwrap_or(0) == 42
    };

    let holder = kthread::create("mutex-holder", mutex_holder, 0);
    let mut guard = 0;
    while !MUTEX_HELD.load(Ordering::Relaxed) && guard < 1000 {
        guard += 1;
        sched::sleep_ticks(1);
    }
    let locked_seen = TEST_MUTEX.is_locked();
    let start = sched::now_ticks();
    let value = {
        let guard = TEST_MUTEX.lock(); // blocks until holder unlocks
        *guard
    };
    let waited = sched::now_ticks() - start;
    if let Some(p) = holder {
        let _ = exit::wait_pid(p);
    }

    let waiter = kthread::create("futex-waiter", futex_waiter, 0);
    sched::sleep_ticks(2);
    FUTEX_WORD.store(1, Ordering::SeqCst);
    let woken = futex::futex_wake(&FUTEX_WORD, 1);
    let waiter_code = waiter.and_then(exit::wait_pid);

    write("locking: mutex waiter blocked ");
    write_u64(write, waited);
    write(" ticks, futex woke ");
    write_u64(write, woken);
    write("\r\n");
    report(
        write,
        "locking (spinlock, blocking mutex, futex)",
        spin_ok && locked_seen && value == 1 && waited >= 3 && woken == 1 && FUTEX_WOKE.load(Ordering::Relaxed)
            && waiter_code == Some(7),
    )
}

// --- timers, softirq, workqueue, rcu ----------------------------------
static TIMER_FIRED: AtomicBool = AtomicBool::new(false);
static SOFTIRQ_RAN: AtomicBool = AtomicBool::new(false);
static WORK_SUM: AtomicU64 = AtomicU64::new(0);
static RCU_RAN: AtomicBool = AtomicBool::new(false);

fn on_timer(_arg: u64) {
    TIMER_FIRED.store(true, Ordering::Relaxed);
    softirq::raise(softirq::TASKLET_SOFTIRQ);
}
fn on_tasklet() {
    SOFTIRQ_RAN.store(true, Ordering::Relaxed);
}
fn on_work(arg: u64) {
    WORK_SUM.fetch_add(arg, Ordering::Relaxed);
}
fn on_rcu(_arg: u64) {
    RCU_RAN.store(true, Ordering::Relaxed);
}

static WORK_DONE: locking::Completion = locking::Completion::new();
static STOP_FLAG: kthread::StopFlag = kthread::StopFlag::new();

fn stoppable(_arg: u64) {
    while !STOP_FLAG.should_stop() {
        sched::sleep_ticks(1);
    }
    WORK_DONE.complete();
}

fn test_async(write: Writer) -> bool {
    softirq::register(softirq::TASKLET_SOFTIRQ, on_tasklet);
    let armed = time::add_timer(5, on_timer, 0);
    sched::sleep_ticks(10);
    let timer_ok = armed && TIMER_FIRED.load(Ordering::Relaxed) && SOFTIRQ_RAN.load(Ordering::Relaxed);

    let before = workqueue::executed_count();
    let queued = workqueue::queue_work(on_work, 10)
        && workqueue::queue_work(on_work, 20)
        && workqueue::queue_work(on_work, 12);
    workqueue::flush();
    let work_ok = queued
        && WORK_SUM.load(Ordering::Relaxed) == 42
        && workqueue::executed_count() - before == 3;

    rcu::read_lock();
    let queued_rcu = rcu::call_rcu(on_rcu, 0);
    for _ in 0..40 {
        sched::yield_current();
    }
    let held_by_reader = !RCU_RAN.load(Ordering::Relaxed);
    rcu::read_unlock();
    rcu::synchronize_rcu();
    let rcu_ok = queued_rcu && held_by_reader && RCU_RAN.load(Ordering::Relaxed);

    let stoppable_pid = kthread::create("stoppable", stoppable, 0);
    sched::sleep_ticks(2);
    STOP_FLAG.request_stop();
    WORK_DONE.wait();
    let stop_ok = WORK_DONE.is_done()
        && stoppable_pid.and_then(exit::wait_pid).is_some();

    report(
        write,
        "timers+softirq, workqueue flush, RCU grace period, kthread stop",
        timer_ok && work_ok && rcu_ok && stop_ok,
    )
}

// --- fork, pid, entry --------------------------------------------------
fn fork_child(_arg: u64) {
    let cred = sched::current_cred();
    if cred.uid == 1000 && cred.caps == 0 {
        exit::do_exit(10);
    } else {
        exit::do_exit(99);
    }
}

fn user_parent(_arg: u64) {
    match fork::kernel_fork("fork-child", fork_child, 0) {
        Some(child) => {
            let code = exit::wait_pid(child).unwrap_or(-1);
            exit::do_exit(code);
        }
        None => exit::do_exit(98),
    }
}

fn test_fork_pid_entry(write: Writer) -> bool {
    // Child inherits the parent's cred exactly (uid 1000, no caps).
    let parent = sched::spawn(
        "user-parent",
        user_parent,
        0,
        0,
        cred::Cred::user(1000, 1000),
    );
    let fork_code = parent.and_then(exit::wait_pid);

    let p1 = pid::alloc();
    let p2 = pid::alloc();
    let pid_ok = match (p1, p2) {
        (Some(a), Some(b)) if a != b && pid::in_use(a) => {
            pid::free(a);
            let reused = pid::alloc();
            let ok = reused.is_some();
            if let Some(r) = reused {
                pid::free(r);
            }
            pid::free(b);
            ok && !pid::in_use(b)
        }
        _ => false,
    };

    let getpid_ok = entry::syscall(entry::SYS_GETPID, 0, 0, 0) == sched::current_pid() as i64;
    let enosys_ok = entry::syscall(9999, 0, 0, 0) == entry::ENOSYS;
    let esrch_ok = entry::syscall(entry::SYS_KILL, 3999, signal::SIGTERM, 0) == entry::ESRCH;
    let write_ok = entry::syscall(
        entry::SYS_WRITE,
        1,
        "entry: sys_write through the syscall door\r\n".as_ptr() as u64,
        43,
    ) == 43;
    report(
        write,
        "fork cred inheritance, pid alloc/free, syscall entry",
        fork_code == Some(10) && pid_ok && getpid_ok && enosys_ok && esrch_ok && write_ok,
    )
}

/// Bring up kernel/: idle task, printk, worker thread, then prove
/// every subsystem in boot output. True only if all of it held.
pub fn init(write: Writer) -> bool {
    write("FerrumOS kernel: kernel/\r\n");
    printk::init(write);
    sched::init_idle();
    // Timer interrupts drive sleeping/waking from here on; the IRQ
    // stub only counts ticks, so leaving them on across cooperative
    // context switches is safe.
    crate::arch_kernel::setup::enable_interrupts();
    let mut ok = true;
    ok &= report(write, "printk ring + idle task pid 0", sched::current_pid() == 0);
    ok &= report(write, "workqueue worker kthread", workqueue::init());
    ok &= test_fairness(write);
    ok &= test_signals(write);
    ok &= test_locking(write);
    ok &= test_async(write);
    ok &= test_fork_pid_entry(write);
    let switch_cycles = sched::measure_switch_cycles(write);
    ok &= report(write, "context switch measured > 0 cycles", switch_cycles > 0);
    write("kernel: timer IRQs ");
    write_u64(write, irq::count(&irq::TIMER));
    write(", spurious ");
    write_u64(write, irq::spurious_count());
    write(", printk messages ");
    write_u64(write, printk::message_count());
    write(", keyboard IRQs ");
    write_u64(write, irq::count(&irq::KEYBOARD));
    write(" (");
    write(irq::KEYBOARD.name);
    write("), printk bytes ");
    write_u64(write, printk::bytes_buffered());
    write(", pids in use ");
    write_u64(write, pid::allocated_count());
    write(", syscalls ");
    write_u64(write, entry::call_count());
    write(", softirqs raised/run ");
    write_u64(write, softirq::raised_count());
    write("/");
    write_u64(write, softirq::run_count());
    write(", rcu callbacks ");
    write_u64(write, rcu::completed_count());
    write(", timers pending ");
    write_u64(write, time::pending_timers());
    write(", uptime ms ");
    write_u64(write, time::monotonic_ms());
    write(", jiffies ");
    write_u64(write, time::jiffies());
    write("\r\n");
    write(if ok { "kernel/ OK\r\n" } else { "kernel/ FAIL\r\n" });
    ok
}
