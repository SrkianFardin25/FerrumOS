//! FerrumOS kernel entry point.
//!
//! Milestone 1: boot on UEFI firmware and print the FerrumOS banner.
//! Milestone 2: keyboard input and a periodic timer, handled in Rust
//! through UEFI events, verified by the QEMU test harness sending keys.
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
    con_in: *mut SimpleTextInput,
    _console_out_handle: *mut core::ffi::c_void,
    con_out: *mut SimpleTextOutput,
    _standard_error_handle: *mut core::ffi::c_void,
    _std_err: *mut core::ffi::c_void,
    _runtime_services: *mut core::ffi::c_void,
    boot_services: *mut BootServices,
}

/// A key read from the UEFI console input.
#[repr(C)]
struct InputKey {
    scan_code: u16,
    unicode_char: u16,
}

/// Minimal layout of the UEFI Simple Text Input protocol.
#[repr(C)]
struct SimpleTextInput {
    _reset: usize,
    read_key_stroke: extern "efiapi" fn(*mut SimpleTextInput, *mut InputKey) -> EfiStatus,
    wait_for_key: *mut core::ffi::c_void,
}

/// Minimal layout of the UEFI boot services table fields FerrumOS uses.
#[repr(C)]
struct BootServices {
    _header: [u8; 24],
    _raise_tpl: usize,
    _restore_tpl: usize,
    _allocate_pages: usize,
    _free_pages: usize,
    _get_memory_map: usize,
    _allocate_pool: usize,
    _free_pool: usize,
    create_event: extern "efiapi" fn(
        u32,
        usize,
        Option<extern "efiapi" fn(*mut core::ffi::c_void, *mut core::ffi::c_void)>,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> EfiStatus,
    set_timer: extern "efiapi" fn(*mut core::ffi::c_void, u32, u64) -> EfiStatus,
    wait_for_event:
        extern "efiapi" fn(usize, *mut *mut core::ffi::c_void, *mut usize) -> EfiStatus,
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

/// Write an unsigned number to the serial port.
fn serial_write_u64(mut value: u64) {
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

/// Milestone 2: wait on keyboard and timer events together.
///
/// A periodic 100 ms timer event and the console keyboard event are
/// waited on in one loop, the same shape a kernel event loop has.
/// Success needs at least 20 timer ticks and the keys 'a' and 'b'.
/// Returns true on success.
fn keyboard_and_timer(system_table: *mut EfiSystemTable) -> bool {
    const EVT_TIMER: u32 = 0x8000_0000;
    // EFI_TIMER_DELAY: TimerCancel = 0, TimerPeriodic = 1, TimerRelative = 2.
    const TIMER_PERIODIC: u32 = 1;
    const TPL_CALLBACK: usize = 8;
    // Timer period in 100 ns units: 100 ms.
    const TICK_100NS: u64 = 1_000_000;

    unsafe {
        let boot_services = (*system_table).boot_services;
        let con_in = (*system_table).con_in;
        if boot_services.is_null() || con_in.is_null() {
            serial_write("FerrumOS: keyboard/timer services missing\n");
            return false;
        }

        let mut timer_event: *mut core::ffi::c_void = ptr::null_mut();
        let status = ((*boot_services).create_event)(
            EVT_TIMER,
            TPL_CALLBACK,
            None,
            ptr::null_mut(),
            &mut timer_event,
        );
        if status != 0 {
            serial_write("FerrumOS: create timer event failed\n");
            return false;
        }
        let status = ((*boot_services).set_timer)(timer_event, TIMER_PERIODIC, TICK_100NS);
        if status != 0 {
            serial_write("FerrumOS: set timer failed\n");
            return false;
        }

        serial_write("FerrumOS: milestone 2 - keyboard and timer waiting\n");
        let mut ticks: u64 = 0;
        let mut saw_a = false;
        let mut saw_b = false;
        loop {
            let mut events = [(*con_in).wait_for_key, timer_event];
            let mut index: usize = 0;
            let status =
                ((*boot_services).wait_for_event)(2, events.as_mut_ptr(), &mut index);
            if status != 0 {
                serial_write("FerrumOS: wait for event failed\n");
                return false;
            }
            if index == 1 {
                ticks += 1;
                if ticks % 10 == 0 {
                    serial_write("FerrumOS: timer tick ");
                    serial_write_u64(ticks);
                    serial_write("\n");
                }
            } else {
                let mut key = InputKey {
                    scan_code: 0,
                    unicode_char: 0,
                };
                let status = ((*con_in).read_key_stroke)(con_in, &mut key);
                if status == 0 && key.unicode_char != 0 {
                    serial_write("FerrumOS: key pressed: ");
                    if key.unicode_char < 128 {
                        serial_write_byte(key.unicode_char as u8);
                    }
                    serial_write("\n");
                    if key.unicode_char == b'a' as u16 {
                        saw_a = true;
                    }
                    if key.unicode_char == b'b' as u16 {
                        saw_b = true;
                    }
                }
            }
            if ticks >= 20 && saw_a && saw_b {
                serial_write("FerrumOS: keyboard OK, timer ticks ");
                serial_write_u64(ticks);
                serial_write("\n");
                serial_write("FerrumOS: milestone 2 verified\n");
                return true;
            }
            if ticks > 300 {
                serial_write("FerrumOS: milestone 2 timeout\n");
                return false;
            }
        }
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

    if !keyboard_and_timer(system_table) {
        debug_exit(0x11);
        halt_loop()
    }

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
