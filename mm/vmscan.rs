//! Page reclaim, the job of Linux mm/vmscan.c + mm/shrinker
//! plumbing: when memory runs short, clean cached pages go
//! back to the allocator and registered shrinkers give up
//! their caches before anything is OOM-killed.
//!
//! Our own Rust version: a page-cache LRU (clean pages reclaim
//! instantly, dirty pages are kept — there is no swap or
//! writeback device yet, parked in PROGRESS.md) plus a shrinker
//! registry other folders plug into. Reclaim is measured: the
//! boot test fills the cache, reclaims it, and checks the buddy
//! free count actually returns.

use super::page_alloc::{alloc_zeroed_page, free_pages, IrqGuard};

const MAX_CACHE_PAGES: usize = 256;
const MAX_SHRINKERS: usize = 8;

#[derive(Clone, Copy)]
struct CachePage {
    frame: u64,
    dirty: bool,
    live: bool,
}

impl CachePage {
    const fn empty() -> Self {
        CachePage {
            frame: 0,
            dirty: false,
            live: false,
        }
    }
}

static mut CACHE: [CachePage; MAX_CACHE_PAGES] = [CachePage::empty(); MAX_CACHE_PAGES];
type ShrinkerFn = fn(u64) -> u64;
static mut SHRINKERS: [Option<ShrinkerFn>; MAX_SHRINKERS] = [None; MAX_SHRINKERS];
static mut RECLAIMED_TOTAL: u64 = 0;

/// Add a clean page to the cache (fs/ will fill these with file
/// data; today the frame is zeroed). Returns the frame.
pub fn cache_add(dirty: bool) -> Option<u64> {
    let frame = alloc_zeroed_page()?;
    let _guard = IrqGuard::new();
    // SAFETY: CACHE table under IrqGuard.
    unsafe {
        let cache = &mut *core::ptr::addr_of_mut!(CACHE);
        for slot in cache.iter_mut() {
            if !slot.live {
                *slot = CachePage {
                    frame,
                    dirty,
                    live: true,
                };
                return Some(frame);
            }
        }
    }
    free_pages(frame, 0);
    None
}

pub fn cache_pages() -> u64 {
    // SAFETY: plain scan.
    unsafe {
        (*core::ptr::addr_of!(CACHE))
            .iter()
            .filter(|c| c.live)
            .count() as u64
    }
}

/// Register a shrinker: given a target, it frees up to that many
/// pages from its cache and returns how many it freed.
pub fn register_shrinker(shrink: fn(u64) -> u64) -> bool {
    let _guard = IrqGuard::new();
    // SAFETY: SHRINKERS table under IrqGuard.
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(SHRINKERS);
        for slot in table.iter_mut() {
            if slot.is_none() {
                *slot = Some(shrink);
                return true;
            }
        }
        false
    }
}

/// Reclaim up to `target` pages: clean cache pages first, then
/// shrinkers. Dirty pages are never dropped. Returns pages
/// actually returned to the buddy allocator.
pub fn reclaim_pages(target: u64) -> u64 {
    let mut freed = 0u64;
    let _guard = IrqGuard::new();
    // SAFETY: CACHE table under IrqGuard; frames freed after the
    // table update, still under the guard (free_pages re-masks).
    unsafe {
        let cache = &mut *core::ptr::addr_of_mut!(CACHE);
        for slot in cache.iter_mut() {
            if freed >= target {
                break;
            }
            if slot.live && !slot.dirty {
                let frame = slot.frame;
                slot.live = false;
                if free_pages(frame, 0) {
                    freed += 1;
                }
            }
        }
        if freed < target {
            let table = *core::ptr::addr_of!(SHRINKERS);
            for shrink in table.iter().flatten() {
                if freed >= target {
                    break;
                }
                freed += shrink(target - freed);
            }
        }
        *core::ptr::addr_of_mut!(RECLAIMED_TOTAL) += freed;
    }
    freed
}

pub fn reclaimed_total() -> u64 {
    // SAFETY: plain read.
    unsafe { *core::ptr::addr_of!(RECLAIMED_TOTAL) }
}

/// Writeback completed: every cached page (dirty included) can
/// now be dropped. fs/ calls this after flushing to disk; the
/// boot test uses it to clean up its dirty pages honestly.
pub fn cache_flush() -> u64 {
    let mut freed = 0u64;
    let _guard = IrqGuard::new();
    // SAFETY: CACHE table under IrqGuard.
    unsafe {
        let cache = &mut *core::ptr::addr_of_mut!(CACHE);
        for slot in cache.iter_mut() {
            if slot.live {
                let frame = slot.frame;
                slot.live = false;
                if free_pages(frame, 0) {
                    freed += 1;
                }
            }
        }
    }
    freed
}
