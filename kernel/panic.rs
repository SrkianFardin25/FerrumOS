//! Kernel panic, the job of Linux kernel/panic.c: when the kernel
//! knows it cannot continue, it says exactly why, stops the world,
//! and never pretends to recover. The boot panic handler in
//! arch/x86/boot/ routes here once kernel/ is up.

use crate::kernel::printk;

pub fn kernel_panic(msg: &str) -> ! {
    printk::log(printk::LOG_EMERG, "Kernel panic: ");
    printk::log(printk::LOG_EMERG, msg);
    printk::log(printk::LOG_EMERG, "\r\n");
    // SAFETY: cli+hlt in ring 0; a panicked kernel takes no more
    // interrupts and runs no more code.
    unsafe {
        core::arch::asm!("cli");
        loop {
            core::arch::asm!("hlt");
        }
    }
}
