//! Base port operations for 8250/16550-type serial ports.
//!
//! FerrumOS COM1 (8250-compatible UART) port operations, shifted from
//! `src/main.rs` to the exact Linux tree path for this driver
//! (`drivers/tty/serial/8250/8250_port.c` in the Linux source tree).

use crate::{inb, outb};

/// COM1 serial port base address.
const COM1: u16 = 0x3F8;

/// Initialise the COM1 serial port for 38400 baud, 8 data bits, no parity.
pub(crate) fn serial_init() {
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
pub(crate) fn serial_write_byte(byte: u8) {
    unsafe {
        while inb(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, byte);
    }
}

/// Write a string to the serial port.
pub(crate) fn serial_write(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            serial_write_byte(b'\r');
        }
        serial_write_byte(byte);
    }
}

/// Write an unsigned number to the serial port.
pub(crate) fn serial_write_u64(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut count = 0;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while count > 0 {
        count -= 1;
        serial_write_byte(digits[count]);
    }
}
