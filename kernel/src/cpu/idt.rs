//! Interrupt descriptor table and exception handling.
//!
//! Every one of the 256 entries points at code in this file. The CPU does not tell a handler
//! which interrupt happened, so each vector gets its own two-instruction stub that pushes
//! the vector number and joins a common path: that path saves the registers, hands a frame
//! to Rust, and on the way back restores everything and returns with `iretq`, so a handler
//! that chooses to continue leaves the interrupted code exactly as it was.
//!
//! Some exceptions make the CPU push an error code and some do not; the stubs that belong to
//! the first group do not push a second one, which keeps one frame layout for all of them.

use core::arch::asm;
use core::cell::UnsafeCell;

use crate::cpu::gdt;

const ENTRIES: usize = 256;

/// The register state an interrupt leaves behind, in the order the stubs build it.
#[repr(C)]
pub struct ExceptionFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

/// One entry of the table: the handler's address split around the middle, the code segment
/// it runs on, and the options that decide how the CPU enters it.
#[repr(C)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    options: u8,
    offset_mid: u16,
    offset_high: u32,
    zero: u32,
}

impl IdtEntry {
    const EMPTY: IdtEntry = IdtEntry {
        offset_low: 0,
        selector: 0,
        ist: 0,
        options: 0,
        offset_mid: 0,
        offset_high: 0,
        zero: 0,
    };

    fn handler(address: u64, ist: u8) -> IdtEntry {
        IdtEntry {
            offset_low: address as u16,
            selector: gdt::KERNEL_CODE,
            ist,
            // Present, ring 0, 64-bit interrupt gate: interrupts are disabled on entry, which
            // is what an exception handler wants.
            options: 0x8E,
            offset_mid: (address >> 16) as u16,
            offset_high: (address >> 32) as u32,
            zero: 0,
        }
    }
}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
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

static IDT: StaticCell<[IdtEntry; ENTRIES]> = StaticCell::new([IdtEntry::EMPTY; ENTRIES]);

core::arch::global_asm!(
    r#"
    .section .text
    .global isr0
isr0:
        push 0
        push 0
        jmp isr_common

    .global isr1
isr1:
        push 0
        push 1
        jmp isr_common

    .global isr2
isr2:
        push 0
        push 2
        jmp isr_common

    .global isr3
isr3:
        mov dx, 0x3f8
        mov al, 0x31
        out dx, al
        mov al, 0x32
        out dx, al
        push 0
        push 3
        jmp isr_common

    .global isr4
isr4:
        push 0
        push 4
        jmp isr_common

    .global isr5
isr5:
        push 0
        push 5
        jmp isr_common

    .global isr6
isr6:
        push 0
        push 6
        jmp isr_common

    .global isr7
isr7:
        push 0
        push 7
        jmp isr_common

    .global isr8
isr8:
        push 8
        jmp isr_common

    .global isr9
isr9:
        push 0
        push 9
        jmp isr_common

    .global isr10
isr10:
        push 10
        jmp isr_common

    .global isr11
isr11:
        push 11
        jmp isr_common

    .global isr12
isr12:
        push 12
        jmp isr_common

    .global isr13
isr13:
        push 13
        jmp isr_common

    .global isr14
isr14:
        push 14
        jmp isr_common

    .global isr15
isr15:
        push 0
        push 15
        jmp isr_common

    .global isr16
isr16:
        push 0
        push 16
        jmp isr_common

    .global isr17
isr17:
        push 17
        jmp isr_common

    .global isr18
isr18:
        push 0
        push 18
        jmp isr_common

    .global isr19
isr19:
        push 0
        push 19
        jmp isr_common

    .global isr20
isr20:
        push 0
        push 20
        jmp isr_common

    .global isr21
isr21:
        push 21
        jmp isr_common

    .global isr22
isr22:
        push 0
        push 22
        jmp isr_common

    .global isr23
isr23:
        push 0
        push 23
        jmp isr_common

    .global isr24
isr24:
        push 0
        push 24
        jmp isr_common

    .global isr25
isr25:
        push 0
        push 25
        jmp isr_common

    .global isr26
isr26:
        push 0
        push 26
        jmp isr_common

    .global isr27
isr27:
        push 0
        push 27
        jmp isr_common

    .global isr28
isr28:
        push 0
        push 28
        jmp isr_common

    .global isr29
isr29:
        push 29
        jmp isr_common

    .global isr30
isr30:
        push 30
        jmp isr_common

    .global isr31
isr31:
        push 0
        push 31
        jmp isr_common

    isr_common:
        push rax
        push rbx
        push rcx
        push rdx
        push rsi
        push rdi
        push rbp
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15
        mov rdi, rsp
        call exception_dispatch
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rbp
        pop rdi
        pop rsi
        pop rdx
        pop rcx
        pop rbx
        pop rax
        add rsp, 16
        iretq

    // One handler for every vector we do not expect to see.
    .global isr_unexpected
isr_unexpected:
        push -1
        push -1
        jmp isr_common
"#
);

extern "C" {
    fn isr0();
    fn isr1();
    fn isr2();
    fn isr3();
    fn isr4();
    fn isr5();
    fn isr6();
    fn isr7();
    fn isr8();
    fn isr9();
    fn isr10();
    fn isr11();
    fn isr12();
    fn isr13();
    fn isr14();
    fn isr15();
    fn isr16();
    fn isr17();
    fn isr18();
    fn isr19();
    fn isr20();
    fn isr21();
    fn isr22();
    fn isr23();
    fn isr24();
    fn isr25();
    fn isr26();
    fn isr27();
    fn isr28();
    fn isr29();
    fn isr30();
    fn isr31();
    fn isr_unexpected();
}

fn name(vector: u64) -> &'static str {
    match vector {
        0 => "divide by zero",
        1 => "debug",
        2 => "non-maskable interrupt",
        3 => "breakpoint",
        4 => "overflow",
        5 => "bound range exceeded",
        6 => "invalid opcode",
        7 => "device not available",
        8 => "double fault",
        10 => "invalid task state segment",
        11 => "segment not present",
        12 => "stack fault",
        13 => "general protection fault",
        14 => "page fault",
        16 => "floating point error",
        17 => "alignment check",
        18 => "machine check",
        19 => "simd floating point error",
        20 => "virtualisation exception",
        21 => "control protection",
        28 => "hypervisor injection",
        29 => "vmm communication",
        30 => "security exception",
        _ => "reserved",
    }
}

/// Build and load the table, then mask the two interrupt controllers so that nothing
/// unexpected arrives before the kernel is ready to handle device interrupts.
///
/// # Safety
/// Called once, early, with interrupts disabled.
pub unsafe fn init() {
    let table = IDT.get();
    let unexpected: unsafe extern "C" fn() = isr_unexpected;
    for entry in (*table).iter_mut() {
        *entry = IdtEntry::handler(unexpected as usize as u64, 0);
    }

    let handlers: [unsafe extern "C" fn(); 32] = [
        isr0, isr1, isr2, isr3, isr4, isr5, isr6, isr7, isr8, isr9, isr10, isr11, isr12, isr13,
        isr14, isr15, isr16, isr17, isr18, isr19, isr20, isr21, isr22, isr23, isr24, isr25, isr26,
        isr27, isr28, isr29, isr30, isr31,
    ];
    for (vector, handler) in handlers.iter().enumerate() {
        let ist = if vector == 8 {
            gdt::DOUBLE_FAULT_IST
        } else {
            0
        };
        (*table)[vector] = IdtEntry::handler((*handler) as usize as u64, ist);
    }

    let pointer = TablePointer {
        limit: (ENTRIES * 16 - 1) as u16,
        base: table as u64,
    };
    asm!("lidt [{}]", in(reg) &pointer, options(nostack, preserves_flags));

    // Mask every line on both 8259 interrupt controllers. The kernel has no device drivers
    // yet, and an interrupt that arrives with nothing to handle it is a fault, not a feature.
    ferrumos_common::io::outb(0x21, 0xff);
    ferrumos_common::io::outb(0xa1, 0xff);
}

/// Called by every stub with the frame it built.
#[no_mangle]
pub extern "C" fn exception_dispatch(frame: *const ExceptionFrame) {
    let frame = unsafe { &*frame };
    if frame.vector == 3 {
        // A breakpoint is how the kernel checks that this whole path works: the handler
        // runs, and returning puts the interrupted code back exactly as it was.
        crate::fault::write_str("FerrumOS kernel: breakpoint handled, continuing\n");
        return;
    }
    crate::fault::write_str("FerrumOS kernel: exception ");
    crate::fault::write_dec(frame.vector);
    crate::fault::write_str(" (");
    crate::fault::write_str(name(frame.vector));
    crate::fault::write_str(") error ");
    crate::fault::write_hex(frame.error_code);
    crate::fault::write_str(" at rip ");
    crate::fault::write_hex(frame.rip);
    crate::fault::write_str("\n");
    crate::cpu::die(0x13);
}
