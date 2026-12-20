//! Physical memory.
//!
//! The firmware's memory map says which parts of physical memory may be used as RAM. This
//! module turns that into pages the kernel can hand out: a bump pointer that walks the free
//! regions in order, plus a list of pages given back, so a page freed by the heap is the next
//! one handed out again.
//!
//! Nothing here can invent memory: a page that the map calls reserved, firmware-owned or
//! device space is never handed out.

use core::cell::UnsafeCell;
use ferrumos_common::boot_info::{BootInfo, MEMORY_FREE};

pub const PAGE_SIZE: u64 = 4096;
const MAX_RANGES: usize = 64;

struct State {
    /// Usable ranges, page aligned: (start, end).
    ranges: [(u64, u64); MAX_RANGES],
    count: usize,
    /// Which range the bump pointer is in.
    cursor: usize,
    /// Next free address in that range.
    next: u64,
    /// Head of the list of pages that have been given back, linked through their own
    /// first eight bytes.
    returned: u64,
    allocated: u64,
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

static STATE: StaticCell<State> = StaticCell::new(State {
    ranges: [(0, 0); MAX_RANGES],
    count: 0,
    cursor: 0,
    next: 0,
    returned: 0,
    allocated: 0,
});

/// Read the usable ranges out of the handoff structure.
///
/// # Safety
/// Called once during boot, before anything else allocates.
pub unsafe fn init(boot_info: &BootInfo) {
    let state = STATE.get();
    (*state).count = 0;
    for region in boot_info.memory_regions() {
        if region.kind != MEMORY_FREE {
            continue;
        }
        let start = align_up(region.base, PAGE_SIZE);
        let end = align_down(region.base + region.length, PAGE_SIZE);
        if end <= start {
            continue;
        }
        if (*state).count == MAX_RANGES {
            break;
        }
        let index = (*state).count;
        (*state).ranges[index] = (start, end);
        (*state).count += 1;
    }
    (*state).cursor = 0;
    (*state).next = if (*state).count > 0 {
        (*state).ranges[0].0
    } else {
        0
    };
    (*state).returned = 0;
    (*state).allocated = 0;
}

/// How much physical memory the kernel can use.
pub fn usable_bytes() -> u64 {
    unsafe {
        let state = STATE.get();
        let mut total = 0;
        for index in 0..(*state).count {
            total += (*state).ranges[index].1 - (*state).ranges[index].0;
        }
        total
    }
}

/// Hand out one page, zeroed. The page is identity mapped, so the address is usable directly.
pub fn allocate() -> Option<u64> {
    unsafe {
        let state = STATE.get();

        if (*state).returned != 0 {
            let page = (*state).returned;
            (*state).returned = *(page as *const u64);
            core::ptr::write_bytes(page as *mut u8, 0, PAGE_SIZE as usize);
            (*state).allocated += 1;
            return Some(page);
        }

        while (*state).cursor < (*state).count {
            let (_, end) = (*state).ranges[(*state).cursor];
            if (*state).next == 0 {
                (*state).next = (*state).ranges[(*state).cursor].0;
            }
            if (*state).next + PAGE_SIZE > end {
                (*state).cursor += 1;
                if (*state).cursor < (*state).count {
                    (*state).next = (*state).ranges[(*state).cursor].0;
                }
                continue;
            }
            let page = (*state).next;
            (*state).next += PAGE_SIZE;
            core::ptr::write_bytes(page as *mut u8, 0, PAGE_SIZE as usize);
            (*state).allocated += 1;
            return Some(page);
        }
        None
    }
}

/// Give a page back. It goes to the front of the returned list and is the next one handed
/// out, so a page that is freed and allocated again is the same page.
#[allow(dead_code)]
pub fn release(page: u64) {
    unsafe {
        let state = STATE.get();
        *(page as *mut u64) = (*state).returned;
        (*state).returned = page;
        (*state).allocated -= 1;
    }
}

#[allow(dead_code)]
pub fn allocated_pages() -> u64 {
    unsafe { (*STATE.get()).allocated }
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

fn align_down(value: u64, align: u64) -> u64 {
    value & !(align - 1)
}
