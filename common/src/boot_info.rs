//! What the loader hands to the kernel.
//!
//! The kernel starts with no idea what the machine looks like. This structure is the only
//! thing it is told: where its own image is, where the firmware's memory map is, and what
//! each region of that map may be used for. It is written by the loader before boot services
//! are left and read by the kernel after, so both sides must agree on it exactly, field for
//! field, and neither may change it without the other.

/// "FERRUMOS" in ASCII, so a kernel that is handed garbage can tell.
pub const BOOT_INFO_MAGIC: u64 = 0x4645_5252_554d_4f53;
/// Layout version. Bumped whenever a field is added, moved or given a new meaning.
pub const BOOT_INFO_VERSION: u32 = 1;

/// One region of physical memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub base: u64,
    pub length: u64,
    /// One of the `MEMORY_*` values below.
    pub kind: u32,
    pub reserved: u32,
}

/// Free for the kernel to use.
pub const MEMORY_FREE: u32 = 0;
/// Must never be used: firmware-reserved, bad memory, or hardware.
pub const MEMORY_RESERVED: u32 = 1;
/// Reclaimable once the kernel has read the ACPI tables.
pub const MEMORY_ACPI_RECLAIM: u32 = 2;
/// ACPI non-volatile storage: never touch.
pub const MEMORY_ACPI_NVS: u32 = 3;
/// Held by the firmware's own code and data at the time of handoff. Not free yet: the
/// kernel is still running on the page tables and stack the firmware built.
pub const MEMORY_FIRMWARE: u32 = 4;
/// Memory-mapped device space: never treated as RAM.
pub const MEMORY_MMIO: u32 = 5;

/// Translate one UEFI memory type (UEFI 2.10 §7.2) into the kernel's coarser view.
pub fn kind_from_efi(efi_type: u32) -> u32 {
    match efi_type {
        7 | 14 => MEMORY_FREE,               // conventional, persistent
        9 => MEMORY_ACPI_RECLAIM,            // ACPI reclaimable
        10 => MEMORY_ACPI_NVS,               // ACPI NVS
        11 | 12 => MEMORY_MMIO,              // memory-mapped I/O, I/O port space
        1 | 2 | 3 | 4 | 5 | 6 => MEMORY_FIRMWARE, // loader and boot services code/data
        _ => MEMORY_RESERVED,                // reserved, unusable, pal, unaccepted, unknown
    }
}

/// The handoff structure. Lives in memory the kernel is told about, at a fixed address
/// passed in the first argument register.
#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    pub reserved: u32,
    /// Physical address of the first `MemoryRegion`.
    pub memory_map: u64,
    /// How many regions there are.
    pub memory_map_len: u64,
    /// Physical address of the kernel image as loaded.
    pub kernel_base: u64,
    /// Bytes of kernel image.
    pub kernel_size: u64,
    /// Physical address of this structure, so the kernel can find its own copy.
    pub self_address: u64,
}

impl BootInfo {
    pub fn memory_regions(&self) -> &[MemoryRegion] {
        if self.memory_map == 0 || self.memory_map_len == 0 {
            return &[];
        }
        unsafe {
            core::slice::from_raw_parts(
                self.memory_map as *const MemoryRegion,
                self.memory_map_len as usize,
            )
        }
    }
}
