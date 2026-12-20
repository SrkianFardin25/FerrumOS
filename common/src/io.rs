//! x86 port I/O.
//!
//! Every access to a device register outside memory-mapped space goes through here, so
//! there is exactly one place that says "this is an unsafe hardware access and here is
//! why it is allowed".

use core::arch::asm;

/// Write a byte to an I/O port.
///
/// # Safety
/// The caller must know that `port` belongs to a device it owns and that writing `value`
/// is a defined operation for that device.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
}

/// Read a byte from an I/O port.
///
/// # Safety
/// The caller must know that `port` belongs to a device it owns and that reading it has no
/// side effect it is not prepared for.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    value
}

/// Wait for an I/O device to catch up: writing to an unused port costs about a microsecond
/// on real hardware and is the traditional way to insert that delay.
///
/// # Safety
/// Only safe to use while a device is known to exist on the bus; the port itself is unused.
#[inline]
pub unsafe fn io_wait() {
    outb(0x80, 0);
}
