//! Memory management: physical frames, page tables, and the heap built on both.

pub mod frames;
pub mod heap;
pub mod paging;

/// The kernel's heap allocator. Registered as the global allocator so that `alloc` types
/// work anywhere in the kernel.
#[global_allocator]
pub static HEAP: heap::LockedHeap = heap::LockedHeap::new();
