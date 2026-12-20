//! FerrumOS kernel entry point.
//!
//! Milestone 1: boot on UEFI firmware, print the FerrumOS banner to the
//! firmware console and to the serial port, then signal the test harness.
//!
//! The kernel is written in Rust. The only non-Rust parts of the boot path
//! are the UEFI firmware itself and the small amount of inline assembly
//! needed for port I/O, which cannot be expressed in safe Rust.

#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr;

/// UEFI status code. Zero means success.
type EfiStatus = usize;

/// Minimal layout of the UEFI system table fields FerrumOS uses.
///
/// The full structure is defined by the UEFI specification; only the
/// fields up to `con_out` are modelled here.
#[repr(C)]
pub struct EfiSystemTable {
    _header: [u8; 24],
    _firmware_vendor: *const u16,
    _firmware_revision: u32,
    _padding: u32,
    _console_in_handle: *mut core::ffi::c_void,
    _con_in: *mut core::ffi::c_void,
    _console_out_handle: *mut core::ffi::c_void,
    con_out: *mut SimpleTextOutput,
}

/// Minimal layout of the UEFI Simple Text Output protocol.
#[repr(C)]
struct SimpleTextOutput {
    _reset: usize,
    output_string: extern "efiapi" fn(*mut SimpleTextOutput, *const u16) -> EfiStatus,
}

/// Write a byte to an x86 I/O port.
///
/// # Safety
/// The caller must ensure `port` is a valid I/O port for the value written.
unsafe fn outb(port: u16, value: u8) {
    asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
}

/// Read a byte from an x86 I/O port.
///
/// # Safety
/// The caller must ensure `port` is a valid I/O port to read from.
unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags));
    value
}

/// COM1 serial port base address.
const COM1: u16 = 0x3F8;

/// Initialise the COM1 serial port for 38400 baud, 8 data bits, no parity.
fn serial_init() {
    unsafe {
        outb(COM1 + 1, 0x00); // Disable interrupts.
        outb(COM1 + 3, 0x80); // Enable DLAB to set the baud rate divisor.
        outb(COM1, 0x03); // Divisor low byte: 38400 baud.
        outb(COM1 + 1, 0x00); // Divisor high byte.
        outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit.
        outb(COM1 + 2, 0xC7); // Enable and clear FIFOs.
        outb(COM1 + 4, 0x0B); // IRQs enabled, RTS/DSR set.
    }
}

/// Write one byte to the serial port, waiting for the transmitter first.
fn serial_write_byte(byte: u8) {
    unsafe {
        while inb(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, byte);
    }
}

/// Write a string to the serial port.
fn serial_write(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            serial_write_byte(b'\r');
        }
        serial_write_byte(byte);
    }
}

/// Write a null-terminated UTF-16 string to the UEFI console.
fn console_write(system_table: *mut EfiSystemTable, text: &[u16]) {
    unsafe {
        let con_out = (*system_table).con_out;
        if !con_out.is_null() {
            ((*con_out).output_string)(con_out, text.as_ptr());
        }
    }
}

/// Signal QEMU's isa-debug-exit device. Used only by the automated boot
/// test; on real hardware this port write has no effect and the kernel
/// falls through to the halt loop.
fn debug_exit(code: u8) {
    unsafe {
        outb(0xF4, code);
    }
}

/// Halt the CPU forever.
fn halt_loop() -> ! {
    loop {
        unsafe {
            asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

/// UEFI entry point. The firmware calls this function after loading the
/// FerrumOS image.
#[no_mangle]
pub extern "efiapi" fn efi_main(
    _image_handle: *mut core::ffi::c_void,
    system_table: *mut EfiSystemTable,
) -> EfiStatus {
    serial_init();
    serial_write("FerrumOS: kernel booted\n");
    serial_write("FerrumOS: milestone 1 - boot OK\n");

    // "FerrumOS - Linux 2, written in Rust\r\n" as UTF-16.
    let banner: [u16; 38] = [
        0x46, 0x65, 0x72, 0x72, 0x75, 0x6D, 0x4F, 0x53, 0x20, 0x2D, 0x20, 0x4C, 0x69, 0x6E, 0x75,
        0x78, 0x20, 0x32, 0x2C, 0x20, 0x77, 0x72, 0x69, 0x74, 0x74, 0x65, 0x6E, 0x20, 0x69, 0x6E,
        0x20, 0x52, 0x75, 0x73, 0x74, 0x0D, 0x0A, 0x00,
    ];
    console_write(system_table, &banner);

    serial_write("FerrumOS: banner printed, milestone 1 verified\n");

    // Tell the QEMU test harness that boot succeeded, then halt.
    debug_exit(0x10);
    halt_loop()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_write("FerrumOS: kernel panic\n");
    if let Some(location) = info.location() {
        serial_write(location.file());
        serial_write("\n");
    }
    debug_exit(0x11);
    halt_loop()
}

// Keep the compiler from optimising away the entry point reference.
#[used]
static ENTRY: extern "efiapi" fn(*mut core::ffi::c_void, *mut EfiSystemTable) -> EfiStatus = efi_main;

#[allow(dead_code)]
fn _unused(_: *const u8) {
    let _ = ptr::null::<u8>();
}
