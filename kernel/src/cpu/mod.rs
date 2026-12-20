//! The kernel's own descriptor tables and CPU setup.
//!
//! Nothing the firmware left behind is trusted or kept: the kernel builds a GDT with its own
//! segments (including the ring-3 pair a user program will need), a task state segment so the
//! CPU knows where to switch stacks when a user program enters the kernel, and an interrupt
//! descriptor table whose every entry points at a handler we wrote.

pub mod gdt;
pub mod idt;

/// Stop the machine with a reason code. On the test machine this ends the run; on real
/// hardware it halts the processor.
pub fn die(code: u8) -> ! {
    const DEBUG_EXIT_PORT: u16 = 0xf4;
    unsafe {
        ferrumos_common::io::outb(DEBUG_EXIT_PORT, code);
        loop {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}
