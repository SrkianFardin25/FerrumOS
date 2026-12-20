//! Early memory discovery, the job of Linux mm/memblock.c: learn
//! what physical memory exists before the real allocators start,
//! and reserve the arena they will manage.
//!
//! Linux gets this from the boot protocol (e820 / device tree /
//! EFI map). We boot through UEFI, so we read the UEFI memory map
//! through BootServices, then reserve one contiguous arena below
//! 1 GiB with AllocatePages. Everything after this file manages
//! that arena; nothing here pretends to own memory firmware still
//! owns. ExitBootServices itself belongs to the boot folder and
//! is parked there, so the arena is LoaderData firmware will not
//! reuse while we run.

use crate::arch_kernel::{write_hex, write_u64, Writer};

pub const PAGE_SIZE: u64 = 4096;
/// Largest arena we ask for: 8192 pages = 32 MiB.
pub const MAX_ARENA_PAGES: u64 = 8192;
/// Keep the arena below the 1 GiB user window (see memory.rs).
const ARENA_MAX_ADDR: u64 = 0x3FFF_FFFF;

const EFI_CONVENTIONAL_MEMORY: u32 = 7;
const EFI_LOADER_DATA: u32 = 2;
const ALLOCATE_MAX_ADDRESS: u32 = 1;

type GetMemoryMap = extern "efiapi" fn(
    *mut usize,
    *mut u8,
    *mut usize,
    *mut usize,
    *mut u32,
) -> usize;
type AllocatePages = extern "efiapi" fn(u32, u32, usize, *mut u64) -> usize;

static mut MAP_BUFFER: [u8; 16384] = [0; 16384];

pub struct Memblock {
    pub arena_base: u64,
    pub arena_pages: u64,
    pub total_mib: u64,
    pub conventional_mib: u64,
    pub descriptors: u64,
}

fn read_u64(addr: usize) -> u64 {
    // SAFETY: addr points inside the UEFI system/boot-services
    // tables firmware handed to efi_main.
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}

/// Read the firmware memory map and reserve the allocator arena.
/// Returns None (boot fails loudly) if firmware gives us nothing
/// usable; there is no fake fallback arena.
pub fn init(write: Writer, system_table: usize) -> Option<Memblock> {
    if system_table == 0 {
        write("memblock: no UEFI system table\r\n");
        return None;
    }
    // UEFI system table: BootServices pointer at offset 96.
    let boot_services = read_u64(system_table + 96) as usize;
    if boot_services == 0 {
        write("memblock: no UEFI boot services\r\n");
        return None;
    }
    // BootServices table: AllocatePages at 40, GetMemoryMap at 56.
    // SAFETY: these offsets are the UEFI specification layout of
    // EFI_BOOT_SERVICES, and firmware provided the table.
    let get_memory_map: GetMemoryMap =
        unsafe { core::mem::transmute(read_u64(boot_services + 56) as usize) };
    // SAFETY: same table, same reasoning as above.
    let allocate_pages: AllocatePages =
        unsafe { core::mem::transmute(read_u64(boot_services + 40) as usize) };

    let mut map_size: usize = 16384;
    let mut map_key: usize = 0;
    let mut desc_size: usize = 0;
    let mut desc_version: u32 = 0;
    // SAFETY: MAP_BUFFER is a static 16 KiB buffer; firmware writes
    // at most map_size bytes and reports the real size back.
    let status = get_memory_map(
        &mut map_size,
        core::ptr::addr_of_mut!(MAP_BUFFER) as *mut u8,
        &mut map_key,
        &mut desc_size,
        &mut desc_version,
    );
    if status != 0 || desc_size < 40 || map_size > 16384 {
        write("memblock: GetMemoryMap failed\r\n");
        return None;
    }

    let mut total_pages: u64 = 0;
    let mut conventional_pages: u64 = 0;
    let mut descriptors: u64 = 0;
    let base = core::ptr::addr_of!(MAP_BUFFER) as usize;
    let mut offset = 0usize;
    while offset + desc_size <= map_size {
        // Descriptor: type u32 @0, physical start u64 @8,
        // page count u64 @24, attributes u64 @32.
        let kind = read_u64(base + offset) as u32;
        let pages = read_u64(base + offset + 24);
        // RAM types only: loader/boot/runtime/conventional/ACPI/
        // persistent. MMIO descriptors cover gigabytes of PCI
        // space and are not memory we can allocate.
        if matches!(kind, 1..=7 | 9 | 10 | 14) {
            total_pages += pages;
        }
        if kind == EFI_CONVENTIONAL_MEMORY {
            conventional_pages += pages;
        }
        descriptors += 1;
        offset += desc_size;
    }

    // Reserve a 2 MiB-aligned arena so buddy huge blocks are
    // physically huge-page aligned, not just arena-relative:
    // over-allocate by one huge page and align up inside it.
    // Any 34 MiB run contains an aligned 32 MiB run. Shrink
    // the request if firmware refuses; buddy adapts to size.
    let mut arena_pages = MAX_ARENA_PAGES;
    let arena_base: u64;
    loop {
        let mut raw_base = ARENA_MAX_ADDR;
        let status = allocate_pages(
            ALLOCATE_MAX_ADDRESS,
            EFI_LOADER_DATA,
            (arena_pages + 512) as usize,
            &mut raw_base,
        );
        if status == 0 && raw_base != 0 {
            arena_base = raw_base.div_ceil(0x20_0000) * 0x20_0000;
            break;
        }
        if arena_pages <= 2048 {
            write("memblock: AllocatePages failed for every arena size\r\n");
            return None;
        }
        arena_pages /= 2;
    }

    write("memblock: UEFI map ");
    write_u64(write, descriptors);
    write(" descriptors, ");
    write_u64(write, total_pages * PAGE_SIZE / (1024 * 1024));
    write(" MiB total, ");
    write_u64(write, conventional_pages * PAGE_SIZE / (1024 * 1024));
    write(" MiB conventional; arena ");
    write_u64(write, arena_pages * PAGE_SIZE / (1024 * 1024));
    write(" MiB at ");
    write_hex(write, arena_base);
    write("\r\n");

    Some(Memblock {
        arena_base,
        arena_pages,
        total_mib: total_pages * PAGE_SIZE / (1024 * 1024),
        conventional_mib: conventional_pages * PAGE_SIZE / (1024 * 1024),
        descriptors,
    })
}
