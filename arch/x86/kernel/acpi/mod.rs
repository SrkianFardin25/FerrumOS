//! ACPI boot tables, the job of Linux arch/x86/kernel/acpi/: find the
//! RSDP firmware handed over (here through the UEFI configuration
//! table) and validate it, so later folders can walk the tables.

use super::{write_hex, write_u64, Writer};

// UEFI configuration-table GUIDs, stored as mixed-endian bytes.
const ACPI_20_GUID: [u8; 16] = [
    0x71, 0xe8, 0x68, 0x88, 0xf1, 0xe4, 0xd3, 0x11, 0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81,
];
const ACPI_10_GUID: [u8; 16] = [
    0x30, 0x2d, 0x9d, 0xeb, 0x88, 0x2d, 0xd3, 0x11, 0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d,
];

fn read_u64(addr: usize) -> u64 {
    // SAFETY: addr points inside the UEFI system/configuration tables
    // firmware passed to efi_main; the caller bounds-checks offsets.
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}

fn read_bytes(addr: usize, buf: &mut [u8]) {
    for (i, slot) in buf.iter_mut().enumerate() {
        // SAFETY: same firmware tables as read_u64.
        *slot = unsafe { core::ptr::read_unaligned((addr + i) as *const u8) };
    }
}

pub fn probe(write: Writer, system_table: usize) -> bool {
    if system_table == 0 {
        write("acpi: no UEFI system table\r\n");
        return false;
    }
    // UEFI system table: number of configuration entries at offset 104,
    // configuration table pointer at offset 112 (x86_64 layout).
    let entries = read_u64(system_table + 104) as usize;
    let table = read_u64(system_table + 112) as usize;
    if table == 0 || entries > 256 {
        write("acpi: no configuration table\r\n");
        return false;
    }

    let mut rsdp = 0usize;
    for i in 0..entries {
        // Each entry: 16-byte GUID, then an 8-byte table pointer.
        let entry = table + i * 24;
        let mut guid = [0u8; 16];
        read_bytes(entry, &mut guid);
        if guid == ACPI_20_GUID || guid == ACPI_10_GUID {
            rsdp = read_u64(entry + 16) as usize;
            if guid == ACPI_20_GUID {
                break;
            }
        }
    }
    if rsdp == 0 {
        write("acpi: RSDP not found\r\n");
        return false;
    }

    let mut signature = [0u8; 8];
    read_bytes(rsdp, &mut signature);
    if &signature != b"RSD PTR " {
        write("acpi: bad RSDP signature\r\n");
        return false;
    }
    let mut revision = [0u8; 1];
    read_bytes(rsdp + 15, &mut revision);
    write("acpi: RSDP at ");
    write_hex(write, rsdp as u64);
    write(" revision ");
    write_u64(write, u64::from(revision[0]));
    if revision[0] >= 2 {
        // ACPI 2.0+ RSDP carries the 64-bit XSDT address at offset 24.
        write(" xsdt ");
        write_hex(write, read_u64(rsdp + 24));
    }
    write("\r\n");
    true
}
