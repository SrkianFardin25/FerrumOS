//! Local APIC probe, the job of Linux arch/x86/kernel/apic/: confirm
//! the CPU has a local APIC and read where firmware mapped it. We do
//! not reprogram it yet; the legacy PIC (irq.rs) delivers interrupts
//! for this folder, and the APIC takes over with drivers/ later.

use super::{cpu, write_hex, Writer};

const IA32_APIC_BASE_MSR: u32 = 0x1B;

fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: IA32_APIC_BASE exists on every CPU with an APIC, which
    // the caller checks via CPUID before reading it.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
        )
    };
    (u64::from(high) << 32) | u64::from(low)
}

pub fn probe(write: Writer) -> bool {
    let info = cpu::info();
    if !cpu::has_apic(info.features_edx) {
        write("apic: not present\r\n");
        return false;
    }
    let base_msr = read_msr(IA32_APIC_BASE_MSR);
    let base = base_msr & 0xFFFF_F000;
    let enabled = base_msr & (1 << 11) != 0;
    let bootstrap = base_msr & (1 << 8) != 0;
    write("apic: local APIC base ");
    write_hex(write, base);
    write(if enabled { " enabled" } else { " disabled" });
    write(if bootstrap { " bootstrap-cpu" } else { "" });
    write("\r\n");
    base != 0
}
