//! FPU setup check, the job of Linux arch/x86/kernel/fpu/: confirm the
//! floating point / SSE unit exists and the control registers let the
//! kernel use it. UEFI already enabled it; we verify, not assume.

use super::{cpu, write_hex, Writer};

fn read_cr0() -> u64 {
    let value: u64;
    // SAFETY: reading CR0 is a privileged but side-effect-free read in
    // ring 0, which is where the boot code runs.
    unsafe { core::arch::asm!("mov {}, cr0", out(reg) value) };
    value
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: same as CR0, a side-effect-free ring-0 read.
    unsafe { core::arch::asm!("mov {}, cr4", out(reg) value) };
    value
}

pub fn init(write: Writer) -> bool {
    let info = cpu::info();
    let has_fpu = info.features_edx & 1 != 0;
    let has_sse = info.features_edx & (1 << 25) != 0;
    let has_sse2 = info.features_edx & (1 << 26) != 0;
    let cr0 = read_cr0();
    let cr4 = read_cr4();
    // CR4.OSFXSR (bit 9) and CR4.OSXMMEXCPT (bit 10) gate SSE use.
    let osfxsr = cr4 & (1 << 9) != 0;
    let osxmmexcpt = cr4 & (1 << 10) != 0;
    // CR0.EM (bit 2) set would mean FPU emulation; must be clear.
    let emulation = cr0 & (1 << 2) != 0;

    write("fpu: ");
    write(if has_fpu { "fpu " } else { "no-fpu " });
    write(if has_sse { "sse " } else { "no-sse " });
    write(if has_sse2 { "sse2 " } else { "no-sse2 " });
    write("cr0 ");
    write_hex(write, cr0);
    write(" cr4 ");
    write_hex(write, cr4);
    write("\r\n");

    has_fpu && has_sse && has_sse2 && osfxsr && osxmmexcpt && !emulation
}
