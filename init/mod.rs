//! FerrumOS init folder (init/).
//!
//! In Linux this folder is start_kernel: it prints the banner, brings
//! up the architecture, runs the ordered initcall levels, calibrates
//! the delay loop, mounts the root filesystem, unpacks the initramfs
//! and finally hands over to the idle task (rest_init). Our own Rust
//! version does the same jobs that can honestly run today, in the
//! same order, joined to arch/x86/boot/ and arch/x86/kernel/:
//! banner, CPU core, boot task, initcall levels, delay calibration,
//! parked mount/initramfs stages, and the idle loop. Nothing here is
//! copied file by file.

pub mod calibrate;
pub mod do_mounts;
pub mod init_task;
pub mod initramfs;
pub mod version;

use crate::arch_kernel::{idt, irq, write_u64, Writer};
use core::sync::atomic::Ordering;

/// One ordered initcall, like Linux's initcall levels: a name and the
/// function to run. Returning false fails the whole boot loudly.
struct Initcall {
    level: &'static str,
    name: &'static str,
    run: fn(Writer) -> bool,
}

fn do_one_initcall(write: Writer, call: &Initcall) -> bool {
    write("initcall ");
    write(call.level);
    write(": ");
    write(call.name);
    write("\r\n");
    let ok = (call.run)(write);
    if !ok {
        write("initcall FAILED: ");
        write(call.name);
        write("\r\n");
    }
    ok
}

/// The idle loop, the job of Linux rest_init/cpu_startup_entry: the
/// boot task idles and timer interrupts keep arriving. Bounded here
/// so the QEMU harness can prove it and exit; the never-returning
/// idle arrives with the scheduler in kernel/.
fn idle_loop(write: Writer) -> bool {
    let start = idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed);
    for _ in 0..5 {
        init_task::note_idle_iteration();
        core::hint::spin_loop();
    }
    let end = irq::wait_for_timer_ticks(write, start + 5);
    let ok = end >= start + 5 && init_task::idle_iterations() >= 5;
    write("idle: swapper/0 idled, timer ticks now ");
    write_u64(write, end);
    write(if ok { "\r\n" } else { " IDLE FAILED\r\n" });
    ok
}

/// start_kernel: join boot and CPU core, run every stage in order,
/// and report true only when every stage that ran proved itself.
/// Parked stages (do_mounts, initramfs) report as parked and are
/// never counted as passed.
pub fn start_kernel(write: Writer, system_table: usize) -> bool {
    write("FerrumOS init: init/\r\n");
    version::print_banner(write);

    // Architecture bring-up first, as in Linux (arch/x86/kernel/).
    if !crate::arch_kernel::init(write, system_table) {
        write("init/ FAIL: arch bring-up failed\r\n");
        return false;
    }

    let initcalls = [
        Initcall {
            level: "early",
            name: "init_task",
            run: init_task::init,
        },
        Initcall {
            level: "core",
            name: "calibrate_delay",
            run: calibrate::calibrate_delay,
        },
    ];
    for call in &initcalls {
        if !do_one_initcall(write, call) {
            write("init/ FAIL\r\n");
            return false;
        }
    }

    // Memory management before the core kernel, as in Linux
    // (mm_init runs before sched_init): buddy + slab allocators,
    // our own page tables, demand paging.
    if !crate::mm::init(write, system_table) {
        write("init/ FAIL: mm/ bring-up failed\r\n");
        return false;
    }

    // Core kernel: scheduler, tasks, signals, locking, timers.
    if !crate::kernel::init(write) {
        write("init/ FAIL: kernel/ bring-up failed\r\n");
        return false;
    }

    // Parked until fs/, mm/ and usr/ exist. Reported, not faked.
    initramfs::populate_rootfs(write);
    do_mounts::prepare_namespace(write);

    if calibrate::cycles_per_second() == 0 {
        write("init/ FAIL: no calibrated delay\r\n");
        return false;
    }
    if !idle_loop(write) {
        write("init/ FAIL: idle loop\r\n");
        return false;
    }
    write("init/ OK (do_mounts and initramfs parked)\r\n");
    true
}
