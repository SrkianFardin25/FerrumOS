//! Object allocator, the job of Linux mm/slub.c + slab_common.c:
//! kmalloc/kfree for the small, frequent allocations the kernel
//! makes, carved out of buddy pages.
//!
//! Our own Rust version: size classes from 16 B to 2 KiB, each
//! slab is one buddy page split into fixed slots, freed slots
//! go through the KASAN quarantine before reuse, and anything
//! larger falls through to the buddy allocator directly. This
//! is also the Rust global allocator, so Box/Vec work in the
//! kernel from mm/ onward — fs/ and drivers/ will build on it.
//! Every free is validated: bad magic or double-free is counted
//! and refused, not trusted.

use super::kasan;
use super::memblock::PAGE_SIZE;
use super::page_alloc::{alloc_pages, free_pages, order_for_pages, IrqGuard};
use core::alloc::{GlobalAlloc, Layout};

/// Slot sizes; user capacity is slot - 16 (header). Requests map
/// to the smallest slot whose capacity fits.
const SLOT_SIZES: [usize; 8] = [32, 64, 128, 256, 512, 1024, 2048, 4096];
const HEADER: usize = 16;
const QUARANTINE_LEN: usize = 32;

static mut FREE_SLOTS: [*mut u8; 8] = [core::ptr::null_mut(); 8];
static mut SLAB_PAGES: [u64; 8] = [0; 8];
static mut QUARANTINE: [*mut u8; QUARANTINE_LEN] = [core::ptr::null_mut(); QUARANTINE_LEN];
static mut QUARANTINE_HEAD: usize = 0;
static mut LIVE_OBJECTS: u64 = 0;
static mut LIVE_BYTES: u64 = 0;
static mut TOTAL_ALLOCS: u64 = 0;
static mut TOTAL_FREES: u64 = 0;
static mut REJECTED_FREES: u64 = 0;

fn class_for(size: usize) -> Option<usize> {
    SLOT_SIZES.iter().position(|&slot| size + HEADER <= slot)
}

fn carve_slab(class: usize) -> bool {
    let Some(page) = alloc_pages(0) else {
        return false;
    };
    let slot = SLOT_SIZES[class];
    let count = PAGE_SIZE as usize / slot;
    // SAFETY: page is a fresh buddy frame, exclusively ours; slots
    // are carved inside it and chained onto the class free list.
    unsafe {
        let heads = &mut *core::ptr::addr_of_mut!(FREE_SLOTS);
        for i in (0..count).rev() {
            let slot_ptr = (page as *mut u8).add(i * slot);
            // Header word 0 doubles as the free-list next pointer.
            *(slot_ptr as *mut u64) = heads[class] as u64;
            *(slot_ptr.add(8) as *mut u64) = class as u64;
            heads[class] = slot_ptr;
        }
        (*core::ptr::addr_of_mut!(SLAB_PAGES))[class] += 1;
    }
    true
}

/// Move one quarantined object back to its free list, verifying
/// the poison first. A poisoned-write object is retired and
/// reported through KASAN instead of being reused.
fn release_quarantine_one() {
    // SAFETY: quarantine entries are slab slots we own; the head
    // slot is the oldest freed object.
    unsafe {
        let ring = &mut *core::ptr::addr_of_mut!(QUARANTINE);
        let head = *core::ptr::addr_of!(QUARANTINE_HEAD);
        let slot_ptr = ring[head];
        if slot_ptr.is_null() {
            return;
        }
        ring[head] = core::ptr::null_mut();
        let class = (*(slot_ptr.add(8) as *const u64) & 0xFF) as usize;
        if class >= SLOT_SIZES.len() {
            kasan::report();
            return;
        }
        let capacity = SLOT_SIZES[class] - HEADER;
        if kasan::poison_intact(slot_ptr.add(HEADER), capacity) {
            let heads = &mut *core::ptr::addr_of_mut!(FREE_SLOTS);
            *(slot_ptr as *mut u64) = heads[class] as u64;
            heads[class] = slot_ptr;
        } else {
            // Written after free: report and retire the slot.
            kasan::report();
            *(slot_ptr as *mut u64) = kasan::MAGIC_FREE;
        }
    }
}

fn quarantine_push(slot_ptr: *mut u8) {
    // SAFETY: slot_ptr is a validated slab slot being freed.
    unsafe {
        let ring = &mut *core::ptr::addr_of_mut!(QUARANTINE);
        let head = &mut *core::ptr::addr_of_mut!(QUARANTINE_HEAD);
        if !ring[*head].is_null() {
            release_quarantine_one();
        }
        ring[*head] = slot_ptr;
        *head = (*head + 1) % QUARANTINE_LEN;
        kasan::note_quarantined();
    }
}

/// Flush the whole quarantine back to the free lists (poison
/// still verified per object). Used by tests and reclaim.
pub fn flush_quarantine() {
    let _guard = IrqGuard::new();
    for _ in 0..QUARANTINE_LEN {
        release_quarantine_one();
        // SAFETY: advancing the ring head under IrqGuard.
        unsafe {
            let head = &mut *core::ptr::addr_of_mut!(QUARANTINE_HEAD);
            *head = (*head + 1) % QUARANTINE_LEN;
        }
    }
}

/// kmalloc: allocate `size` bytes, 16-byte aligned. Null on OOM.
pub fn kmalloc(size: usize) -> *mut u8 {
    kmalloc_aligned(size, 16)
}

pub fn kmalloc_aligned(size: usize, align: usize) -> *mut u8 {
    if size == 0 {
        return core::ptr::null_mut();
    }
    let _guard = IrqGuard::new();
    if align <= 16 {
        if let Some(class) = class_for(size) {
            // SAFETY: free-list access under IrqGuard, one CPU.
            unsafe {
                let heads = &mut *core::ptr::addr_of_mut!(FREE_SLOTS);
                if heads[class].is_null() && !carve_slab(class) {
                    return core::ptr::null_mut();
                }
                let heads = &mut *core::ptr::addr_of_mut!(FREE_SLOTS);
                let slot_ptr = heads[class];
                heads[class] = *(slot_ptr as *const u64) as *mut u8;
                *(slot_ptr as *mut u64) = kasan::MAGIC_ALLOC;
                *(slot_ptr.add(8) as *mut u64) = class as u64 | ((size as u64) << 8);
                *core::ptr::addr_of_mut!(LIVE_OBJECTS) += 1;
                *core::ptr::addr_of_mut!(LIVE_BYTES) += size as u64;
                *core::ptr::addr_of_mut!(TOTAL_ALLOCS) += 1;
                return slot_ptr.add(HEADER);
            }
        }
    }
    // Large or over-aligned: whole buddy pages, header just
    // before the aligned user pointer records base and order.
    let pages = (size + HEADER + align).div_ceil(PAGE_SIZE as usize) as u64;
    let Some(order) = order_for_pages(pages) else {
        return core::ptr::null_mut();
    };
    let Some(base) = alloc_pages(order) else {
        return core::ptr::null_mut();
    };
    let raw = base as usize + HEADER;
    let user = raw.div_ceil(align.max(1)) * align.max(1);
    // SAFETY: base..base+pages*PAGE_SIZE is our buddy block; the
    // header sits in the 16 bytes before the user pointer.
    unsafe {
        *((user - 16) as *mut u64) = kasan::MAGIC_LARGE;
        *((user - 8) as *mut u64) = (base & 0xFFFF_FFFF_F000) | order as u64;
        *core::ptr::addr_of_mut!(LIVE_OBJECTS) += 1;
        // Large blocks are accounted in buddy pages, not slab bytes.
        *core::ptr::addr_of_mut!(TOTAL_ALLOCS) += 1;
        user as *mut u8
    }
}

/// kzalloc: kmalloc, zeroed.
pub fn kzalloc(size: usize) -> *mut u8 {
    let ptr = kmalloc(size);
    if !ptr.is_null() {
        // SAFETY: ptr is a fresh allocation of at least size bytes.
        unsafe { core::ptr::write_bytes(ptr, 0, size) };
    }
    ptr
}

/// Usable capacity of a live allocation, from its header.
fn capacity_of(ptr: *mut u8) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller passes a pointer kmalloc returned; the
    // header is the 16 bytes before it.
    unsafe {
        let magic = *((ptr as usize - 16) as *const u64);
        let word = *((ptr as usize - 8) as *const u64);
        match magic {
            kasan::MAGIC_ALLOC if ((word & 0xFF) as usize) < SLOT_SIZES.len() => {
                Some(SLOT_SIZES[(word & 0xFF) as usize] - HEADER)
            }
            kasan::MAGIC_LARGE => {
                let order = (word & 0xF) as usize;
                Some((PAGE_SIZE as usize) * (1usize << order) - HEADER)
            }
            _ => None,
        }
    }
}

/// krealloc: grow/shrink, preserving min(old, new) bytes.
pub fn krealloc(ptr: *mut u8, old_size: usize, new_size: usize) -> *mut u8 {
    if ptr.is_null() {
        return kmalloc(new_size);
    }
    if new_size == 0 {
        kfree(ptr);
        return core::ptr::null_mut();
    }
    if let Some(capacity) = capacity_of(ptr) {
        if new_size <= capacity {
            return ptr;
        }
    }
    let fresh = kmalloc(new_size);
    if fresh.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: both allocations are live; copy the overlap only.
    unsafe {
        core::ptr::copy_nonoverlapping(ptr, fresh, old_size.min(new_size));
    }
    kfree(ptr);
    fresh
}

/// kfree: validate and release. Returns false on bad magic or
/// double-free (counted, and reported to KASAN); the memory is
/// never trusted back into a free list on a bad free.
pub fn kfree(ptr: *mut u8) -> bool {
    if ptr.is_null() {
        return true; // kfree(NULL) is a no-op in Linux too.
    }
    let _guard = IrqGuard::new();
    // SAFETY: header read before ptr; validated before any use.
    unsafe {
        let magic = *((ptr as usize - 16) as *const u64);
        let word = *((ptr as usize - 8) as *const u64);
        match magic {
            kasan::MAGIC_ALLOC if ((word & 0xFF) as usize) < SLOT_SIZES.len() => {
                let class = (word & 0xFF) as usize;
                let slot_ptr = ptr.sub(HEADER);
                *(slot_ptr as *mut u64) = kasan::MAGIC_FREE;
                kasan::poison(ptr, SLOT_SIZES[class] - HEADER);
                quarantine_push(slot_ptr);
                *core::ptr::addr_of_mut!(LIVE_OBJECTS) -= 1;
                *core::ptr::addr_of_mut!(LIVE_BYTES) =
                    (*core::ptr::addr_of!(LIVE_BYTES)).saturating_sub(word >> 8);
                *core::ptr::addr_of_mut!(TOTAL_FREES) += 1;
                true
            }
            kasan::MAGIC_LARGE => {
                let order = (word & 0xF) as usize;
                let base = word & 0xFFFF_FFFF_F000;
                *((ptr as usize - 16) as *mut u64) = kasan::MAGIC_FREE;
                *core::ptr::addr_of_mut!(LIVE_OBJECTS) -= 1;
                *core::ptr::addr_of_mut!(TOTAL_FREES) += 1;
                free_pages(base, order)
            }
            _ => {
                *core::ptr::addr_of_mut!(REJECTED_FREES) += 1;
                kasan::report();
                false
            }
        }
    }
}

pub fn stats() -> (u64, u64, u64, u64, u64) {
    // SAFETY: plain reads of counters updated under IrqGuard.
    unsafe {
        (
            *core::ptr::addr_of!(LIVE_OBJECTS),
            *core::ptr::addr_of!(LIVE_BYTES),
            *core::ptr::addr_of!(TOTAL_ALLOCS),
            *core::ptr::addr_of!(TOTAL_FREES),
            *core::ptr::addr_of!(REJECTED_FREES),
        )
    }
}

pub fn slab_page_count() -> u64 {
    // SAFETY: plain read under the same contract.
    unsafe { (*core::ptr::addr_of!(SLAB_PAGES)).iter().sum() }
}

/// Rust global allocator on top of kmalloc, so alloc::Box/Vec
/// work kernel-wide from mm/ onward.
pub struct KernelAllocator;

#[global_allocator]
static GLOBAL: KernelAllocator = KernelAllocator;

// SAFETY: kmalloc returns memory meeting the layout's size and
// alignment (slab slots are 16-aligned, large path aligns up),
// or null on OOM; kfree validates before reuse.
unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        kmalloc_aligned(layout.size(), layout.align())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        kfree(ptr);
    }
}
