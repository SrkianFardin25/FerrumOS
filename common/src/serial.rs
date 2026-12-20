//! The first serial port (COM1) as the machine's console.
//!
//! The kernel's console is a real 16550 UART driver: no firmware, no BIOS calls, nothing
//! that stops working once the machine is ours. The loader uses the same code, so the
//! output of a boot is one continuous stream from firmware entry to user program.

use crate::io::{inb, outb};
use core::fmt;

const COM1: u16 = 0x3f8;

/// Program COM1: 115200 baud, 8 data bits, no parity, one stop bit, FIFO on.
pub fn init() {
    unsafe {
        outb(COM1 + 1, 0x00); // no UART interrupts
        outb(COM1 + 3, 0x80); // DLAB on, so the next two writes set the divisor
        outb(COM1 + 0, 0x01); // divisor low byte: 1 -> 115200 baud
        outb(COM1 + 1, 0x00); // divisor high byte
        outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit; DLAB off
        outb(COM1 + 2, 0xc7); // FIFO enabled and cleared, 14-byte threshold
        outb(COM1 + 4, 0x0b); // DTR, RTS and OUT2 asserted
    }
}

/// Write one byte, waiting for the transmitter to be ready. The spin limit keeps a missing
/// or broken UART from hanging the machine forever.
pub fn write_byte(byte: u8) {
    unsafe {
        let mut spins = 0u32;
        while inb(COM1 + 5) & 0x20 == 0 {
            spins += 1;
            if spins > 20_000_000 {
                return;
            }
        }
        outb(COM1, byte);
    }
}

pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

pub fn write_fmt(args: fmt::Arguments) {
    fmt::write(&mut Writer, args).ok();
}

struct Writer;

impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_str(s);
        Ok(())
    }
}

/// Print to the serial console.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::serial::write_fmt(format_args!($($arg)*)) };
}

/// Print to the serial console, ending the line.
#[macro_export]
macro_rules! println {
    () => { $crate::serial::write_str("\n") };
    ($($arg:tt)*) => {{
        $crate::serial::write_fmt(format_args!($($arg)*));
        $crate::serial::write_str("\n");
    }};
}
