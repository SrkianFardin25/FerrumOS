//! The kernel's own page tables.
//!
//! The kernel does not keep the firmware's tables. It builds its own: the first four
//! gigabytes of physical memory mapped one-to-one with 2 MiB pages, so a physical address is
//! usable as itself, and a separate region in the higher half for the heap, mapped one 4 KiB
//! page at a time out of pages the frame allocator hands out.
//!
//! Loading the new tables is the moment the kernel stops depending on the firmware: after
//! `mov cr3`, every address the kernel touches is one it mapped itself.

use core::arch::asm;
use core::cell::UnsafeCell;

use super::frames;

pub const HEAP_BASE: u64 = 0xffff_8000_0000_0000;
pub const HEAP_SIZE: u64 = 8 * 1024 * 1024;
const HEAP_PAGES: usize = (HEAP_SIZE / frames::PAGE_SIZE) as usize;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;

#[repr(C, align(4096))]
pub struct PageTable {
    entries: [u64; 512],
}

impl PageTable {
    const fn new() -> Self {
        PageTable { entries: [0; 512] }
    }
}

struct StaticCell<T>(UnsafeCell<T>);

unsafe impl<T> Sync for StaticCell<T> {}

impl<T> StaticCell<T> {
    const fn new(value: T) -> Self {
        StaticCell(UnsafeCell::new(value))
    }

    unsafe fn get(&self) -> *mut T {
        self.0.get()
    }
}

static PML4: StaticCell<PageTable> = StaticCell::new(PageTable::new());
static IDENTITY_PDPT: StaticCell<PageTable> = StaticCell::new(PageTable::new());
static IDENTITY_DIRECTORIES: StaticCell<[PageTable; 4]> = StaticCell::new([
    PageTable::new(),
    PageTable::new(),
    PageTable::new(),
    PageTable::new(),
]);
static HEAP_PDPT: StaticCell<PageTable> = StaticCell::new(PageTable::new());
static HEAP_DIRECTORY: StaticCell<PageTable> = StaticCell::new(PageTable::new());
static HEAP_TABLES: StaticCell<[PageTable; 4]> = StaticCell::new([
    PageTable::new(),
    PageTable::new(),
    PageTable::new(),
    PageTable::new(),
]);

/// Build the tables and load them.
///
/// # Safety
/// Called once, after the frame allocator is ready and before the heap is used. The caller
/// must be running on a stack that the identity map covers, which it is: the kernel is linked
/// at a low physical address that the identity map includes.
pub unsafe fn init() -> Result<(), &'static str> {
    let pml4 = PML4.get();

    // 1. Identity map the first 4 GiB with 2 MiB pages: 4 page directories of 512 entries.
    let directories = IDENTITY_DIRECTORIES.get();
    let pdpt = IDENTITY_PDPT.get();
    for (index, directory) in (*directories).iter_mut().enumerate() {
        for (entry, slot) in directory.entries.iter_mut().enumerate() {
            let physical = (index as u64) * 1024 * 1024 * 1024 + (entry as u64) * 2 * 1024 * 1024;
            *slot = physical | PRESENT | WRITABLE | HUGE;
        }
        (*pdpt).entries[index] = directory as *const PageTable as u64 | PRESENT | WRITABLE;
    }
    (*pml4).entries[0] = pdpt as *const PageTable as u64 | PRESENT | WRITABLE;

    // 2. The heap: one page table's worth of 4 KiB pages at a time, in the higher half.
    let heap_pdpt = HEAP_PDPT.get();
    let heap_directory = HEAP_DIRECTORY.get();
    let heap_tables = HEAP_TABLES.get();
    let mut mapped = 0usize;
    for table in (*heap_tables).iter_mut() {
        for slot in table.entries.iter_mut() {
            if mapped == HEAP_PAGES {
                break;
            }
            let frame =
                frames::allocate().ok_or("out of physical memory while building the heap")?;
            *slot = frame | PRESENT | WRITABLE | NO_EXECUTE;
            mapped += 1;
        }
    }
    for (index, table) in (*heap_tables).iter().enumerate() {
        (*heap_directory).entries[index] = table as *const PageTable as u64 | PRESENT | WRITABLE;
    }
    (*heap_pdpt).entries[0] = heap_directory as *const PageTable as u64 | PRESENT | WRITABLE;
    let pml4_index = (HEAP_BASE >> 39) as usize & 0x1ff;
    (*pml4).entries[pml4_index] = heap_pdpt as *const PageTable as u64 | PRESENT | WRITABLE;

    // 3. Switch to them.
    asm!("mov cr3, {}", in(reg) pml4 as u64, options(nostack, preserves_flags));
    Ok(())
}
