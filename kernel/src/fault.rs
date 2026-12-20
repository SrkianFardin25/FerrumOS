//! Reporting a fault without depending on anything that could itself fail.
//!
//! When the kernel faults, the machinery that normally prints is the last thing to trust:
//! formatting pulls in code that can allocate, and an allocation during a fault is how a
//! small bug becomes an unexplained triple fault. So a fault is reported here, with nothing
//! but direct writes to the serial port: no formatting, no allocation, no locks.

use ferrumos_common::serial;

pub fn write_str(text: &str) {
    serial::write_str(text);
}

pub fn write_hex(value: u64) {
    serial::write_str("0x");
    let mut started = false;
    for index in (0..16).rev() {
        let digit = ((value >> (index * 4)) & 0xf) as u8;
        if digit != 0 || started || index == 0 {
            started = true;
            serial::write_byte(if digit < 10 {
                b'0' + digit
            } else {
                b'a' + digit - 10
            });
        }
    }
}

pub fn write_dec(mut value: u64) {
    if value == 0 {
        serial::write_byte(b'0');
        return;
    }
    let mut digits = [0u8; 20];
    let mut count = 0;
    while value > 0 {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
    }
    while count > 0 {
        count -= 1;
        serial::write_byte(digits[count]);
    }
}
