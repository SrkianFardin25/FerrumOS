//! Physical page allocator, the job of Linux mm/page_alloc.c:
//! hand out power-of-two blocks of 4 KiB frames and take them
//! back, coalescing buddies so large blocks stay available.
//!
//! Our own Rust version: a classic buddy allocator over the
//! memblock arena. Metadata lives in static arrays (no allocation
//! needed to allocate), free blocks are intrusive lists per order,
//! and every free is validated — wrong order, misalignment and
//! double-free are rejected and counted, never silently accepted.
//! Allocation is IRQ-safe: interrupts are masked for the short
//! critical section and restored exactly as found, so the page
//! fault path and kernel tasks can both use it on our one CPU.

use super::memblock::{MAX_ARENA_PAGES, PAGE_SIZE};

pub const MAX_ORDER: usize = 13; // 2^13 pages = 32 MiB
const MAX_PAGES: usize = MAX_ARENA_PAGES as usize;

/// Mask interrupts, restore them on drop exactly as they were.
pub(crate) struct IrqGuard(u64);

impl IrqGuard {
    pub(crate) fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop reads RFLAGS; cli masks interrupts on
        // this CPU until the guard drops. No memory is touched.
        unsafe {
            core::arch::asm!(
                "pushfq",
                "pop {flags}",
                "cli",
                flags = out(reg) flags,
            );
        }
        IrqGuard(flags)
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.0 & (1 << 9) != 0 {
            // SAFETY: interrupts were on when the guard was taken;
            // our IDT/PIC are installed, so sti is the restore.
            unsafe { core::arch::asm!("sti") };
        }
    }
}

static mut ARENA_BASE: u64 = 0;
static mut TOTAL_PAGES: u64 = 0;
static mut FREE_PAGES: u64 = 0;
/// Head frame index of each order's free list, -1 = empty.
static mut FREE_HEAD: [i32; MAX_ORDER + 1] = [-1; MAX_ORDER + 1];
/// Next frame index in a free list, valid for free block heads.
static mut NEXT_FREE: [i32; MAX_PAGES] = [-1; MAX_PAGES];
/// Order of the block starting at this frame, -1 = not a head.
static mut HEAD_ORDER: [i16; MAX_PAGES] = [-1; MAX_PAGES];
/// True while the block starting here is allocated.
static mut ALLOCATED: [bool; MAX_PAGES] = [false; MAX_PAGES];

static mut ALLOCS: u64 = 0;
static mut FREES: u64 = 0;
static mut REJECTED_FREES: u64 = 0;
static mut FAILED_ALLOCS: u64 = 0;
static mut PEAK_USED_PAGES: u64 = 0;

fn push_free(index: usize, order: usize) {
    // SAFETY: single CPU with interrupts masked by the caller's
    // IrqGuard; index/order are bounds-checked by callers.
    unsafe {
        let heads = &mut *core::ptr::addr_of_mut!(FREE_HEAD);
        let next = &mut *core::ptr::addr_of_mut!(NEXT_FREE);
        let head_order = &mut *core::ptr::addr_of_mut!(HEAD_ORDER);
        next[index] = heads[order];
        heads[order] = index as i32;
        head_order[index] = order as i16;
    }
}

fn pop_free(order: usize) -> Option<usize> {
    // SAFETY: same single-CPU, interrupts-masked contract.
    unsafe {
        let heads = &mut *core::ptr::addr_of_mut!(FREE_HEAD);
        let head = heads[order];
        if head < 0 {
            return None;
        }
        let index = head as usize;
        let next = &mut *core::ptr::addr_of_mut!(NEXT_FREE);
        heads[order] = next[index];
        next[index] = -1;
        Some(index)
    }
}

fn remove_free(index: usize, order: usize) -> bool {
    // SAFETY: same contract; walks one order's list.
    unsafe {
        let heads = &mut *core::ptr::addr_of_mut!(FREE_HEAD);
        let next = &mut *core::ptr::addr_of_mut!(NEXT_FREE);
        let mut prev: i32 = -1;
        let mut cur = heads[order];
        while cur >= 0 {
            if cur as usize == index {
                if prev < 0 {
                    heads[order] = next[index];
                } else {
                    next[prev as usize] = next[index];
                }
                next[index] = -1;
                return true;
            }
            prev = cur;
            cur = next[cur as usize];
        }
        false
    }
}

pub fn init(arena_base: u64, arena_pages: u64) {
    let _guard = IrqGuard::new();
    // SAFETY: called once at boot before any allocation.
    unsafe {
        *core::ptr::addr_of_mut!(ARENA_BASE) = arena_base;
        *core::ptr::addr_of_mut!(TOTAL_PAGES) = arena_pages;
        *core::ptr::addr_of_mut!(FREE_PAGES) = arena_pages;
    }
    // Seed the buddy tree with the largest aligned blocks that fit.
    let mut index = 0u64;
    while index < arena_pages {
        let remaining = arena_pages - index;
        let mut order = MAX_ORDER;
        while order > 0 {
            let block = 1u64 << order;
            if block <= remaining && index.is_multiple_of(block) {
                break;
            }
            order -= 1;
        }
        push_free(index as usize, order);
        index += 1u64 << order;
    }
}

pub fn arena_base() -> u64 {
    // SAFETY: plain read of a boot-time constant.
    unsafe { *core::ptr::addr_of!(ARENA_BASE) }
}

pub fn total_pages() -> u64 {
    // SAFETY: plain read; updated only under IrqGuard.
    unsafe { *core::ptr::addr_of!(TOTAL_PAGES) }
}

pub fn free_page_count() -> u64 {
    // SAFETY: plain read; updated only under IrqGuard.
    unsafe { *core::ptr::addr_of!(FREE_PAGES) }
}

pub fn stats() -> (u64, u64, u64, u64, u64) {
    // SAFETY: plain reads of counters updated under IrqGuard.
    unsafe {
        (
            *core::ptr::addr_of!(ALLOCS),
            *core::ptr::addr_of!(FREES),
            *core::ptr::addr_of!(REJECTED_FREES),
            *core::ptr::addr_of!(FAILED_ALLOCS),
            *core::ptr::addr_of!(PEAK_USED_PAGES),
        )
    }
}

/// Allocate 2^order contiguous frames. Returns the physical
/// address (identity-mapped, so also the kernel pointer), or
/// None when the arena cannot satisfy the order — the caller
/// decides reclaim/OOM policy, we never fake success.
pub fn alloc_pages(order: usize) -> Option<u64> {
    if order > MAX_ORDER {
        return None;
    }
    let _guard = IrqGuard::new();
    // Find the smallest available block that can serve the order.
    let mut found: Option<usize> = None;
    for candidate in order..=MAX_ORDER {
        if let Some(index) = pop_free(candidate) {
            found = Some(index);
            // Split down to the requested order, freeing buddies.
            let mut current = candidate;
            while current > order {
                current -= 1;
                push_free(index + (1usize << current), current);
            }
            break;
        }
    }
    let index = match found {
        Some(index) => index,
        None => {
            // SAFETY: counter update under IrqGuard.
            unsafe { *core::ptr::addr_of_mut!(FAILED_ALLOCS) += 1 };
            return None;
        }
    };
    // SAFETY: index is a validated free block head from our lists.
    unsafe {
        let head_order = &mut *core::ptr::addr_of_mut!(HEAD_ORDER);
        let allocated = &mut *core::ptr::addr_of_mut!(ALLOCATED);
        head_order[index] = order as i16;
        allocated[index] = true;
        *core::ptr::addr_of_mut!(FREE_PAGES) -= 1u64 << order;
        *core::ptr::addr_of_mut!(ALLOCS) += 1;
        let used = *core::ptr::addr_of!(TOTAL_PAGES) - *core::ptr::addr_of!(FREE_PAGES);
        if used > *core::ptr::addr_of!(PEAK_USED_PAGES) {
            *core::ptr::addr_of_mut!(PEAK_USED_PAGES) = used;
        }
        Some(*core::ptr::addr_of!(ARENA_BASE) + index as u64 * PAGE_SIZE)
    }
}

/// Allocate one frame, zeroed — the demand-paging workhorse.
/// A fresh user page must never leak the previous owner's bytes.
pub fn alloc_zeroed_page() -> Option<u64> {
    let phys = alloc_pages(0)?;
    // SAFETY: phys is a frame we just allocated from the arena,
    // identity-mapped and exclusively ours until freed.
    unsafe {
        core::ptr::write_bytes(phys as *mut u8, 0, PAGE_SIZE as usize);
    }
    Some(phys)
}

/// Free a block previously returned by alloc_pages with the same
/// order. Returns false and counts the rejection on misalignment,
/// out-of-arena addresses, wrong order, or double-free.
pub fn free_pages(phys: u64, order: usize) -> bool {
    let _guard = IrqGuard::new();
    // SAFETY: all metadata access below is under IrqGuard on one
    // CPU; indices are bounds-checked before use.
    unsafe {
        let base = *core::ptr::addr_of!(ARENA_BASE);
        let total = *core::ptr::addr_of!(TOTAL_PAGES);
        let valid = order <= MAX_ORDER
            && phys >= base
            && (phys - base).is_multiple_of(PAGE_SIZE)
            && (phys - base) / PAGE_SIZE + (1u64 << order) <= total
            && ((phys - base) / PAGE_SIZE).is_multiple_of(1u64 << order);
        if !valid {
            *core::ptr::addr_of_mut!(REJECTED_FREES) += 1;
            return false;
        }
        let mut index = ((phys - base) / PAGE_SIZE) as usize;
        let head_order = &mut *core::ptr::addr_of_mut!(HEAD_ORDER);
        let allocated = &mut *core::ptr::addr_of_mut!(ALLOCATED);
        if head_order[index] != order as i16 || !allocated[index] {
            *core::ptr::addr_of_mut!(REJECTED_FREES) += 1;
            return false;
        }
        allocated[index] = false;
        *core::ptr::addr_of_mut!(FREE_PAGES) += 1u64 << order;
        *core::ptr::addr_of_mut!(FREES) += 1;

        // Coalesce with the buddy while it is a free block of the
        // same order, so fragmentation heals itself.
        let mut current = order;
        while current < MAX_ORDER {
            let buddy = index ^ (1usize << current);
            if buddy >= total as usize
                || head_order[buddy] != current as i16
                || allocated[buddy]
                || !remove_free(buddy, current)
            {
                break;
            }
            head_order[buddy] = -1;
            head_order[index] = -1;
            index &= !(1usize << current);
            current += 1;
        }
        push_free(index, current);
        true
    }
}

/// Order needed for `pages` frames (rounded up), if it fits.
pub fn order_for_pages(pages: u64) -> Option<usize> {
    let mut order = 0usize;
    while (1u64 << order) < pages {
        order += 1;
        if order > MAX_ORDER {
            return None;
        }
    }
    Some(order)
}
