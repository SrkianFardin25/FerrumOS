//! FerrumOS memory management folder (mm/).
//!
//! In Linux this folder owns all of memory: early memblock,
//! the buddy page allocator (page_alloc.c), slab/kmalloc
//! (slub.c), page tables and demand paging (memory.c), VMAs
//! (mmap.c, mprotect.c), vmalloc/ioremap (vmalloc.c), shared
//! memory (shmem.c, memfd.c), reclaim (vmscan.c), OOM policy
//! (oom_kill.c), memcg (memcontrol.c), hardened usercopy
//! (usercopy.c), migration (migrate.c) and KASAN (kasan/).
//! Our own Rust version does those jobs for real on the one
//! CPU we boot: firmware memory map read, arena reserved,
//! buddy + slab allocators live (slab is the Rust global
//! allocator), our own page tables in CR3 with NX heap,
//! mmap VMAs faulted in through the real #PF trap, mprotect,
//! brk, memfd aliasing, reclaim, OOM/memcg accounting — each
//! proved in the boot output with measured numbers.
//!
//! Parked with reasons in PROGRESS.md: swap/zswap (no block
//! device yet), NUMA/hotplug/balloon (one CPU, fixed RAM),
//! DAMON/KMSAN (need user space / compiler instrumentation),
//! hugetlbfs/userfaultfd/mseal (need fs/ + user processes),
//! secretmem/ksm/compaction policy (later, on real workloads).

pub mod kasan;
pub mod memblock;
pub mod memory;
pub mod oom;
pub mod page_alloc;
pub mod slab;
pub mod vmalloc;
pub mod vmscan;

use crate::arch_kernel::{time as arch_time, write_u64, Writer};
use core::sync::atomic::{AtomicU64, Ordering};

fn report(write: Writer, name: &str, ok: bool) -> bool {
    write("mm: ");
    write(name);
    write(if ok { " OK\r\n" } else { " FAILED\r\n" });
    ok
}

fn test_buddy(write: Writer, arena_pages: u64) -> bool {
    // Whole-arena block first, while nothing is allocated: this
    // also proves coalescing seeded the tree correctly.
    let max_order = arena_pages.trailing_zeros() as usize;
    let whole = page_alloc::alloc_pages(max_order);
    let whole_ok = whole.is_some() && page_alloc::free_page_count() == 0;
    let freed = whole.map(|base| page_alloc::free_pages(base, max_order));
    let restored = page_alloc::free_page_count() == arena_pages;

    // Huge 2 MiB block (order 9): alignment and end-to-end write.
    let huge = page_alloc::alloc_pages(9);
    let huge_ok = match huge {
        Some(base) if base % 0x20_0000 == 0 => {
            // SAFETY: base is our 2 MiB buddy block, identity-mapped.
            unsafe {
                *(base as *mut u64) = 0x00FE_2205;
                *((base + 0x20_0000 - 8) as *mut u64) = 0x00FE_2205;
                *(base as *const u64) == 0x00FE_2205
                    && *((base + 0x20_0000 - 8) as *const u64) == 0x00FE_2205
            }
        }
        _ => false,
    };
    let huge_freed = huge.map(|base| page_alloc::free_pages(base, 9)).unwrap_or(false);

    // Distinct single frames, double-free and wrong-order frees
    // rejected, then everything returns (coalescing check).
    let mut frames = [0u64; 64];
    let mut distinct = true;
    for i in 0..frames.len() {
        match page_alloc::alloc_pages(0) {
            Some(frame) => {
                if frames[..i].contains(&frame) {
                    distinct = false;
                }
                frames[i] = frame;
            }
            None => distinct = false,
        }
    }
    let double_free_rejected = !page_alloc::free_pages(frames[0], 0)
        || !page_alloc::free_pages(frames[0], 0);
    let wrong_order_rejected = !page_alloc::free_pages(frames[1], 3);
    let mut all_freed = true;
    for frame in frames.iter().skip(1) {
        all_freed &= page_alloc::free_pages(*frame, 0);
    }
    let coalesced = page_alloc::free_page_count() == arena_pages;

    // Measured fast path: alloc+free one frame, 10k rounds.
    let start = arch_time::read_tsc();
    for _ in 0..10_000 {
        if let Some(frame) = page_alloc::alloc_pages(0) {
            page_alloc::free_pages(frame, 0);
        }
    }
    let cycles = arch_time::read_tsc().wrapping_sub(start) / 10_000;
    write("page_alloc: buddy alloc+free avg ");
    write_u64(write, cycles);
    write(" TSC cycles over 10000 rounds\r\n");

    report(
        write,
        "buddy (whole arena, 2MiB huge, distinct, bad frees rejected, coalesce)",
        whole_ok
            && freed == Some(true)
            && restored
            && huge_ok
            && huge_freed
            && distinct
            && double_free_rejected
            && wrong_order_rejected
            && all_freed
            && coalesced
            && cycles > 0,
    )
}

fn test_slab(write: Writer) -> bool {
    let a = slab::kmalloc(24);
    let b = slab::kzalloc(200);
    let mut ok = !a.is_null() && !b.is_null() && a != b;
    if ok {
        // SAFETY: a/b are live allocations of the sizes requested.
        unsafe {
            core::ptr::write_bytes(a, 0xA5, 24);
            ok = (0..200).all(|i| *b.add(i) == 0)
                && (0..24).all(|i| *a.add(i) == 0xA5);
        }
    }
    // krealloc grows and preserves contents.
    let grown = slab::krealloc(a, 24, 3000);
    if !grown.is_null() {
        // SAFETY: grown holds the preserved 24 bytes.
        ok &= unsafe { (0..24).all(|i| *grown.add(i) == 0xA5) };
    } else {
        ok = false;
    }
    slab::kfree(grown);
    slab::kfree(b);

    // Double-free is rejected and counted, never recycled.
    let c = slab::kmalloc(64);
    let first = slab::kfree(c);
    let second = slab::kfree(c);
    ok &= first && !second;

    // Use-after-free write is caught by quarantine poison check.
    let reports_before = kasan::reports();
    let d = slab::kmalloc(64);
    slab::kfree(d);
    if !d.is_null() {
        // SAFETY: deliberate test write into quarantined memory
        // we still own; KASAN must catch it on flush.
        unsafe { *d = 0xFF };
    }
    slab::flush_quarantine();
    ok &= kasan::reports() > reports_before;

    // Rust alloc works on kmalloc: Vec + Box round-trip.
    let mut vec = alloc::vec::Vec::new();
    for i in 0..1000u64 {
        vec.push(i);
    }
    let boxed = alloc::boxed::Box::new(0xFE22u64);
    ok &= vec.iter().sum::<u64>() == 499_500 && *boxed == 0xFE22;
    drop(vec);
    drop(boxed);

    let start = arch_time::read_tsc();
    for _ in 0..10_000 {
        let ptr = slab::kmalloc(64);
        slab::kfree(ptr);
    }
    let cycles = arch_time::read_tsc().wrapping_sub(start) / 10_000;
    write("slab: kmalloc(64)+kfree avg ");
    write_u64(write, cycles);
    write(" TSC cycles over 10000 rounds (quarantine included)\r\n");

    report(
        write,
        "slab (kmalloc/kzalloc/krealloc, double-free + UAF caught, Vec/Box)",
        ok && cycles > 0,
    )
}

fn test_virtual(write: Writer, arena_base: u64) -> bool {
    let mut ok = memory::tables_live()
        && memory::translate_kernel(arena_base) == Some(arena_base)
        && memory::nx_huge_blocks() > 0;
    write("memory: own page tables in CR3, identity map verified, ");
    write_u64(write, memory::nx_huge_blocks());
    write(" NX heap blocks\r\n");

    // Demand paging through the real trap: mmap has no frames
    // until the first write faults one in.
    let Some(va) = memory::mmap_anon(
        3 * memblock::PAGE_SIZE,
        memory::PROT_READ | memory::PROT_WRITE,
    ) else {
        return report(write, "mmap demand paging", false);
    };
    ok &= memory::translate_user(va).is_none();
    let faults_before = memory::fault_stats().0;
    // SAFETY: va is our RW VMA; the write raises #PF and the
    // handler maps a zeroed frame before retrying.
    unsafe {
        core::ptr::write_volatile(va as *mut u64, 0xD34D_B33F);
        core::ptr::write_volatile((va + 2 * memblock::PAGE_SIZE) as *mut u64, 42);
        ok = ok
            && core::ptr::read_volatile(va as *const u64) == 0xD34D_B33F
            && core::ptr::read_volatile((va + 2 * memblock::PAGE_SIZE) as *const u64) == 42;
    }
    ok &= memory::fault_stats().0 >= faults_before + 2;
    ok &= memory::rss_pages() >= 2;

    // usercopy: in-range works, kernel address and read-only
    // VMA are refused.
    let msg = b"ferrum-mm";
    let copied = memory::copy_to_user(va + 64, msg);
    let mut back = [0u8; 9];
    let read_back = memory::copy_from_user(&mut back, va + 64);
    ok &= copied == 9 && read_back == 9 && &back == msg;
    ok &= memory::copy_to_user(arena_base, msg) == 0;
    let Some(ro) = memory::mmap_anon(memblock::PAGE_SIZE, memory::PROT_READ) else {
        return report(write, "mmap demand paging", false);
    };
    ok &= memory::copy_to_user(ro, msg) == 0;
    // Fault outside any VMA is rejected by the handler logic.
    ok &= !memory::handle_fault(memory::USER_BASE + memory::USER_SIZE - 4096, true, false);

    // mprotect toggles the PTE writable bit for real.
    ok &= memory::mprotect(va, memory::PROT_READ)
        && memory::translate_user(va).map(|(_, w, _)| !w).unwrap_or(false)
        && memory::mprotect(va, memory::PROT_READ | memory::PROT_WRITE)
        && memory::translate_user(va).map(|(_, w, _)| w).unwrap_or(false);

    // Migration: same VA, same data, different frame.
    let frame_before = memory::translate_user(va).map(|(f, _, _)| f);
    ok &= memory::migrate_user_page(va);
    let frame_after = memory::translate_user(va).map(|(f, _, _)| f);
    // SAFETY: va still maps our migrated page.
    ok &= frame_before.is_some()
        && frame_after.is_some()
        && frame_before != frame_after
        && unsafe { core::ptr::read_volatile(va as *const u64) } == 0xD34D_B33F;

    ok &= memory::munmap(va) && memory::munmap(ro);
    ok &= memory::translate_user(va).is_none();

    // brk heap grows, faults in, shrinks back.
    let heap = memory::sbrk(8192);
    ok &= heap.is_some();
    if let Some(base) = heap {
        // SAFETY: base is the fresh heap VMA start.
        unsafe { core::ptr::write_volatile(base as *mut u64, 7) };
        ok &= unsafe { core::ptr::read_volatile(base as *const u64) } == 7;
    }
    ok &= memory::sbrk(-8192).is_some()
        && memory::brk_current() == memory::USER_BASE + 0x10_0000;

    report(
        write,
        "virtual (CR3+NX, #PF demand paging, usercopy, mprotect, migrate, brk)",
        ok,
    )
}

fn test_shmem_vmalloc(write: Writer) -> bool {
    let mut ok = true;
    // memfd aliasing: two mappings, one set of frames.
    let Some(fd) = memory::memfd_create(2) else {
        return report(write, "shmem/memfd + vmalloc/ioremap", false);
    };
    let first = memory::mmap_shared(fd, memory::PROT_READ | memory::PROT_WRITE);
    let second = memory::mmap_shared(fd, memory::PROT_READ | memory::PROT_WRITE);
    match (first, second) {
        (Some(a), Some(b)) if a != b => {
            // SAFETY: both are RW VMAs over the same memfd frames.
            unsafe {
                core::ptr::write_volatile(a as *mut u64, 0x5A5A_1234);
                ok &= core::ptr::read_volatile(b as *const u64) == 0x5A5A_1234;
            }
            ok &= memory::munmap(a) && memory::munmap(b);
        }
        _ => ok = false,
    }

    let buf = vmalloc::vmalloc(100_000);
    ok &= !buf.is_null();
    if !buf.is_null() {
        // SAFETY: buf is a 100000-byte zeroed vmalloc area.
        unsafe {
            ok &= *buf == 0 && *buf.add(99_999) == 0;
            *buf.add(99_999) = 9;
            ok &= *buf.add(99_999) == 9;
        }
    }
    ok &= vmalloc::vfree(buf) && !vmalloc::vfree(buf);
    ok &= vmalloc::ioremap(0xFEE0_0000, 4096) == Some(0xFEE0_0000)
        && vmalloc::ioremap(0x1_0000_0000, 4096).is_none();

    report(write, "shmem/memfd aliasing + vmalloc/ioremap", ok)
}

static SHRINKER_CALLS: AtomicU64 = AtomicU64::new(0);

fn test_shrinker(target: u64) -> u64 {
    SHRINKER_CALLS.fetch_add(1, Ordering::Relaxed);
    let _ = target;
    0
}

fn test_reclaim_oom(write: Writer) -> bool {
    let mut ok = vmscan::register_shrinker(test_shrinker);
    let free_before = page_alloc::free_page_count();
    for _ in 0..16 {
        ok &= vmscan::cache_add(false).is_some();
    }
    for _ in 0..2 {
        ok &= vmscan::cache_add(true).is_some();
    }
    ok &= page_alloc::free_page_count() == free_before - 18;
    let reclaimed = vmscan::reclaim_pages(16);
    ok &= reclaimed == 16 && page_alloc::free_page_count() == free_before - 2;
    // Dirty pages survive reclaim; shrinker is consulted.
    let again = vmscan::reclaim_pages(4);
    ok &= again == 0
        && vmscan::cache_pages() == 2
        && SHRINKER_CALLS.load(Ordering::Relaxed) >= 1;
    ok &= vmscan::cache_flush() == 2 && page_alloc::free_page_count() == free_before;

    // OOM victim: biggest RSS, protected task never chosen.
    let candidates = [(100u64, 0i64), (5000, -1000), (900, 0), (50, 500)];
    ok &= oom::pick_victim(&candidates) == Some(2);
    ok &= oom::oom_score(5000, -1000) == 0;

    // memcg hard limit with exact accounting.
    let group = oom::memcg_create(10);
    ok &= match group {
        Some(id) => {
            oom::memcg_charge(id, 10)
                && !oom::memcg_charge(id, 1)
                && oom::memcg_used(id) == 10
                && oom::memcg_uncharge(id, 4)
                && oom::memcg_charge(id, 4)
                && oom::memcg_used(id) == 10
        }
        None => false,
    };

    report(write, "reclaim (clean only, shrinker) + OOM victim + memcg limit", ok)
}

/// Bring up mm/: memblock, buddy, slab, page tables, fault gate,
/// then prove every subsystem in boot output. True only if all
/// of it held; a partial mm is reported as failure, not done.
pub fn init(write: Writer, system_table: usize) -> bool {
    write("FerrumOS memory: mm/\r\n");
    let Some(block) = memblock::init(write, system_table) else {
        write("mm/ FAIL: memblock\r\n");
        return false;
    };
    page_alloc::init(block.arena_base, block.arena_pages);

    let mut ok = page_alloc::arena_base() == block.arena_base
        && page_alloc::total_pages() == block.arena_pages;
    ok &= test_buddy(write, block.arena_pages);
    ok &= test_slab(write);

    if !memory::init_page_tables(block.arena_base, block.arena_pages) {
        write("mm/ FAIL: page tables\r\n");
        return false;
    }
    memory::install_fault_gate();
    write("memory: page-fault gate installed (IDT vector 14)\r\n");

    ok &= test_virtual(write, block.arena_base);
    ok &= test_shmem_vmalloc(write);
    ok &= test_reclaim_oom(write);

    let (allocs, frees, rejected, failed, peak) = page_alloc::stats();
    let (live_obj, live_bytes, slab_allocs, slab_frees, slab_rejected) = slab::stats();
    let (faults, faults_rejected) = memory::fault_stats();
    write("vmstat: firmware ");
    write_u64(write, block.total_mib);
    write(" MiB total/");
    write_u64(write, block.conventional_mib);
    write(" conventional/");
    write_u64(write, block.descriptors);
    write(" descriptors, arena ");
    write_u64(write, block.arena_pages);
    write(" pages, free ");
    write_u64(write, page_alloc::free_page_count());
    write(", peak used ");
    write_u64(write, peak);
    write(", buddy alloc/free ");
    write_u64(write, allocs);
    write("/");
    write_u64(write, frees);
    write(", rejected frees ");
    write_u64(write, rejected + slab_rejected);
    write(", failed allocs ");
    write_u64(write, failed);
    write(", slab live ");
    write_u64(write, live_obj);
    write(" obj/");
    write_u64(write, live_bytes);
    write(" B (alloc/free ");
    write_u64(write, slab_allocs);
    write("/");
    write_u64(write, slab_frees);
    write("), slab pages ");
    write_u64(write, slab::slab_page_count());
    write(", faults handled/rejected ");
    write_u64(write, faults);
    write("/");
    write_u64(write, faults_rejected);
    write(", rss ");
    write_u64(write, memory::rss_pages());
    write(" pages, vmas ");
    write_u64(write, memory::vma_count());
    write(", kasan reports ");
    write_u64(write, kasan::reports());
    write(", quarantined ");
    write_u64(write, kasan::quarantined());
    write(", reclaimed ");
    write_u64(write, vmscan::reclaimed_total());
    write(" pages, vmalloc live ");
    write_u64(write, vmalloc::live_areas());
    write("\r\n");
    write(if ok { "mm/ OK\r\n" } else { "mm/ FAIL\r\n" });
    ok
}
