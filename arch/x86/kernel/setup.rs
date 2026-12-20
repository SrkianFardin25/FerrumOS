//! CPU setup, the job of Linux arch/x86/kernel/setup.c and head64.c:
//! take ownership of the descriptor tables. This file loads our own
//! GDT; idt.rs loads the IDT right after, with interrupts off.

use super::Writer;

pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
const KERNEL_DATA_SELECTOR: u16 = 0x10;

// Flat 64-bit descriptors: null, kernel code, kernel data, user code,
// user data. Long mode ignores base/limit; access + flags decide.
static GDT: [u64; 5] = [
    0x0000_0000_0000_0000,
    0x00AF_9A00_0000_FFFF, // kernel code, ring 0, long mode
    0x00CF_9200_0000_FFFF, // kernel data, ring 0
    0x00AF_FA00_0000_FFFF, // user code, ring 3, long mode
    0x00CF_F200_0000_FFFF, // user data, ring 3
];

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

pub fn disable_interrupts() {
    // SAFETY: cli in ring 0; we re-enable only through irq.rs.
    unsafe { core::arch::asm!("cli") };
}

pub fn enable_interrupts() {
    // SAFETY: sti in ring 0, after our IDT and PIC are in place.
    unsafe { core::arch::asm!("sti") };
}

pub fn load_gdt(write: Writer) {
    let pointer = DescriptorTablePointer {
        limit: (core::mem::size_of_val(&GDT) - 1) as u16,
        base: GDT.as_ptr() as u64,
    };
    // SAFETY: pointer describes the static GDT above, which lives for
    // the whole boot. The far return reloads CS with our kernel code
    // selector; DS/ES/SS take the kernel data selector. Interrupts are
    // off, so no firmware handler can run on the new table.
    unsafe {
        core::arch::asm!(
            "lgdt [{ptr}]",
            "push {code}",
            "lea rax, [rip + 2f]",
            "push rax",
            "retfq",
            "2:",
            "mov ax, {data}",
            "mov ds, ax",
            "mov es, ax",
            "mov ss, ax",
            ptr = in(reg) &pointer,
            code = const KERNEL_CODE_SELECTOR,
            data = const KERNEL_DATA_SELECTOR,
            out("rax") _,
        )
    };
    write("setup: own GDT loaded (kernel code 0x08, data 0x10)\r\n");
}
