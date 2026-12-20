//! Delay calibration, the job of Linux init/calibrate.c: measure how
//! fast this CPU actually runs so later code can delay honestly.
//! Linux measures loops-per-jiffy; we measure TSC cycles per PIT tick
//! (the PIT runs at 100 Hz from arch/x86/kernel/), which gives cycles
//! per second directly.

use crate::arch_kernel::{idt, irq, time, write_u64, Writer};
use core::sync::atomic::{AtomicU64, Ordering};

static CYCLES_PER_SECOND: AtomicU64 = AtomicU64::new(0);

pub fn cycles_per_second() -> u64 {
    CYCLES_PER_SECOND.load(Ordering::Relaxed)
}

/// Measure TSC rate over 10 PIT ticks (0.1 s at 100 Hz). Returns true
/// only if the timer really delivered and the TSC really advanced.
pub fn calibrate_delay(write: Writer) -> bool {
    let start_tick = idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed);
    let start_tsc = time::read_tsc();
    let end_tick = irq::wait_for_timer_ticks(write, start_tick + 10);
    let end_tsc = time::read_tsc();

    let ticks = end_tick.saturating_sub(start_tick);
    let cycles = end_tsc.wrapping_sub(start_tsc);
    if ticks < 10 || cycles == 0 {
        write("calibrate: FAILED, timer or TSC did not advance\r\n");
        return false;
    }
    // 100 ticks per second, so cycles/sec = cycles * 100 / ticks.
    let rate = cycles.saturating_mul(100) / ticks;
    CYCLES_PER_SECOND.store(rate, Ordering::Relaxed);
    write("calibrate: TSC ");
    write_u64(write, rate);
    write(" cycles/sec over ");
    write_u64(write, ticks);
    write(" PIT ticks\r\n");
    rate > 0
}
