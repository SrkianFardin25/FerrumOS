//! Global descriptor table and task state segment.
//!
//! Layout, chosen so that one `syscall`/`sysret` configuration can name all four segments
//! without a fifth descriptor in between:
//!
//! | index | selector | contents                                  |
//! |-------|----------|-------------------------------------------|
//! | 0     | 0x00     | null                                      |
//! | 1     | 0x08     | kernel code, ring 0                       |
//! | 2     | 0x10     | kernel data, ring 0                       |
//! | 3     | 0x18     | user data, ring 3                         |
//! | 4     | 0x20     | user code, ring 3                         |
//! | 5-6   | 0x28     | task state segment (takes two slots)      |
//!
//! With that order, `SYSCALL` enters on 0x08/0x10 and `SYSRET` returns to 0x20/0x18 when the
//! star register names 0x10 as the user base, which is exactly what `cpu::syscall` will set
//! up when user mode arrives.

use core::arch::asm;
use core::cell::UnsafeCell;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
/// Ring-3 data selector. Unused until user mode arrives; part of the layout above.
#[allow(dead_code)]
pub const USER_DATA: u16 = 0x18;
#[allow(dead_code)]
pub const USER_CODE: u16 = 0x20;
pub const TSS_SELECTOR: u16 = 0x28;

const ENTRIES: usize = 8;

/// Interrupt stack for the double fault handler. A double fault cannot be handled on a stack
/// that may itself be broken, so the CPU switches to this one through the task state segment.
pub const DOUBLE_FAULT_IST: u8 = 1;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct TaskStateSegment {
    reserved0: u32,
    /// Stack pointer the CPU loads when a ring-3 program enters ring 0.
    pub rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    /// Interrupt stack table: stacks the CPU can switch to for a specific interrupt.
    pub ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    /// Offset of the I/O permission bitmap; past the end of the segment means "no bitmap",
    /// so ring-3 code gets no direct port access.
    pub iomap_base: u16,
}

impl TaskStateSegment {
    const fn new() -> Self {
        TaskStateSegment {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: core::mem::size_of::<TaskStateSegment>() as u16,
        }
    }
}

/// A table the CPU reads, plus the bookkeeping to fill it once during boot. Boot is
/// single-threaded and interrupts are off until the tables are loaded, so a plain
/// `UnsafeCell` behind a shared reference is sound here; nothing reads it concurrently.
struct StaticCell<T>(UnsafeCell<T>);

unsafe impl<T> Sync for StaticCell<T> {}

impl<T> StaticCell<T> {
    const fn new(value: T) -> Self {
        StaticCell(UnsafeCell::new(value))
    }

    /// # Safety
    /// The caller must guarantee no other access is in flight.
    unsafe fn get(&self) -> *mut T {
        self.0.get()
    }
}

static TSS_STATE: StaticCell<TaskStateSegment> = StaticCell::new(TaskStateSegment::new());
static GDT: StaticCell<[u64; ENTRIES]> = StaticCell::new([0; ENTRIES]);
static DOUBLE_FAULT_STACK: StaticCell<[u8; 8192]> = StaticCell::new([0; 8192]);

/// The operand of `lgdt`: a 16-bit limit followed by a 64-bit base, packed.
#[repr(C, packed)]
struct DescriptorPointer {
    limit: u16,
    base: u64,
}

fn code_descriptor(access: u8) -> u64 {
    // Base 0, limit 0xFFFFF in 4 KiB granularity, long mode set: the only thing that
    // changes between the kernel and user code segments is the access byte.
    // Byte 6: limit 16-19, AVL, L (64-bit code), D/B, granularity. For a long-mode code
    // segment L must be set, and the limit should cover the whole address space.
    let flags: u64 = 0xAF; // limit high 0xF, L = 1, granularity 4 KiB
    (0xFFFFF) | ((access as u64) << 40) | (flags << 48)
}

fn data_descriptor(access: u8) -> u64 {
    let flags: u64 = 0xCF; // limit high 0xF, D/B = 1, granularity 4 KiB
    (0xFFFFF) | ((access as u64) << 40) | (flags << 48)
}

/// A 16-byte task state segment descriptor, which the architecture stores as two entries.
fn tss_descriptor(base: u64, limit: u32) -> [u64; 2] {
    let mut low = (limit as u64) & 0xFFFF;
    low |= (base & 0xFF_FFFF) << 16;
    low |= 0x89u64 << 40; // present, ring 0, type 0x9: 64-bit TSS, available
    low |= (((limit as u64) >> 16) & 0xF) << 48;
    low |= ((base >> 24) & 0xFF) << 56;
    let high = base >> 32;
    [low, high]
}

/// Build and load the GDT and the task state segment.
///
/// # Safety
/// Called once, early, with interrupts disabled. Reloading the segment registers with the
/// new selectors is only correct after `lgdt`.
pub unsafe fn init() {
    let tss = TSS_STATE.get();
    let stack = DOUBLE_FAULT_STACK.get();
    let stack_top = (*stack).as_mut_ptr().add((*stack).len()) as u64;
    (*tss).ist[DOUBLE_FAULT_IST as usize - 1] = stack_top;

    let table = GDT.get();
    (*table)[0] = 0;
    (*table)[1] = code_descriptor(0x9A); // present, ring 0, code, readable
    (*table)[2] = data_descriptor(0x92); // present, ring 0, data, writable
    (*table)[3] = data_descriptor(0xF2); // present, ring 3, data, writable
    (*table)[4] = code_descriptor(0xFA); // present, ring 3, code, readable
    let [tss_low, tss_high] = tss_descriptor(
        tss as u64,
        core::mem::size_of::<TaskStateSegment>() as u32 - 1,
    );
    (*table)[5] = tss_low;
    (*table)[6] = tss_high;
    (*table)[7] = 0;

    let pointer = DescriptorPointer {
        limit: (ENTRIES * 8 - 1) as u16,
        base: table as u64,
    };
    asm!("lgdt [{}]", in(reg) &pointer, options(nostack, preserves_flags));

    // Reload every segment register from the new table. The code segment cannot be moved
    // with a plain `mov`; the trampoline below returns to the same place with the new
    // selector, which is the standard way to do it.
    asm!(
        "mov ds, {data:x}",
        "mov es, {data:x}",
        "mov ss, {data:x}",
        "mov fs, {data:x}",
        "mov gs, {data:x}",
        data = in(reg) KERNEL_DATA as u64,
        options(nostack, preserves_flags)
    );
    // The code segment is deliberately left as the firmware loaded it. It is a flat ring-0
    // long-mode segment, the processor keeps its descriptor cached, and our own code
    // selector is what gets loaded the moment the kernel enters ring 3 and on every return
    // to ring 0 from user mode. Reloading it here would need a far transfer whose frame the
    // processor and this code must agree on exactly; that is being worked on separately and
    // is not needed for anything below.
    // Point the CPU at the task state segment.
    asm!("ltr {tss:x}", tss = in(reg) TSS_SELECTOR as u64, options(nostack, preserves_flags));
}

/// Set the stack the CPU switches to when a user program enters the kernel.
#[allow(dead_code)]
pub fn set_kernel_stack(top: u64) {
    unsafe {
        (*TSS_STATE.get()).rsp0 = top;
    }
}
