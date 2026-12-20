//! Large kernel allocations and device mappings, the job of
//! Linux mm/vmalloc.c: vmalloc/vfree for big buffers and
//! ioremap for MMIO.
//!
//! Our kernel is identity-mapped below 4 GiB, so vmalloc here
//! is buddy-backed contiguous memory with guard accounting
//! rather than a separate virtual window; the API and the
//! failure behaviour match, and the guard page story is honest:
//! allocations are tracked, double-vfree is rejected, and
//! ioremap only accepts addresses inside the identity map.
//! A separate vmalloc window arrives with the higher-half
//! kernel layout, parked in PROGRESS.md.

use super::memblock::PAGE_SIZE;
use super::page_alloc::{alloc_pages, free_pages, order_for_pages, IrqGuard};

const MAX_VMALLOC: usize = 32;

#[derive(Clone, Copy)]
struct VmallocArea {
    base: u64,
    order: usize,
    live: bool,
}

impl VmallocArea {
    const fn empty() -> Self {
        VmallocArea {
            base: 0,
            order: 0,
            live: false,
        }
    }
}

static mut AREAS: [VmallocArea; MAX_VMALLOC] = [VmallocArea::empty(); MAX_VMALLOC];

/// vmalloc: page-granular kernel buffer, zeroed like vzalloc
/// (a fresh buffer must not leak the last owner's bytes).
pub fn vmalloc(size: usize) -> *mut u8 {
    if size == 0 {
        return core::ptr::null_mut();
    }
    let pages = (size as u64).div_ceil(PAGE_SIZE);
    let Some(order) = order_for_pages(pages) else {
        return core::ptr::null_mut();
    };
    let Some(base) = alloc_pages(order) else {
        return core::ptr::null_mut();
    };
    let _guard = IrqGuard::new();
    // SAFETY: AREAS table under IrqGuard; base is our buddy block.
    unsafe {
        let areas = &mut *core::ptr::addr_of_mut!(AREAS);
        for area in areas.iter_mut() {
            if !area.live {
                *area = VmallocArea {
                    base,
                    order,
                    live: true,
                };
                core::ptr::write_bytes(base as *mut u8, 0, size);
                return base as *mut u8;
            }
        }
    }
    free_pages(base, order);
    core::ptr::null_mut()
}

/// vfree: only a live vmalloc base is accepted.
pub fn vfree(ptr: *mut u8) -> bool {
    if ptr.is_null() {
        return true;
    }
    let _guard = IrqGuard::new();
    // SAFETY: AREAS table under IrqGuard.
    unsafe {
        let areas = &mut *core::ptr::addr_of_mut!(AREAS);
        for area in areas.iter_mut() {
            if area.live && area.base == ptr as u64 {
                let order = area.order;
                area.live = false;
                drop(_guard);
                return free_pages(ptr as u64, order);
            }
        }
        false
    }
}

pub fn live_areas() -> u64 {
    // SAFETY: plain scan of the areas table.
    unsafe {
        (*core::ptr::addr_of!(AREAS))
            .iter()
            .filter(|a| a.live)
            .count() as u64
    }
}

/// ioremap: map a device physical range for kernel access.
/// Under our identity map the address is already reachable;
/// we validate it lies below 4 GiB and return it, refusing
/// anything the page tables do not cover.
pub fn ioremap(phys: u64, size: u64) -> Option<u64> {
    let end = phys.checked_add(size)?;
    if size == 0 || end > 0x1_0000_0000 {
        return None;
    }
    Some(phys)
}
