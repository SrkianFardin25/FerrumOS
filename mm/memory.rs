//! Virtual memory, the job of Linux mm/memory.c + mm/mmap.c +
//! mm/mprotect.c + mm/usercopy.c + mm/shmem.c: page tables,
//! VMAs, demand paging through the real page-fault trap,
//! protection changes, and checked copies across the
//! kernel/user boundary.
//!
//! Our own Rust version: we build our own 4-level page tables
//! (identity map for the kernel below 4 GiB, NX on the allocator
//! arena), switch CR3 to them, and manage a 2 MiB user window
//! at 1 GiB with 4 KiB pages. mmap creates VMAs without frames;
//! the first touch raises a real #PF, our handler allocates a
//! zeroed frame and maps it — demand paging, not a simulation.
//! Ring-3 execution itself arrives with fs/ (user processes are
//! parked in PROGRESS.md); the address-space machinery it needs
//! is built and proved here.

use super::memblock::PAGE_SIZE;
use super::page_alloc::{alloc_zeroed_page, free_pages, IrqGuard};
use core::sync::atomic::{AtomicU64, Ordering};

pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;

/// User window: 2 MiB at 1 GiB, managed with 4 KiB pages.
pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_SIZE: u64 = 0x20_0000;
const USER_PAGES: usize = (USER_SIZE / PAGE_SIZE) as usize;
/// brk heap lives in the top half of the window.
const BRK_BASE: u64 = USER_BASE + 0x10_0000;

const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_USER: u64 = 1 << 2;
const PTE_HUGE: u64 = 1 << 7;
const PTE_NX: u64 = 1 << 63;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[repr(align(4096))]
struct Table([u64; 512]);

static mut PML4: Table = Table([0; 512]);
static mut PDPT: Table = Table([0; 512]);
static mut PD: [Table; 4] = [Table([0; 512]), Table([0; 512]), Table([0; 512]), Table([0; 512])];
static mut USER_PT: Table = Table([0; 512]);
static mut TABLES_LIVE: bool = false;

static FAULTS_HANDLED: AtomicU64 = AtomicU64::new(0);
static FAULTS_REJECTED: AtomicU64 = AtomicU64::new(0);

fn table_addr(table: *const Table) -> u64 {
    table as u64
}

/// Build our page tables and switch CR3 to them. Identity map
/// 0..4 GiB with 2 MiB pages so kernel, stacks, firmware tables
/// and MMIO keep working at the same addresses; the allocator
/// arena's fully-covered 2 MiB blocks become NX, and the user
/// window's block is replaced by a 4 KiB page table.
pub fn init_page_tables(arena_base: u64, arena_pages: u64) -> bool {
    // SAFETY: tables are statics we own; interrupts are off at
    // this boot stage, and the identity map covers the running
    // code, stack and data, so the CR3 switch is seamless.
    unsafe {
        let pml4 = &mut *core::ptr::addr_of_mut!(PML4);
        let pdpt = &mut *core::ptr::addr_of_mut!(PDPT);
        let pd = &mut *core::ptr::addr_of_mut!(PD);
        let user_pt = &mut *core::ptr::addr_of_mut!(USER_PT);

        for entry in pml4.0.iter_mut() {
            *entry = 0;
        }
        for entry in user_pt.0.iter_mut() {
            *entry = 0;
        }
        pml4.0[0] = table_addr(pdpt) | PTE_PRESENT | PTE_WRITABLE | PTE_USER;
        let arena_end = arena_base + arena_pages * PAGE_SIZE;
        for (i, pd_table) in pd.iter_mut().enumerate() {
            pdpt.0[i] = table_addr(pd_table) | PTE_PRESENT | PTE_WRITABLE | PTE_USER;
            for (j, entry) in pd_table.0.iter_mut().enumerate() {
                let phys = ((i * 512 + j) as u64) * 0x20_0000;
                let mut flags = PTE_PRESENT | PTE_WRITABLE | PTE_HUGE;
                // NX on 2 MiB blocks fully inside the arena: heap
                // data must never be executable.
                if phys >= arena_base && phys + 0x20_0000 <= arena_end {
                    flags |= PTE_NX;
                }
                *entry = phys | flags;
            }
        }
        // User window block (1 GiB) gets the 4 KiB table instead
        // of a huge identity page. Arena and image are below
        // 1 GiB by construction (memblock cap), so nothing live
        // loses its mapping here.
        pd[1].0[0] = table_addr(user_pt) | PTE_PRESENT | PTE_WRITABLE | PTE_USER;

        // Enable NXE so the NX bit is honoured, and WP so ring 0
        // cannot write read-only pages either.
        let mut efer: u64;
        core::arch::asm!(
            "mov ecx, 0xC0000080",
            "rdmsr",
            "shl rdx, 32",
            "or rax, rdx",
            out("rax") efer,
            out("rdx") _,
            out("rcx") _,
        );
        efer |= 1 << 11;
        core::arch::asm!(
            "mov ecx, 0xC0000080",
            "mov rdx, {v}",
            "shr rdx, 32",
            "mov eax, {v:e}",
            "wrmsr",
            v = in(reg) efer,
            out("rax") _,
            out("rdx") _,
            out("rcx") _,
        );
        let mut cr0: u64;
        core::arch::asm!("mov {v}, cr0", v = out(reg) cr0);
        cr0 |= 1 << 16; // WP
        core::arch::asm!("mov cr0, {v}", v = in(reg) cr0);

        let cr3 = table_addr(pml4);
        core::arch::asm!("mov cr3, {v}", v = in(reg) cr3);
        *core::ptr::addr_of_mut!(TABLES_LIVE) = true;
    }
    true
}

pub fn tables_live() -> bool {
    // SAFETY: plain read of a boot-time flag.
    unsafe { *core::ptr::addr_of!(TABLES_LIVE) }
}

fn invlpg(va: u64) {
    // SAFETY: invlpg on a canonical address we manage; dropping a
    // stale TLB entry is always safe.
    unsafe { core::arch::asm!("invlpg [{v}]", v = in(reg) va) };
}

fn prot_flags(prot: u64) -> u64 {
    let mut flags = PTE_PRESENT | PTE_USER;
    if prot & PROT_WRITE != 0 {
        flags |= PTE_WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        flags |= PTE_NX;
    }
    flags
}

/// Map one user-window page to a frame with the given protection.
pub fn map_user_page(va: u64, phys: u64, prot: u64) -> bool {
    if !(USER_BASE..USER_BASE + USER_SIZE).contains(&va) || !va.is_multiple_of(PAGE_SIZE) {
        return false;
    }
    let _guard = IrqGuard::new();
    // SAFETY: index is bounds-checked against the window size.
    unsafe {
        let pt = &mut *core::ptr::addr_of_mut!(USER_PT);
        let index = ((va - USER_BASE) / PAGE_SIZE) as usize;
        pt.0[index] = (phys & ADDR_MASK) | prot_flags(prot);
    }
    invlpg(va);
    true
}

/// Remove a user-window mapping; returns the frame that was
/// mapped, if any, so the caller can free or keep it.
pub fn unmap_user_page(va: u64) -> Option<u64> {
    if !(USER_BASE..USER_BASE + USER_SIZE).contains(&va) || !va.is_multiple_of(PAGE_SIZE) {
        return None;
    }
    let _guard = IrqGuard::new();
    // SAFETY: index is bounds-checked against the window size.
    let old = unsafe {
        let pt = &mut *core::ptr::addr_of_mut!(USER_PT);
        let index = ((va - USER_BASE) / PAGE_SIZE) as usize;
        let entry = pt.0[index];
        pt.0[index] = 0;
        entry
    };
    invlpg(va);
    if old & PTE_PRESENT != 0 {
        Some(old & ADDR_MASK)
    } else {
        None
    }
}

/// Walk the user page table: (frame, writable, executable).
pub fn translate_user(va: u64) -> Option<(u64, bool, bool)> {
    if !(USER_BASE..USER_BASE + USER_SIZE).contains(&va) {
        return None;
    }
    // SAFETY: index is bounds-checked against the window size.
    unsafe {
        let pt = &*core::ptr::addr_of!(USER_PT);
        let entry = pt.0[((va - USER_BASE) / PAGE_SIZE) as usize];
        if entry & PTE_PRESENT == 0 {
            return None;
        }
        Some((
            entry & ADDR_MASK,
            entry & PTE_WRITABLE != 0,
            entry & PTE_NX == 0,
        ))
    }
}

// --- VMAs ------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum VmaKind {
    Free,
    Anon,
    Shared(u32),
    Heap,
}

#[derive(Clone, Copy)]
struct Vma {
    start: u64,
    len: u64,
    prot: u64,
    kind: VmaKind,
}

impl Vma {
    const fn free() -> Self {
        Vma {
            start: 0,
            len: 0,
            prot: 0,
            kind: VmaKind::Free,
        }
    }
}

const MAX_VMAS: usize = 32;
static mut VMAS: [Vma; MAX_VMAS] = [Vma::free(); MAX_VMAS];
static mut NEXT_MMAP: u64 = USER_BASE;
static mut BRK: u64 = BRK_BASE;
static mut RSS_PAGES: u64 = 0;

fn find_vma(va: u64) -> Option<usize> {
    // SAFETY: plain scan of the VMA table under caller context
    // (boot/tests, or the fault handler with interrupts off).
    unsafe {
        let vmas = &*core::ptr::addr_of!(VMAS);
        (0..MAX_VMAS).find(|&i| {
            vmas[i].kind != VmaKind::Free
                && va >= vmas[i].start
                && va < vmas[i].start + vmas[i].len
        })
    }
}

fn alloc_vma(start: u64, len: u64, prot: u64, kind: VmaKind) -> bool {
    // SAFETY: same contract as find_vma.
    unsafe {
        let vmas = &mut *core::ptr::addr_of_mut!(VMAS);
        for vma in vmas.iter_mut() {
            if vma.kind == VmaKind::Free {
                *vma = Vma {
                    start,
                    len,
                    prot,
                    kind,
                };
                return true;
            }
        }
        false
    }
}

pub fn vma_count() -> u64 {
    // SAFETY: plain scan.
    unsafe {
        (*core::ptr::addr_of!(VMAS))
            .iter()
            .filter(|v| v.kind != VmaKind::Free)
            .count() as u64
    }
}

pub fn rss_pages() -> u64 {
    // SAFETY: plain read; updated in fault/munmap paths.
    unsafe { *core::ptr::addr_of!(RSS_PAGES) }
}

/// mmap anonymous memory: create a VMA, no frames yet. Pages
/// arrive on first touch through the fault handler.
pub fn mmap_anon(len: u64, prot: u64) -> Option<u64> {
    let pages = len.div_ceil(PAGE_SIZE);
    if pages == 0 || pages as usize > USER_PAGES / 2 {
        return None;
    }
    let _guard = IrqGuard::new();
    // SAFETY: NEXT_MMAP is only advanced here, under IrqGuard.
    unsafe {
        let start = *core::ptr::addr_of!(NEXT_MMAP);
        let end = start + pages * PAGE_SIZE;
        if end > BRK_BASE {
            return None;
        }
        if !alloc_vma(start, pages * PAGE_SIZE, prot, VmaKind::Anon) {
            return None;
        }
        *core::ptr::addr_of_mut!(NEXT_MMAP) = end;
        Some(start)
    }
}

/// munmap a whole VMA (partial unmaps arrive with user
/// processes): unmap every page, free anonymous frames, keep
/// shared frames alive for their other mappings.
pub fn munmap(start: u64) -> bool {
    let Some(index) = find_vma(start) else {
        return false;
    };
    // SAFETY: VMA table access under the same contract.
    let vma = unsafe { (*core::ptr::addr_of!(VMAS))[index] };
    if vma.start != start {
        return false;
    }
    let mut va = vma.start;
    while va < vma.start + vma.len {
        if let Some(frame) = unmap_user_page(va) {
            if vma.kind == VmaKind::Anon || vma.kind == VmaKind::Heap {
                free_pages(frame, 0);
                // SAFETY: RSS accounting under fault/munmap paths.
                unsafe { *core::ptr::addr_of_mut!(RSS_PAGES) -= 1 };
            }
        }
        va += PAGE_SIZE;
    }
    // SAFETY: clearing the VMA slot we just unmapped.
    unsafe {
        (*core::ptr::addr_of_mut!(VMAS))[index] = Vma::free();
    }
    true
}

/// mprotect a whole VMA: update the VMA and every present PTE.
pub fn mprotect(start: u64, prot: u64) -> bool {
    let Some(index) = find_vma(start) else {
        return false;
    };
    // SAFETY: VMA table access under the same contract.
    let vma = unsafe {
        let vmas = &mut *core::ptr::addr_of_mut!(VMAS);
        if vmas[index].start != start {
            return false;
        }
        vmas[index].prot = prot;
        vmas[index]
    };
    let mut va = vma.start;
    while va < vma.start + vma.len {
        if let Some((frame, _, _)) = translate_user(va) {
            map_user_page(va, frame, prot);
        }
        va += PAGE_SIZE;
    }
    true
}

/// sbrk: grow or shrink the heap VMA at BRK_BASE.
pub fn sbrk(delta: i64) -> Option<u64> {
    let _guard = IrqGuard::new();
    // SAFETY: BRK and its VMA are only touched here/fault path.
    unsafe {
        let old = *core::ptr::addr_of!(BRK);
        let new = (old as i64).checked_add(delta)? as u64;
        if !(BRK_BASE..=USER_BASE + USER_SIZE).contains(&new) {
            return None;
        }
        if old == BRK_BASE && new > BRK_BASE {
            if !alloc_vma(BRK_BASE, new - BRK_BASE, PROT_READ | PROT_WRITE, VmaKind::Heap) {
                return None;
            }
        } else if let Some(index) = find_vma(BRK_BASE) {
            let vmas = &mut *core::ptr::addr_of_mut!(VMAS);
            if new == BRK_BASE {
                // Shrink to nothing: free frames, drop the VMA.
                let len = vmas[index].len;
                vmas[index] = Vma::free();
                drop(_guard);
                let mut va = BRK_BASE;
                while va < BRK_BASE + len {
                    if let Some(frame) = unmap_user_page(va) {
                        free_pages(frame, 0);
                        *core::ptr::addr_of_mut!(RSS_PAGES) -= 1;
                    }
                    va += PAGE_SIZE;
                }
                let _guard2 = IrqGuard::new();
                *core::ptr::addr_of_mut!(BRK) = new;
                return Some(old);
            }
            vmas[index].len = new - BRK_BASE;
        }
        *core::ptr::addr_of_mut!(BRK) = new;
        Some(old)
    }
}

pub fn brk_current() -> u64 {
    // SAFETY: plain read.
    unsafe { *core::ptr::addr_of!(BRK) }
}

// --- shared memory (shmem / memfd) -----------------------------------

const MAX_SHMEM: usize = 4;
const MAX_SHMEM_PAGES: usize = 16;

#[derive(Clone, Copy)]
struct Shmem {
    frames: [u64; MAX_SHMEM_PAGES],
    pages: usize,
    live: bool,
}

impl Shmem {
    const fn empty() -> Self {
        Shmem {
            frames: [0; MAX_SHMEM_PAGES],
            pages: 0,
            live: false,
        }
    }
}

static mut SHMEM: [Shmem; MAX_SHMEM] = [Shmem::empty(); MAX_SHMEM];

/// memfd_create: a shared-memory object backed by real frames,
/// zeroed at birth, mappable into several VMAs at once.
pub fn memfd_create(pages: usize) -> Option<u32> {
    if pages == 0 || pages > MAX_SHMEM_PAGES {
        return None;
    }
    let _guard = IrqGuard::new();
    // SAFETY: SHMEM table under IrqGuard, one CPU.
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(SHMEM);
        for (id, obj) in table.iter_mut().enumerate() {
            if !obj.live {
                let mut made = 0usize;
                while made < pages {
                    match alloc_zeroed_page() {
                        Some(frame) => {
                            obj.frames[made] = frame;
                            made += 1;
                        }
                        None => {
                            for frame in obj.frames.iter().take(made) {
                                free_pages(*frame, 0);
                            }
                            return None;
                        }
                    }
                }
                obj.pages = pages;
                obj.live = true;
                return Some(id as u32);
            }
        }
        None
    }
}

/// mmap a memfd: VMA whose faults map the object's own frames,
/// so two mappings alias the same physical pages.
pub fn mmap_shared(id: u32, prot: u64) -> Option<u64> {
    let _guard = IrqGuard::new();
    // SAFETY: SHMEM/NEXT_MMAP under IrqGuard.
    unsafe {
        let table = &*core::ptr::addr_of!(SHMEM);
        let obj = table.get(id as usize)?;
        if !obj.live {
            return None;
        }
        let pages = obj.pages as u64;
        let start = *core::ptr::addr_of!(NEXT_MMAP);
        let end = start + pages * PAGE_SIZE;
        if end > BRK_BASE {
            return None;
        }
        if !alloc_vma(start, pages * PAGE_SIZE, prot, VmaKind::Shared(id)) {
            return None;
        }
        *core::ptr::addr_of_mut!(NEXT_MMAP) = end;
        Some(start)
    }
}

// --- fault handling ----------------------------------------------------

/// The mm fault handler, Linux handle_mm_fault in spirit: a
/// not-present fault inside a VMA with matching protection gets
/// a frame (zeroed anon, or the shared object's frame); anything
/// else is rejected and counted. Returns true when the faulting
/// instruction may retry.
pub fn handle_fault(va: u64, write: bool, exec: bool) -> bool {
    let Some(index) = find_vma(va) else {
        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    // SAFETY: VMA read under fault-handler contract (IF off).
    let vma = unsafe { (*core::ptr::addr_of!(VMAS))[index] };
    if (write && vma.prot & PROT_WRITE == 0)
        || (exec && vma.prot & PROT_EXEC == 0)
        || vma.prot & PROT_READ == 0
    {
        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let page_va = va & !(PAGE_SIZE - 1);
    if translate_user(page_va).is_some() {
        // Present but faulted: a protection fault we do not fix.
        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let frame = match vma.kind {
        VmaKind::Anon | VmaKind::Heap => match alloc_zeroed_page() {
            Some(frame) => {
                // SAFETY: RSS accounting in the fault path.
                unsafe { *core::ptr::addr_of_mut!(RSS_PAGES) += 1 };
                frame
            }
            None => {
                FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        },
        VmaKind::Shared(id) => {
            let offset = ((page_va - vma.start) / PAGE_SIZE) as usize;
            // SAFETY: id/offset come from the VMA we created.
            unsafe {
                let table = &*core::ptr::addr_of!(SHMEM);
                match table.get(id as usize) {
                    Some(obj) if obj.live && offset < obj.pages => obj.frames[offset],
                    _ => {
                        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                }
            }
        }
        VmaKind::Free => return false,
    };
    if map_user_page(page_va, frame, vma.prot) {
        FAULTS_HANDLED.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
        false
    }
}

pub fn fault_stats() -> (u64, u64) {
    (
        FAULTS_HANDLED.load(Ordering::Relaxed),
        FAULTS_REJECTED.load(Ordering::Relaxed),
    )
}

// Real #PF entry: the stub saves caller-saved registers, calls
// the Rust handler with the error code, and either retries the
// instruction (handled) or halts loudly (unhandled). Assembly
// because the CPU demands it; the gate is installed by patching
// IDT vector 14, which arch/x86/kernel/ left as fatal.
core::arch::global_asm!(
    ".global ferrum_pf_stub",
    "ferrum_pf_stub:",
    "push rax",
    "push rcx",
    "push rdx",
    "push rsi",
    "push rdi",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push rbp",
    "mov rbp, rsp",
    "and rsp, -16",
    "sub rsp, 32",
    "mov rcx, [rbp + 80]",
    "call ferrum_mm_fault",
    "mov byte ptr [rip + FERRUM_PF_RESULT], al",
    "mov rsp, rbp",
    "pop rbp",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rdi",
    "pop rsi",
    "pop rdx",
    "pop rcx",
    "pop rax",
    "cmp byte ptr [rip + FERRUM_PF_RESULT], 0",
    "je 2f",
    "add rsp, 8",
    "iretq",
    "2: cli",
    "3: hlt",
    "jmp 3b",
);

extern "C" {
    fn ferrum_pf_stub();
}

#[no_mangle]
pub static FERRUM_PF_RESULT: u8 = 0;

/// Rust side of the #PF trap: decode CR2 + error code, demand-page
/// if the VMA allows it, else report and refuse (stub halts).
#[no_mangle]
pub extern "C" fn ferrum_mm_fault(error_code: u64) -> bool {
    let cr2: u64;
    // SAFETY: CR2 holds the faulting address for this trap.
    unsafe { core::arch::asm!("mov {v}, cr2", v = out(reg) cr2) };
    let present = error_code & 1 != 0;
    if present {
        FAULTS_REJECTED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    handle_fault(cr2, error_code & 2 != 0, error_code & 16 != 0)
}

/// Install our page-fault gate into IDT vector 14 in place.
pub fn install_fault_gate() {
    let mut idtr = [0u8; 10];
    // SAFETY: sidt writes the 10-byte IDTR image; the IDT it
    // points at is our own table from arch/x86/kernel/, writable
    // under the identity map, and interrupts are off here.
    unsafe {
        core::arch::asm!("sidt [{v}]", v = in(reg) idtr.as_mut_ptr());
        let base = u64::from_le_bytes([
            idtr[2], idtr[3], idtr[4], idtr[5], idtr[6], idtr[7], idtr[8], idtr[9],
        ]);
        let gate = (base + 14 * 16) as *mut u8;
        let handler = ferrum_pf_stub as *const () as usize as u64;
        core::ptr::write_unaligned(gate as *mut u16, handler as u16);
        core::ptr::write_unaligned(gate.add(2) as *mut u16, 0x08);
        *gate.add(4) = 0;
        *gate.add(5) = 0x8E;
        core::ptr::write_unaligned(gate.add(6) as *mut u16, (handler >> 16) as u16);
        core::ptr::write_unaligned(gate.add(8) as *mut u32, (handler >> 32) as u32);
        core::ptr::write_unaligned(gate.add(12) as *mut u32, 0);
    }
}

// --- usercopy ------------------------------------------------------------

fn user_range_ok(va: u64, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = va.checked_add(len as u64 - 1) else {
        return false;
    };
    // Hardened boundary: only the user window, every page inside
    // a VMA with the needed protection. Kernel addresses are
    // refused even though ring 0 could reach them.
    let mut page = va & !(PAGE_SIZE - 1);
    while page <= end {
        let Some(index) = find_vma(page) else {
            return false;
        };
        // SAFETY: VMA read under the same contract.
        let prot = unsafe { (*core::ptr::addr_of!(VMAS))[index].prot };
        if write && prot & PROT_WRITE == 0 {
            return false;
        }
        if !write && prot & PROT_READ == 0 {
            return false;
        }
        page += PAGE_SIZE;
    }
    true
}

/// copy_to_user: validate the whole range first, fault pages in,
/// then copy. Returns bytes copied (0 on a bad range).
pub fn copy_to_user(dst_va: u64, src: &[u8]) -> usize {
    if !user_range_ok(dst_va, src.len(), true) {
        return 0;
    }
    for (i, byte) in src.iter().enumerate() {
        let va = dst_va + i as u64;
        if translate_user(va).is_none() && !handle_fault(va, true, false) {
            return 0;
        }
        // SAFETY: range validated and page faulted in above.
        unsafe { *(va as *mut u8) = *byte };
    }
    src.len()
}

/// copy_from_user: same validation in the other direction.
pub fn copy_from_user(dst: &mut [u8], src_va: u64) -> usize {
    if !user_range_ok(src_va, dst.len(), false) {
        return 0;
    }
    for (i, slot) in dst.iter_mut().enumerate() {
        let va = src_va + i as u64;
        if translate_user(va).is_none() && !handle_fault(va, false, false) {
            return 0;
        }
        // SAFETY: range validated and page faulted in above.
        *slot = unsafe { *(va as *const u8) };
    }
    dst.len()
}

// --- migration -----------------------------------------------------------

/// migrate one mapped user page to a fresh frame (the core of
/// mm/migrate.c): copy contents, swing the PTE, free the old
/// frame. The virtual address and its data do not change.
pub fn migrate_user_page(va: u64) -> bool {
    let page_va = va & !(PAGE_SIZE - 1);
    let Some((old_frame, writable, executable)) = translate_user(page_va) else {
        return false;
    };
    let Some(new_frame) = alloc_zeroed_page() else {
        return false;
    };
    // SAFETY: both frames are ours; old is mapped at page_va.
    unsafe {
        core::ptr::copy_nonoverlapping(
            old_frame as *const u8,
            new_frame as *mut u8,
            PAGE_SIZE as usize,
        );
    }
    let mut prot = PROT_READ;
    if writable {
        prot |= PROT_WRITE;
    }
    if executable {
        prot |= PROT_EXEC;
    }
    if map_user_page(page_va, new_frame, prot) {
        free_pages(old_frame, 0);
        true
    } else {
        free_pages(new_frame, 0);
        false
    }
}

/// Walk the identity map: physical address for a kernel VA below
/// 4 GiB (2 MiB huge pages), None outside coverage.
pub fn translate_kernel(va: u64) -> Option<u64> {
    if va >= 0x1_0000_0000 {
        return None;
    }
    // SAFETY: PD tables are ours and live after init_page_tables.
    unsafe {
        let pd = &*core::ptr::addr_of!(PD);
        let entry = pd[(va >> 30) as usize].0[((va >> 21) & 0x1FF) as usize];
        if entry & PTE_PRESENT == 0 || entry & PTE_HUGE == 0 {
            return None;
        }
        Some((entry & 0x000F_FFFF_FFE0_0000) + (va & 0x1F_FFFF))
    }
}

/// Count identity huge blocks marked NX (the arena heap blocks).
pub fn nx_huge_blocks() -> u64 {
    let mut count = 0u64;
    // SAFETY: PD tables are ours and live after init_page_tables.
    unsafe {
        let pd = &*core::ptr::addr_of!(PD);
        for table in pd.iter() {
            for entry in table.0.iter() {
                if entry & PTE_PRESENT != 0 && entry & PTE_HUGE != 0 && entry & PTE_NX != 0 {
                    count += 1;
                }
            }
        }
    }
    count
}
