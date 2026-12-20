//! The kernel heap.
//!
//! A first-fit allocator over the pages the page tables mapped for it. Free blocks live in
//! one list, kept sorted by address, so a block that is given back can be merged with the
//! blocks on either side of it. Allocation splits a block in two: the part handed out, and
//! whatever is left over.
//!
//! Every change to the list goes through `insert_free`, which is the only place that links a
//! block in and the only place that merges neighbours. That keeps the list sorted and
//! non-overlapping by construction rather than by every caller remembering to.
//!
//! The heap is what lets the rest of the kernel be written in ordinary Rust: `Box`, `Vec`,
//! `String`, anything in `alloc` that needs memory at run time comes from here.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

/// Bytes in front of every allocation: where the block starts and how big it is.
const HEADER_SIZE: usize = 16;
/// A leftover smaller than this is not worth keeping as a block of its own.
const MIN_BLOCK: usize = 32;

#[repr(C)]
struct BlockHeader {
    block_start: usize,
    size: usize,
}

#[repr(C)]
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

pub struct Heap {
    head: *mut FreeBlock,
    total: usize,
    in_use: usize,
}

impl Heap {
    pub const fn empty() -> Self {
        Heap {
            head: ptr::null_mut(),
            total: 0,
            in_use: 0,
        }
    }

    /// Cover one contiguous region with a single free block.
    ///
    /// # Safety
    /// `start` must be a mapped, writable, aligned region of `size` bytes that nothing else
    /// in the kernel uses.
    pub unsafe fn init(&mut self, start: usize, size: usize) {
        self.head = ptr::null_mut();
        self.total = size;
        self.in_use = 0;
        self.insert_free(start, size);
    }

    /// Put a free block into the sorted list, merging it with the block before it and the
    /// block after it when they touch.
    ///
    /// # Safety
    /// The region must be inside the heap and not overlap any block already in the list.
    unsafe fn insert_free(&mut self, address: usize, size: usize) {
        let mut previous: *mut FreeBlock = ptr::null_mut();
        let mut current = self.head;
        while !current.is_null() && (current as usize) < address {
            previous = current;
            current = (*current).next;
        }

        let mut start = address;
        let mut length = size;

        // Merge with the block before, if it ends where this one starts.
        if !previous.is_null() && previous as usize + (*previous).size == start {
            (*previous).size += length;
            start = previous as usize;
            length = (*previous).size;
            // The merged block may now also reach the next one.
            if !current.is_null() && start + length == current as usize {
                (*previous).size += (*current).size;
                (*previous).next = (*current).next;
            }
            return;
        }

        // Otherwise this block is new to the list; it may still swallow the next one.
        if !current.is_null() && start + length == current as usize {
            length += (*current).size;
            current = (*current).next;
        }

        let block = start as *mut FreeBlock;
        (*block).size = length;
        (*block).next = current;
        if previous.is_null() {
            self.head = block;
        } else {
            (*previous).next = block;
        }
    }

    /// Hand out `size` bytes aligned to `align`.
    pub unsafe fn alloc(&mut self, size: usize, align: usize) -> *mut u8 {
        let size = align_up(size.max(1), 16);
        let align = align.max(16);

        let mut previous: *mut FreeBlock = ptr::null_mut();
        let mut current = self.head;
        while !current.is_null() {
            let block = current as usize;
            let block_size = (*current).size;
            let block_end = block + block_size;
            let payload = align_up(block + HEADER_SIZE, align);

            if payload + size <= block_end {
                let following = (*current).next;

                // Unlink the block: it is about to become an allocation plus leftovers.
                if previous.is_null() {
                    self.head = following;
                } else {
                    (*previous).next = following;
                }

                // Leftover in front of the payload (only when alignment pushed it along),
                // and leftover behind it. A leftover too small to hold its own header and
                // still satisfy an allocation is not worth a block, so it stays part of
                // this one instead of becoming a block that can never be used.
                let mut used_start = payload - HEADER_SIZE;
                if used_start - block >= MIN_BLOCK {
                    self.insert_free(block, used_start - block);
                } else {
                    used_start = block;
                }
                let mut used_end = payload + size;
                if block_end - used_end >= MIN_BLOCK {
                    self.insert_free(used_end, block_end - used_end);
                } else {
                    used_end = block_end;
                }

                let header = used_start as *mut BlockHeader;
                (*header).block_start = used_start;
                (*header).size = used_end - used_start;
                self.in_use += used_end - used_start;
                return payload as *mut u8;
            }

            previous = current;
            current = (*current).next;
        }
        ptr::null_mut()
    }

    /// Give a block back.
    ///
    /// # Safety
    /// `pointer` must be a pointer this heap handed out and has not yet received back.
    pub unsafe fn dealloc(&mut self, pointer: *mut u8) {
        let header = (pointer as usize - HEADER_SIZE) as *mut BlockHeader;
        let block_start = (*header).block_start;
        let size = (*header).size;
        self.in_use -= size;
        self.insert_free(block_start, size);
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn in_use(&self) -> usize {
        self.in_use
    }
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

/// The heap behind a lock. One CPU for now, interrupts masked until the kernel is ready for
/// them, so a plain spin lock is enough; it is here from the start so that a second CPU or an
/// interrupt handler cannot walk the free list while it is being changed.
pub struct LockedHeap {
    locked: AtomicBool,
    heap: UnsafeCell<Heap>,
}

unsafe impl Sync for LockedHeap {}

impl LockedHeap {
    pub const fn new() -> Self {
        LockedHeap {
            locked: AtomicBool::new(false),
            heap: UnsafeCell::new(Heap::empty()),
        }
    }

    fn lock(&self) -> *mut Heap {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        self.heap.get()
    }

    fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    /// # Safety
    /// `start` must be a mapped, writable region of `size` bytes that nothing else uses.
    pub unsafe fn init(&self, start: usize, size: usize) {
        let heap = self.lock();
        (*heap).init(start, size);
        self.unlock();
    }

    pub fn stats(&self) -> (usize, usize) {
        let heap = self.lock();
        let result = unsafe { ((*heap).total(), (*heap).in_use()) };
        self.unlock();
        result
    }
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let heap = self.lock();
        let pointer = (*heap).alloc(layout.size(), layout.align());
        self.unlock();
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        let heap = self.lock();
        (*heap).dealloc(pointer);
        self.unlock();
    }
}
