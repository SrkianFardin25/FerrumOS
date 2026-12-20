//! FerrumOS boot folder (arch/x86/boot/).
//! Linux boot/ wakes the machine, reads boot parameters, sets up the
//! console and hands over to the kernel. Our own Rust version: UEFI
//! entry, serial + screen banner, boot stages reported, clean exit
//! code for the QEMU harness.
#![no_std]
#![no_main]

extern crate alloc;

mod compressed;
#[path = "../../../init/mod.rs"]
mod init;
#[path = "../kernel/mod.rs"]
mod arch_kernel;
#[path = "../../../kernel/mod.rs"]
mod kernel;
#[path = "../../../mm/mod.rs"]
mod mm;
mod startup;

use core::panic::PanicInfo;

fn serial_write(s: &str) {
    for b in s.bytes() {
        // SAFETY: 0x3F8 is the COM1 data port; writing a byte to it is
        // the standard serial output path and touches no memory.
        unsafe { core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b) }
    }
}

fn debug_exit(success: bool) {
    let code: u32 = if success { 0x10 } else { 0x11 };
    // SAFETY: 0xF4 is the QEMU isa-debug-exit port used by the harness.
    unsafe { core::arch::asm!("out dx, eax", in("dx") 0xF4u16, in("eax") code) }
}

#[no_mangle]
pub extern "efiapi" fn efi_main(_image: usize, system_table: usize) -> usize {
    serial_write("FerrumOS boot: arch/x86/boot/\r\n");
    serial_write(compressed::stage());
    serial_write("\r\n");
    serial_write(startup::stage());
    serial_write("\r\n");
    if init::start_kernel(serial_write, system_table) {
        serial_write("FerrumOS boot OK\r\n");
        debug_exit(true);
    } else {
        serial_write("FerrumOS boot FAIL\r\n");
        debug_exit(false);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial_write("FerrumOS boot PANIC\r\n");
    debug_exit(false);
    loop {
        core::hint::spin_loop();
    }
}
