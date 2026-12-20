//! CPU identification, the job of Linux arch/x86/kernel/cpu/:
//! read CPUID, name the vendor, family/model, and the feature bits the
//! rest of the kernel depends on.

use super::{write_u64, Writer};
use core::arch::x86_64::__cpuid;

pub struct CpuInfo {
    pub vendor: [u8; 12],
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub features_edx: u32,
    pub features_ecx: u32,
}

pub fn info() -> CpuInfo {
    // SAFETY: CPUID is unprivileged and always present on x86_64.
    let leaf0 = __cpuid(0);
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());

    // SAFETY: leaf 1 exists on every x86_64 CPU.
    let leaf1 = __cpuid(1);
    let base_family = (leaf1.eax >> 8) & 0xF;
    let base_model = (leaf1.eax >> 4) & 0xF;
    let family = if base_family == 0xF {
        base_family + ((leaf1.eax >> 20) & 0xFF)
    } else {
        base_family
    };
    let model = if base_family == 0x6 || base_family == 0xF {
        base_model + (((leaf1.eax >> 16) & 0xF) << 4)
    } else {
        base_model
    };

    CpuInfo {
        vendor,
        family,
        model,
        stepping: leaf1.eax & 0xF,
        features_edx: leaf1.edx,
        features_ecx: leaf1.ecx,
    }
}

pub fn has_apic(features_edx: u32) -> bool {
    features_edx & (1 << 9) != 0
}

pub fn identify(write: Writer) -> bool {
    let cpu = info();
    write("cpu: vendor ");
    // SAFETY: vendor bytes come from CPUID and are printable ASCII on
    // real hardware; invalid sequences would only garble this line.
    write(unsafe { core::str::from_utf8_unchecked(&cpu.vendor) });
    write(" family ");
    write_u64(write, u64::from(cpu.family));
    write(" model ");
    write_u64(write, u64::from(cpu.model));
    write(" stepping ");
    write_u64(write, u64::from(cpu.stepping));
    if cpu.features_ecx & (1 << 31) != 0 {
        write(" hypervisor");
    }
    write("\r\n");
    cpu.vendor.iter().any(|&b| b != 0)
}
