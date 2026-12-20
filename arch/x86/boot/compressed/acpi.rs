// SPDX-License-Identifier: GPL-2.0
//! Rust conversion of Linux 7.3.10 `arch/x86/boot/compressed/acpi.c`.
//!
//! Finds the ACPI RSDP (from boot params, EFI config tables, or the BIOS
//! EBDA / upper-memory scan) and, for `CONFIG_RANDOMIZE_BASE` +
//! `CONFIG_MEMORY_HOTREMOVE`, parses the SRAT to cache immovable memory
//! regions.
//!
//! Neighbouring files (`efi.c`, `cmdline.c`, `error.c`, `misc.h`) are not
//! converted yet, so their services arrive as injected closures / values
//! instead of direct calls. The decision logic, constants, table offsets
//! and error paths match the C original. One deliberate safety difference:
//! the RSDP scan never reads past the supplied memory window, where the C
//! code could read past `length` for a signature near the end.

/// Longest parameter of `acpi=` is `copy_dsdt`, plus a terminating NUL.
pub const MAX_ACPI_ARG_LENGTH: usize = 10;

/// `MAX_NUMNODES` is `1 << CONFIG_NODES_SHIFT`; x86_64 defaults the shift
/// to 6 (`arch/x86/Kconfig`).
pub const MAX_NUMNODES: usize = 1 << 6;

/// Immovable memory region (`struct mem_vector` in `misc.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemVector {
    /// Start address of the region.
    pub start: u64,
    /// Size of the region in bytes.
    pub size: u64,
}

/// Immovable memory regions. Max amount is `MAX_NUMNODES * 2`.
pub static mut IMMOVABLE_MEM: [MemVector; MAX_NUMNODES * 2] =
    [MemVector { start: 0, size: 0 }; MAX_NUMNODES * 2];

/// EFI GUID, as laid out by `EFI_GUID()` in `efi.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfiGuid(pub u32, pub u16, pub u16, pub [u8; 8]);

/// ACPI 1.0 table GUID.
pub const ACPI_TABLE_GUID: EfiGuid = EfiGuid(
    0xeb9d_2d30,
    0x2d88,
    0x11d3,
    [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
/// ACPI 2.0 table GUID, preferred: it has more features.
pub const ACPI_20_TABLE_GUID: EfiGuid = EfiGuid(
    0x8868_e871,
    0xe4f1,
    0x11d3,
    [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
);

/// Physical address of the EBDA segment pointer (`ACPI_EBDA_PTR_LOCATION`).
pub const ACPI_EBDA_PTR_LOCATION: u64 = 0x0000_040e;
/// EBDA search window size in bytes.
pub const ACPI_EBDA_WINDOW_SIZE: usize = 1024;
/// Base of the upper-memory RSDP search window.
pub const ACPI_HI_RSDP_WINDOW_BASE: u64 = 0x000e_0000;
/// Size of the upper-memory RSDP search window.
pub const ACPI_HI_RSDP_WINDOW_SIZE: usize = 0x0002_0000;
/// RSDP scan step: signatures sit on 16-byte boundaries.
pub const ACPI_RSDP_SCAN_STEP: usize = 16;
/// ACPI 1.0 RSDP checksum length.
pub const ACPI_RSDP_CHECKSUM_LENGTH: usize = 20;
/// ACPI 2.0+ RSDP extended checksum length.
pub const ACPI_RSDP_XCHECKSUM_LENGTH: usize = 36;
/// RSDP signature.
pub const ACPI_SIG_RSDP: &[u8; 8] = b"RSD PTR ";

/// Search EFI config tables for the RSDP, preferring ACPI 2.0.
///
/// `find_vendor_table` stands in for `efi_find_vendor_table()` from the
/// not-yet-converted `efi.c`; it returns 0 when a GUID is absent.
/// Returns 0 (after the C code's debug message) when neither is found.
pub fn efi_find_rsdp_addr(find_vendor_table: impl Fn(EfiGuid) -> u64) -> u64 {
    let rsdp_addr = find_vendor_table(ACPI_20_TABLE_GUID);
    if rsdp_addr != 0 {
        return rsdp_addr;
    }
    // No ACPI_20_TABLE_GUID found, fallback to ACPI_TABLE_GUID.
    find_vendor_table(ACPI_TABLE_GUID)
}

/// Wrapping byte sum, exactly as the C `compute_checksum`.
pub fn compute_checksum(buffer: &[u8]) -> u8 {
    buffer.iter().fold(0u8, |sum, b| sum.wrapping_add(*b))
}

/// Search a block of memory for the RSDP signature.
///
/// Returns the offset of a valid RSDP within `mem`, or `None`. Both the
/// signature and checksum must be correct; the extended checksum is also
/// checked when the revision is >= 2.
pub fn scan_mem_for_rsdp(mem: &[u8]) -> Option<usize> {
    let mut address = 0usize;
    while address < mem.len() {
        let rsdp = &mem[address..];
        // BAD signature, or too short to hold an ACPI 1.0 RSDP.
        if rsdp.len() >= ACPI_RSDP_CHECKSUM_LENGTH && &rsdp[..8] == ACPI_SIG_RSDP {
            let revision = rsdp[15];
            let standard_ok =
                compute_checksum(&rsdp[..ACPI_RSDP_CHECKSUM_LENGTH]) == 0;
            let extended_ok = revision < 2
                || (rsdp.len() >= ACPI_RSDP_XCHECKSUM_LENGTH
                    && compute_checksum(&rsdp[..ACPI_RSDP_XCHECKSUM_LENGTH]) == 0);
            if standard_ok && extended_ok {
                return Some(address);
            }
        }
        address += ACPI_RSDP_SCAN_STEP;
    }
    None
}

/// Search for the RSDP address in the EBDA, then upper memory.
///
/// `ebda_segment` is the u16 read from `ACPI_EBDA_PTR_LOCATION`;
/// `ebda` and `hi_window` are the memory windows the C code scans at the
/// derived EBDA address and at `ACPI_HI_RSDP_WINDOW_BASE`.
pub fn bios_get_rsdp_addr(ebda_segment: u16, ebda: &[u8], hi_window: &[u8]) -> u64 {
    // Get the location of the Extended BIOS Data Area (EBDA).
    let address = u64::from(ebda_segment) << 4;
    // Search EBDA paragraphs (EBDA is required to be a minimum of 1K).
    if address > 0x400 {
        if let Some(offset) = scan_mem_for_rsdp(&ebda[..ebda.len().min(ACPI_EBDA_WINDOW_SIZE)]) {
            return address + offset as u64;
        }
    }
    // Search upper memory: 16-byte boundaries in E0000h-FFFFFh.
    if let Some(offset) =
        scan_mem_for_rsdp(&hi_window[..hi_window.len().min(ACPI_HI_RSDP_WINDOW_SIZE)])
    {
        return ACPI_HI_RSDP_WINDOW_BASE + offset as u64;
    }
    0
}

/// Return the RSDP address on success, otherwise 0.
///
/// Order matches the C code: boot params first, then EFI, then BIOS.
pub fn get_rsdp_addr(
    boot_params_acpi_rsdp_addr: u64,
    efi_get_rsdp_addr: impl Fn() -> u64,
    bios_get_rsdp_addr: impl Fn() -> u64,
) -> u64 {
    let mut pa = boot_params_acpi_rsdp_addr;
    if pa == 0 {
        pa = efi_get_rsdp_addr();
    }
    if pa == 0 {
        pa = bios_get_rsdp_addr();
    }
    pa
}

/// Max length of a 64-bit hex address string: `0x` + 16 digits + NUL.
pub const MAX_ADDR_LEN: usize = 19;

/// Parse the `acpi_rsdp=` command-line value (`CONFIG_KEXEC_CORE` path).
///
/// `val` is what `cmdline_find_option("acpi_rsdp", ...)` returned, or
/// `None` when absent. Values that do not fit `MAX_ADDR_LEN` (including
/// the NUL) are ignored, as are unparsable values; both yield 0.
pub fn get_cmdline_acpi_rsdp(val: Option<&str>) -> u64 {
    let Some(val) = val else { return 0 };
    if val.len() >= MAX_ADDR_LEN {
        // warn("acpi_rsdp= value too long; ignoring")
        return 0;
    }
    let digits = val
        .strip_prefix("0x")
        .or_else(|| val.strip_prefix("0X"))
        .unwrap_or(val);
    u64::from_str_radix(digits, 16).unwrap_or(0)
}

/// SRAT signature.
pub const ACPI_SIG_SRAT: &[u8; 4] = b"SRAT";
/// `sizeof(struct acpi_table_header)`.
pub const ACPI_TABLE_HEADER_SIZE: usize = 36;
/// RSDT entry size (`sizeof(u32)`).
pub const ACPI_RSDT_ENTRY_SIZE: usize = 4;
/// XSDT entry size (`sizeof(u64)`).
pub const ACPI_XSDT_ENTRY_SIZE: usize = 8;

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    Some(u64::from_le_bytes(buf))
}

/// Choose the root table (XSDT preferred) and entry size from an RSDP,
/// honouring `acpi=rsdt` forcing the RSDT. Returns `(address, entry_size)`,
/// or `(0, _)` when the RSDP names no root table.
pub fn rsdp_root_table(rsdp: &[u8], force_rsdt: bool) -> (u64, usize) {
    // struct acpi_table_rsdp: revision at 15, rsdt at 16, xsdt at 24.
    let revision = rsdp.get(15).copied().unwrap_or(0);
    let rsdt = u64::from(read_u32_le(rsdp, 16).unwrap_or(0));
    let xsdt = read_u64_le(rsdp, 24).unwrap_or(0);
    if !force_rsdt && xsdt != 0 && revision > 1 {
        (xsdt, ACPI_XSDT_ENTRY_SIZE)
    } else {
        (rsdt, ACPI_RSDT_ENTRY_SIZE)
    }
}

/// Compute the SRAT address from the RSDP.
///
/// `read_table` stands in for dereferencing a physical address: it returns
/// the table bytes at that address, or `None`. Returns 0 when there is no
/// RSDP, no root table, a malformed root table, or no SRAT entry.
pub fn get_acpi_srat_table<'a>(
    rsdp: Option<&[u8]>,
    force_rsdt: bool,
    read_table: impl Fn(u64) -> Option<&'a [u8]>,
) -> u64 {
    let Some(rsdp) = rsdp else { return 0 };
    let (root_table, size) = rsdp_root_table(rsdp, force_rsdt);
    if root_table == 0 {
        return 0;
    }
    let Some(header) = read_table(root_table) else {
        return 0;
    };
    let len = read_u32_le(header, 4).unwrap_or(0) as usize;
    if len < ACPI_TABLE_HEADER_SIZE + size {
        return 0;
    }
    let num_entries = (len - ACPI_TABLE_HEADER_SIZE) / size;
    for i in 0..num_entries {
        let entry_offset = ACPI_TABLE_HEADER_SIZE + i * size;
        let acpi_table = if size == ACPI_RSDT_ENTRY_SIZE {
            u64::from(read_u32_le(header, entry_offset).unwrap_or(0))
        } else {
            read_u64_le(header, entry_offset).unwrap_or(0)
        };
        if acpi_table != 0 {
            if let Some(table) = read_table(acpi_table) {
                if table.get(..4) == Some(ACPI_SIG_SRAT.as_slice()) {
                    return acpi_table;
                }
            }
        }
    }
    0
}

/// `ACPI_SRAT_TYPE_MEMORY_AFFINITY`.
pub const ACPI_SRAT_TYPE_MEMORY_AFFINITY: u8 = 1;
/// `ACPI_SRAT_MEM_HOT_PLUGGABLE` flag.
pub const ACPI_SRAT_MEM_HOT_PLUGGABLE: u32 = 1 << 1;
/// `sizeof(struct acpi_table_srat)`.
pub const ACPI_TABLE_SRAT_SIZE: usize = 48;
/// `sizeof(struct acpi_subtable_header)`.
pub const ACPI_SUBTABLE_HEADER_SIZE: usize = 2;

/// Parse an SRAT and cache immovable memory regions into `out`.
///
/// Returns the number of regions on success, 0 on failure: too many
/// regions, a zero-length subtable, or none found. `acpi_off` mirrors
/// `acpi=off` on the command line. In the kernel `out` is
/// [`IMMOVABLE_MEM`]; it is a parameter here so the parser stays testable.
pub fn count_immovable_mem_regions(acpi_off: bool, srat: &[u8], out: &mut [MemVector]) -> usize {
    if acpi_off {
        return 0;
    }
    let table_len = read_u32_le(srat, 4).unwrap_or(0) as usize;
    let table_end = table_len.min(srat.len());
    let mut table = ACPI_TABLE_SRAT_SIZE;
    let mut num = 0usize;
    while table + ACPI_SUBTABLE_HEADER_SIZE < table_end {
        let sub_type = srat[table];
        let sub_len = srat[table + 1] as usize;
        if sub_len == 0 {
            // debug_putstr("Invalid zero length SRAT subtable.\n")
            return 0;
        }
        if sub_type == ACPI_SRAT_TYPE_MEMORY_AFFINITY {
            // struct acpi_srat_mem_affinity: base at 8, length at 16,
            // flags at 28, all relative to the subtable start.
            let base = read_u64_le(srat, table + 8).unwrap_or(0);
            let length = read_u64_le(srat, table + 16).unwrap_or(0);
            let flags = read_u32_le(srat, table + 28).unwrap_or(0);
            if flags & ACPI_SRAT_MEM_HOT_PLUGGABLE == 0 && length != 0 {
                if num < out.len() {
                    out[num] = MemVector {
                        start: base,
                        size: length,
                    };
                }
                num += 1;
            }
            if num >= out.len() {
                // debug_putstr("Too many immovable memory regions, aborting.\n")
                return 0;
            }
        }
        table += sub_len;
    }
    num
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rsdp(revision: u8) -> [u8; 36] {
        let mut rsdp = [0u8; 36];
        rsdp[..8].copy_from_slice(ACPI_SIG_RSDP);
        rsdp[15] = revision;
        // Fix the ACPI 1.0 checksum (byte 8), then the extended one (32).
        rsdp[8] = 0u8.wrapping_sub(compute_checksum(&rsdp[..20]));
        rsdp[32] = 0u8.wrapping_sub(compute_checksum(&rsdp[..36]));
        rsdp
    }

    #[test]
    fn checksum_wraps_like_c() {
        assert_eq!(compute_checksum(&[]), 0);
        assert_eq!(compute_checksum(&[0xff, 0x02]), 1);
    }

    #[test]
    fn scan_finds_valid_rsdp_on_16_byte_boundary() {
        let mut mem = [0u8; 128];
        mem[32..68].copy_from_slice(&make_rsdp(2));
        assert_eq!(scan_mem_for_rsdp(&mem), Some(32));
    }

    #[test]
    fn scan_rejects_bad_checksum_and_bad_signature() {
        let mut mem = [0u8; 128];
        let mut bad = make_rsdp(0);
        bad[9] ^= 0xff; // break standard checksum
        mem[16..52].copy_from_slice(&bad);
        assert_eq!(scan_mem_for_rsdp(&mem), None);
        let mut mem2 = [0u8; 128];
        let mut bad_sig = make_rsdp(2);
        bad_sig[0] = b'X';
        bad_sig[8] = 0;
        bad_sig[8] = 0u8.wrapping_sub(compute_checksum(&bad_sig[..20]));
        mem2[..36].copy_from_slice(&bad_sig);
        assert_eq!(scan_mem_for_rsdp(&mem2), None);
    }

    #[test]
    fn scan_checks_extended_checksum_only_for_revision_2() {
        let mut rsdp = make_rsdp(2);
        rsdp[33] ^= 0xff; // outside first 20 bytes, inside 36
        assert_eq!(scan_mem_for_rsdp(&rsdp), None);
        let mut rsdp1 = make_rsdp(1);
        rsdp1[33] ^= 0xff;
        assert_eq!(scan_mem_for_rsdp(&rsdp1), Some(0));
    }

    #[test]
    fn efi_prefers_acpi_20_guid() {
        let addr = efi_find_rsdp_addr(|guid| {
            if guid == ACPI_20_TABLE_GUID {
                0x2000
            } else {
                0x1000
            }
        });
        assert_eq!(addr, 0x2000);
        let fallback = efi_find_rsdp_addr(|guid| {
            if guid == ACPI_TABLE_GUID {
                0x1000
            } else {
                0
            }
        });
        assert_eq!(fallback, 0x1000);
        assert_eq!(efi_find_rsdp_addr(|_| 0), 0);
    }

    #[test]
    fn bios_scan_order_ebda_then_hi_window() {
        let mut ebda = [0u8; 1024];
        ebda[16..52].copy_from_slice(&make_rsdp(0));
        // Segment 0x9fc0 -> address 0x9fc00 > 0x400.
        assert_eq!(bios_get_rsdp_addr(0x9fc0, &ebda, &[0u8; 64]), 0x9fc00 + 16);
        // EBDA address <= 0x400 is skipped; hi window is searched.
        let mut hi = [0u8; 256];
        hi[0..36].copy_from_slice(&make_rsdp(0));
        assert_eq!(
            bios_get_rsdp_addr(0x0040, &ebda, &hi),
            ACPI_HI_RSDP_WINDOW_BASE
        );
        assert_eq!(bios_get_rsdp_addr(0, &[0u8; 16], &[0u8; 16]), 0);
    }

    #[test]
    fn get_rsdp_addr_order() {
        assert_eq!(get_rsdp_addr(0x111, || 0x222, || 0x333), 0x111);
        assert_eq!(get_rsdp_addr(0, || 0x222, || 0x333), 0x222);
        assert_eq!(get_rsdp_addr(0, || 0, || 0x333), 0x333);
        assert_eq!(get_rsdp_addr(0, || 0, || 0), 0);
    }

    #[test]
    fn cmdline_rsdp_parsing() {
        assert_eq!(get_cmdline_acpi_rsdp(None), 0);
        assert_eq!(get_cmdline_acpi_rsdp(Some("0xdeadbeef")), 0xdead_beef);
        assert_eq!(get_cmdline_acpi_rsdp(Some("1234")), 0x1234);
        assert_eq!(get_cmdline_acpi_rsdp(Some("nothex")), 0);
        // 19 chars does not fit MAX_ADDR_LEN with the NUL: ignored.
        assert_eq!(get_cmdline_acpi_rsdp(Some("0x1234567890abcdef0")), 0);
    }

    fn make_root_table(entries: &[u64], entry_size: usize) -> [u8; 128] {
        let mut table = [0u8; 128];
        table[..4].copy_from_slice(b"XSDT");
        let len = ACPI_TABLE_HEADER_SIZE + entries.len() * entry_size;
        table[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        for (i, entry) in entries.iter().enumerate() {
            let off = ACPI_TABLE_HEADER_SIZE + i * entry_size;
            if entry_size == ACPI_RSDT_ENTRY_SIZE {
                table[off..off + 4].copy_from_slice(&(*entry as u32).to_le_bytes());
            } else {
                table[off..off + 8].copy_from_slice(&entry.to_le_bytes());
            }
        }
        table
    }

    #[test]
    fn srat_lookup_via_xsdt_and_rsdt() {
        let mut rsdp = make_rsdp(2);
        rsdp[16..20].copy_from_slice(&0x5000u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x6000u64.to_le_bytes());
        let xsdt = make_root_table(&[0x7000, 0x8000], ACPI_XSDT_ENTRY_SIZE);
        let rsdt = make_root_table(&[0x8000], ACPI_RSDT_ENTRY_SIZE);
        let mut other = [0u8; 36];
        other[..4].copy_from_slice(b"FACP");
        let mut srat = [0u8; 48];
        srat[..4].copy_from_slice(ACPI_SIG_SRAT);
        let read = |addr: u64| -> Option<&[u8]> {
            match addr {
                0x6000 => Some(&xsdt),
                0x5000 => Some(&rsdt),
                0x7000 => Some(&other),
                0x8000 => Some(&srat),
                _ => None,
            }
        };
        assert_eq!(get_acpi_srat_table(Some(&rsdp), false, read), 0x8000);
        // acpi=rsdt forces the RSDT even with a valid XSDT.
        assert_eq!(get_acpi_srat_table(Some(&rsdp), true, read), 0x8000);
        assert_eq!(get_acpi_srat_table(None, false, read), 0);
    }

    fn make_srat(subtables: &[(u8, u64, u64, u32)]) -> [u8; 512] {
        let mut srat = [0u8; 512];
        srat[..4].copy_from_slice(ACPI_SIG_SRAT);
        let mut off = ACPI_TABLE_SRAT_SIZE;
        for (sub_type, base, length, flags) in subtables {
            srat[off] = *sub_type;
            srat[off + 1] = 40; // sizeof(struct acpi_srat_mem_affinity)
            srat[off + 8..off + 16].copy_from_slice(&base.to_le_bytes());
            srat[off + 16..off + 24].copy_from_slice(&length.to_le_bytes());
            srat[off + 28..off + 32].copy_from_slice(&flags.to_le_bytes());
            off += 40;
        }
        srat[4..8].copy_from_slice(&(off as u32).to_le_bytes());
        srat
    }

    #[test]
    fn count_immovable_regions() {
        let srat = make_srat(&[
            (ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x1000, 0x2000, 0),
            // Hot-pluggable: skipped.
            (
                ACPI_SRAT_TYPE_MEMORY_AFFINITY,
                0x3000,
                0x4000,
                ACPI_SRAT_MEM_HOT_PLUGGABLE,
            ),
            // Zero length region: skipped.
            (ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x5000, 0, 0),
            (ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x6000, 0x7000, 0),
        ]);
        let mut out = [MemVector::default(); 8];
        assert_eq!(count_immovable_mem_regions(false, &srat, &mut out), 2);
        assert_eq!(
            out[0],
            MemVector {
                start: 0x1000,
                size: 0x2000
            }
        );
        assert_eq!(
            out[1],
            MemVector {
                start: 0x6000,
                size: 0x7000
            }
        );
        // acpi=off
        assert_eq!(count_immovable_mem_regions(true, &srat, &mut out), 0);
    }

    #[test]
    fn count_immovable_zero_length_subtable_and_overflow() {
        let mut srat = make_srat(&[(ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x1000, 0x2000, 0)]);
        srat[ACPI_TABLE_SRAT_SIZE + 1] = 0; // zero-length subtable
        let mut out = [MemVector::default(); 8];
        assert_eq!(count_immovable_mem_regions(false, &srat, &mut out), 0);

        let srat2 = make_srat(&[
            (ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x1000, 0x2000, 0),
            (ACPI_SRAT_TYPE_MEMORY_AFFINITY, 0x3000, 0x4000, 0),
        ]);
        let mut small = [MemVector::default(); 2];
        // Reaching capacity aborts with 0, as in the C code.
        assert_eq!(count_immovable_mem_regions(false, &srat2, &mut small), 0);
    }
}
