//! Time source, the job of Linux arch/x86/kernel/time.c and tsc.c:
//! read the timestamp counter and check whether it is invariant, so
//! later folders have a clock they can trust.

use super::{write_u64, Writer};
use core::arch::x86_64::{__cpuid, _rdtsc};

pub fn read_tsc() -> u64 {
    // SAFETY: RDTSC is available on every x86_64 CPU.
    unsafe { _rdtsc() }
}

fn invariant_tsc() -> bool {
    // SAFETY: leaf 0x80000007 is guarded by the max extended leaf.
    let max = __cpuid(0x8000_0000).eax;
    if max < 0x8000_0007 {
        return false;
    }
    // SAFETY: leaf exists per the check above.
    let leaf = __cpuid(0x8000_0007);
    leaf.edx & (1 << 8) != 0
}

pub fn report(write: Writer, tsc_delta: u64, ticks: u64) {
    write("time: TSC ");
    write(if invariant_tsc() {
        "invariant"
    } else {
        "not-invariant"
    });
    write(", delta over ");
    write_u64(write, ticks);
    write(" timer ticks = ");
    write_u64(write, tsc_delta);
    write(" cycles\r\n");
}
