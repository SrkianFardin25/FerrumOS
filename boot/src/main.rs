//! FerrumOS UEFI loader.
//!
//! This program is what the firmware runs: it is started as `\EFI\BOOT\BOOTX64.EFI` on the
//! boot disk, and its job is to prepare a machine the kernel can own outright. In this
//! first step it proves the whole chain works: firmware entry, our own output, and a build
//! that comes out of a fresh clone. Loading the kernel off the disk, building the handoff
//! information and leaving boot services come next.

#![no_std]
#![no_main]

mod efi;
mod serial;

use core::panic::PanicInfo;
use efi::{EfiHandle, EfiStatus, SystemTable};

const MARKER_ENTRY: &str = "FerrumOS loader: UEFI entry reached";
const MARKER_DONE: &str = "FerrumOS loader: stage 1 ok";

/// Port of QEMU's `isa-debug-exit` device. Writing here ends the emulator with a status the
/// harness can read; it is how a finished run stops promptly instead of waiting to be
/// killed by a timeout. Nothing in the OS depends on it outside the test machine.
const DEBUG_EXIT_PORT: u16 = 0xf4;

#[no_mangle]
pub extern "efiapi" fn efi_main(_image: EfiHandle, _system_table: *mut SystemTable) -> EfiStatus {
    serial::init();
    say(MARKER_ENTRY);
    say("FerrumOS loader: COM1 is live and this is our own output, not the firmware's");

    say(MARKER_DONE);
    halt()
}

fn say(text: &str) {
    serial::write_str(text);
    serial::write_str("\n");
}

/// Stop the machine. On the test machine that means asking the emulator to exit; on real
/// hardware it means halting the processor with interrupts off.
fn halt() -> ! {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") DEBUG_EXIT_PORT, in("al") 0x10u8, options(nomem, nostack, preserves_flags));
        loop {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial::write_str("FerrumOS loader: panic: ");
    if let Some(message) = info.message().as_str() {
        serial::write_str(message);
    }
    serial::write_str("\n");
    unsafe {
        core::arch::asm!("out dx, al", in("dx") DEBUG_EXIT_PORT, in("al") 0x11u8, options(nomem, nostack, preserves_flags));
    }
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags)) };
    }
}
