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

extern crate alloc;

use core::alloc::{GlobalAlloc, Layout};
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
    allocate_pages: extern "efiapi" fn(u32, u32, usize, *mut u64) -> EfiStatus,
    free_pages: extern "efiapi" fn(u64, usize) -> EfiStatus,
    get_memory_map: extern "efiapi" fn(
        *mut usize,
        *mut u8,
        *mut usize,
        *mut usize,
        *mut u32,
    ) -> EfiStatus,
    allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut core::ffi::c_void) -> EfiStatus,
    free_pool: extern "efiapi" fn(*mut core::ffi::c_void) -> EfiStatus,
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
    _signal_event: usize,
    _close_event: usize,
    _check_event: usize,
    _install_protocol_interface: usize,
    _reinstall_protocol_interface: usize,
    _uninstall_protocol_interface: usize,
    _handle_protocol: usize,
    _reserved: usize,
    _register_protocol_notify: usize,
    _locate_handle: usize,
    _locate_device_path: usize,
    _install_configuration_table: usize,
    _load_image: usize,
    _start_image: usize,
    _exit: usize,
    _unload_image: usize,
    exit_boot_services:
        extern "efiapi" fn(*mut core::ffi::c_void, usize) -> EfiStatus,
    _get_next_monotonic_count: usize,
    _stall: usize,
    _set_watchdog_timer: usize,
    _connect_controller: usize,
    _disconnect_controller: usize,
    _open_protocol: usize,
    _close_protocol: usize,
    _open_protocol_information: usize,
    _protocols_per_handle: usize,
    _locate_handle_buffer: usize,
    locate_protocol: extern "efiapi" fn(
        *const u8,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> EfiStatus,
}

/// UEFI Graphics Output Protocol mode information.
#[repr(C)]
struct GopModeInfo {
    _version: u32,
    horizontal: u32,
    vertical: u32,
    _pixel_format: u32,
    _pixel_information: [u32; 4],
    pixels_per_scan_line: u32,
}

/// UEFI Graphics Output Protocol mode.
#[repr(C)]
struct GopMode {
    _max_mode: u32,
    _mode: u32,
    info: *mut GopModeInfo,
    _size_of_info: usize,
    frame_buffer_base: u64,
    frame_buffer_size: usize,
}

/// UEFI Graphics Output Protocol.
#[repr(C)]
struct GraphicsOutput {
    _query_mode: usize,
    _set_mode: usize,
    _blt: usize,
    mode: *mut GopMode,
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
                if ticks.is_multiple_of(10) {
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

/// Fill memory with a pattern and read it back byte for byte.
///
/// # Safety
/// `ptr` must be valid for `len` bytes.
unsafe fn pattern_check(ptr: *mut u8, len: usize) -> bool {
    for i in 0..len {
        ptr.add(i).write_volatile(((i * 31 + 7) & 0xFF) as u8);
    }
    for i in 0..len {
        if ptr.add(i).read_volatile() != ((i * 31 + 7) & 0xFF) as u8 {
            return false;
        }
    }
    true
}

/// Milestone 3: allocate memory, verify it, free it.
///
/// A 64 KiB pool allocation and 16 pages (64 KiB) of page allocation
/// are each filled with a pattern and read back. This is the first
/// step of the memory subsystem; paging and a Rust heap come later.
fn memory_check(system_table: *mut EfiSystemTable) -> bool {
    const EFI_LOADER_DATA: u32 = 2;
    const ALLOCATE_ANY_PAGES: u32 = 0;
    unsafe {
        let boot_services = (*system_table).boot_services;
        if boot_services.is_null() {
            serial_write("FerrumOS: boot services missing\n");
            return false;
        }

        let mut pool: *mut core::ffi::c_void = ptr::null_mut();
        let status = ((*boot_services).allocate_pool)(EFI_LOADER_DATA, 65_536, &mut pool);
        if status != 0 || pool.is_null() {
            serial_write("FerrumOS: pool allocation failed\n");
            return false;
        }
        let pool_ok = pattern_check(pool as *mut u8, 65_536);
        let free_status = ((*boot_services).free_pool)(pool);
        serial_write("FerrumOS: pool 65536 bytes pattern ");
        serial_write(if pool_ok { "OK\n" } else { "FAILED\n" });

        let mut pages: u64 = 0;
        let status = ((*boot_services).allocate_pages)(
            ALLOCATE_ANY_PAGES,
            EFI_LOADER_DATA,
            16,
            &mut pages,
        );
        if status != 0 || pages == 0 {
            serial_write("FerrumOS: page allocation failed\n");
            return false;
        }
        let pages_ok = pattern_check(pages as *mut u8, 16 * 4096);
        let free_pages_status = ((*boot_services).free_pages)(pages, 16);
        serial_write("FerrumOS: pages 16 x 4096 pattern ");
        serial_write(if pages_ok { "OK\n" } else { "FAILED\n" });

        if pool_ok && pages_ok && free_status == 0 && free_pages_status == 0 {
            serial_write("FerrumOS: milestone 3 verified\n");
            true
        } else {
            serial_write("FerrumOS: milestone 3 failed\n");
            false
        }
    }
}

/// One cooperative task for the milestone 4 scheduler.
struct Task {
    name: &'static str,
    steps_left: u64,
    steps_done: u64,
}

/// Milestone 4: round-robin scheduler.
///
/// Three tasks take turns, one step each per round, until all finish.
/// The run is verified by exact step counts: alpha 5, beta 3, gamma 4,
/// interleaved in round-robin order. Preemptive scheduling with timer
/// interrupts builds on this later.
fn scheduler_check() -> bool {
    let mut tasks = [
        Task { name: "alpha", steps_left: 5, steps_done: 0 },
        Task { name: "beta", steps_left: 3, steps_done: 0 },
        Task { name: "gamma", steps_left: 4, steps_done: 0 },
    ];
    serial_write("FerrumOS: milestone 4 - scheduler starting\n");
    let mut round: u64 = 0;
    loop {
        let mut any_left = false;
        for task in tasks.iter_mut() {
            if task.steps_left > 0 {
                any_left = true;
                task.steps_left -= 1;
                task.steps_done += 1;
                serial_write("FerrumOS: task ");
                serial_write(task.name);
                serial_write(" step ");
                serial_write_u64(task.steps_done);
                serial_write("\n");
            }
        }
        round += 1;
        if !any_left {
            break;
        }
        if round > 100 {
            serial_write("FerrumOS: scheduler runaway\n");
            return false;
        }
    }
    let ok = tasks[0].steps_done == 5 && tasks[1].steps_done == 3 && tasks[2].steps_done == 4;
    serial_write("FerrumOS: scheduler rounds ");
    serial_write_u64(round - 1);
    serial_write("\n");
    if ok {
        serial_write("FerrumOS: milestone 4 verified\n");
    }
    ok
}

/// System call numbers, Linux-style numbering for the calls FerrumOS has.
const SYS_WRITE: u64 = 1;
const SYS_GETPID: u64 = 39;
const SYS_EXIT: u64 = 60;

/// Kernel side of the system call interface.
///
/// A user program may only reach the kernel through this dispatch.
/// Returns the call result, or -1 for an unknown call.
fn syscall(number: u64, arg1: u64, arg2: u64) -> i64 {
    match number {
        SYS_WRITE => {
            // arg1 = pointer to bytes, arg2 = length.
            let bytes = unsafe { core::slice::from_raw_parts(arg1 as *const u8, arg2 as usize) };
            for &byte in bytes {
                serial_write_byte(byte);
            }
            arg2 as i64
        }
        SYS_GETPID => 1,
        SYS_EXIT => arg1 as i64,
        _ => -1,
    }
}

/// A user program. It knows nothing about the kernel except syscalls.
fn user_program() -> i64 {
    let message = b"Hello from user program via syscall\n";
    let written = syscall(SYS_WRITE, message.as_ptr() as u64, message.len() as u64);
    if written != message.len() as i64 {
        return -1;
    }
    let pid = syscall(SYS_GETPID, 0, 0);
    if pid != 1 {
        return -1;
    }
    let unknown = syscall(9999, 0, 0);
    if unknown != -1 {
        return -1;
    }
    syscall(SYS_EXIT, 0, 0)
}

/// Milestone 5: run a user program on the syscall interface.
fn syscall_check() -> bool {
    serial_write("FerrumOS: milestone 5 - user program starting\n");
    let exit_code = user_program();
    serial_write("FerrumOS: user program exit code ");
    serial_write_u64(exit_code as u64);
    serial_write("\n");
    if exit_code == 0 {
        serial_write("FerrumOS: milestone 5 verified\n");
        true
    } else {
        false
    }
}

/// One file in the FerrumOS ramfs.
struct RamFile {
    name: [u8; 16],
    name_len: usize,
    data: [u8; 256],
    data_len: usize,
    used: bool,
}

impl RamFile {
    const fn empty() -> Self {
        RamFile { name: [0; 16], name_len: 0, data: [0; 256], data_len: 0, used: false }
    }
    fn name_is(&self, name: &str) -> bool {
        self.used && &self.name[..self.name_len] == name.as_bytes()
    }
}

/// Milestone 6: in-memory filesystem (ramfs, like Linux ramfs).
///
/// Create, write, read back, list and delete files. A disk-backed
/// filesystem builds on this interface later.
fn filesystem_check() -> bool {
    let mut files = [RamFile::empty(), RamFile::empty(), RamFile::empty(), RamFile::empty()];

    // Create and write two files.
    let contents: [(&str, &str); 2] = [
        ("hello.txt", "FerrumOS file content"),
        ("notes.txt", "Linux 2 in Rust"),
    ];
    for (name, text) in contents {
        let slot = files.iter_mut().find(|f| !f.used);
        match slot {
            Some(file) => {
                file.name[..name.len()].copy_from_slice(name.as_bytes());
                file.name_len = name.len();
                file.data[..text.len()].copy_from_slice(text.as_bytes());
                file.data_len = text.len();
                file.used = true;
            }
            None => return false,
        }
    }

    // List files.
    serial_write("FerrumOS: ramfs files:");
    for file in files.iter().filter(|f| f.used) {
        serial_write(" ");
        for &byte in &file.name[..file.name_len] {
            serial_write_byte(byte);
        }
    }
    serial_write("\n");

    // Read back and compare exact content.
    for (name, text) in contents {
        let found = files.iter().find(|f| f.name_is(name));
        match found {
            Some(file) if &file.data[..file.data_len] == text.as_bytes() => {
                serial_write("FerrumOS: read ");
                serial_write(name);
                serial_write(" OK\n");
            }
            _ => return false,
        }
    }

    // Delete one file and confirm it is gone, the other remains.
    if let Some(file) = files.iter_mut().find(|f| f.name_is("notes.txt")) {
        file.used = false;
    }
    let deleted_gone = !files.iter().any(|f| f.name_is("notes.txt"));
    let other_remains = files.iter().any(|f| f.name_is("hello.txt"));
    if deleted_gone && other_remains {
        serial_write("FerrumOS: delete notes.txt OK\n");
        serial_write("FerrumOS: milestone 6 verified\n");
        true
    } else {
        false
    }
}

/// Run one shell command line. Returns false when the shell should exit.
fn shell_command(line: &[u8]) -> bool {
    if line == b"help" {
        serial_write("FerrumOS shell commands: help, echo, version, uname, exit\n");
    } else if line.starts_with(b"echo ") {
        for &byte in &line[5..] {
            serial_write_byte(byte);
        }
        serial_write("\n");
    } else if line == b"version" {
        serial_write("FerrumOS 0.1.0\n");
    } else if line == b"uname" {
        serial_write("FerrumOS x86_64 Rust\n");
    } else if line == b"exit" {
        return false;
    } else if !line.is_empty() {
        serial_write("FerrumOS shell: unknown command\n");
    }
    true
}

/// Milestone 7: interactive shell.
///
/// Reads keyboard lines and runs built-in tools: help, echo, version,
/// uname, exit. The QEMU harness types real commands.
fn shell_check(system_table: *mut EfiSystemTable) -> bool {
    unsafe {
        let boot_services = (*system_table).boot_services;
        let con_in = (*system_table).con_in;
        if boot_services.is_null() || con_in.is_null() {
            return false;
        }
        serial_write("FerrumOS: milestone 7 - shell ready\n");
        serial_write("ferrum$ ");
        let mut line = [0u8; 64];
        let mut len = 0usize;
        let mut commands_run = 0u64;
        loop {
            let mut events = [(*con_in).wait_for_key];
            let mut index: usize = 0;
            let status = ((*boot_services).wait_for_event)(1, events.as_mut_ptr(), &mut index);
            if status != 0 {
                return false;
            }
            let mut key = InputKey { scan_code: 0, unicode_char: 0 };
            let status = ((*con_in).read_key_stroke)(con_in, &mut key);
            if status != 0 || key.unicode_char == 0 {
                continue;
            }
            let ch = key.unicode_char as u8;
            if ch == b'\r' || ch == b'\n' {
                serial_write("\n");
                commands_run += 1;
                if !shell_command(&line[..len]) {
                    break;
                }
                len = 0;
                serial_write("ferrum$ ");
            } else if (32..127).contains(&ch) && len < line.len() {
                line[len] = ch;
                len += 1;
                serial_write_byte(ch);
            }
            if commands_run > 20 {
                return false;
            }
        }
        serial_write("FerrumOS: shell exited after ");
        serial_write_u64(commands_run);
        serial_write(" commands\n");
        if commands_run >= 3 {
            serial_write("FerrumOS: milestone 7 verified\n");
            true
        } else {
            false
        }
    }
}

/// Internet checksum (RFC 1071) over a byte slice.
fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Milestone 8: network packet stack core.
///
/// Build an Ethernet + IPv4 + UDP packet in Rust, then parse it back
/// and verify every field and the IP header checksum. A real NIC
/// driver sends these packets later; the protocol logic is here.
fn network_check() -> bool {
    let payload = b"FerrumOS ping";
    let udp_len = 8 + payload.len();
    let ip_len = 20 + udp_len;
    let frame_len = 14 + ip_len;
    let mut frame = [0u8; 128];

    // Ethernet: dst MAC, src MAC, EtherType IPv4.
    frame[0..6].copy_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    frame[6..12].copy_from_slice(&[0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF]);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());

    // IPv4 header.
    let ip = 14;
    frame[ip] = 0x45; // Version 4, header length 5 words.
    frame[ip + 2..ip + 4].copy_from_slice(&(ip_len as u16).to_be_bytes());
    frame[ip + 8] = 64; // TTL.
    frame[ip + 9] = 17; // Protocol UDP.
    frame[ip + 12..ip + 16].copy_from_slice(&[10, 0, 2, 15]);
    frame[ip + 16..ip + 20].copy_from_slice(&[10, 0, 2, 2]);
    let checksum = internet_checksum(&frame[ip..ip + 20]);
    frame[ip + 10..ip + 12].copy_from_slice(&checksum.to_be_bytes());

    // UDP header + payload.
    let udp = ip + 20;
    frame[udp..udp + 2].copy_from_slice(&12345u16.to_be_bytes());
    frame[udp + 2..udp + 4].copy_from_slice(&53u16.to_be_bytes());
    frame[udp + 4..udp + 6].copy_from_slice(&(udp_len as u16).to_be_bytes());
    frame[udp + 8..udp + 8 + payload.len()].copy_from_slice(payload);

    // Parse it back and verify.
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    let version = frame[ip] >> 4;
    let protocol = frame[ip + 9];
    let parsed_ip_len = u16::from_be_bytes([frame[ip + 2], frame[ip + 3]]) as usize;
    let checksum_ok = internet_checksum(&frame[ip..ip + 20]) == 0;
    let src_port = u16::from_be_bytes([frame[udp], frame[udp + 1]]);
    let dst_port = u16::from_be_bytes([frame[udp + 2], frame[udp + 3]]);
    let payload_ok = &frame[udp + 8..frame_len] == payload;

    serial_write("FerrumOS: packet frame ");
    serial_write_u64(frame_len as u64);
    serial_write(" bytes, IP checksum ");
    serial_write(if checksum_ok { "OK\n" } else { "FAILED\n" });

    let ok = ethertype == 0x0800
        && version == 4
        && protocol == 17
        && parsed_ip_len == ip_len
        && checksum_ok
        && src_port == 12345
        && dst_port == 53
        && payload_ok;
    if ok {
        serial_write("FerrumOS: UDP 12345 -> 53 payload OK\n");
        serial_write("FerrumOS: milestone 8 verified\n");
    }
    ok
}

/// Milestone 9: draw the FerrumOS desktop on the framebuffer.
///
/// Background, top bar, a window and a dock are drawn pixel by pixel
/// in Rust through the UEFI Graphics Output Protocol. The QEMU
/// harness takes a screenshot and checks the colours.
fn desktop_check(system_table: *mut EfiSystemTable) -> bool {
    // Graphics Output Protocol GUID 9042a9de-23dc-4a38-96fb-7aded080516a.
    let gop_guid: [u8; 16] = [
        0xde, 0xa9, 0x42, 0x90, 0xdc, 0x23, 0x38, 0x4a, 0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51,
        0x6a,
    ];
    unsafe {
        let boot_services = (*system_table).boot_services;
        let mut gop_ptr: *mut core::ffi::c_void = ptr::null_mut();
        let status = ((*boot_services).locate_protocol)(
            gop_guid.as_ptr(),
            ptr::null_mut(),
            &mut gop_ptr,
        );
        if status != 0 || gop_ptr.is_null() {
            serial_write("FerrumOS: graphics output not found, status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let gop = gop_ptr as *mut GraphicsOutput;
        let mode = (*gop).mode;
        let info = (*mode).info;
        let width = (*info).horizontal as usize;
        let height = (*info).vertical as usize;
        let stride = (*info).pixels_per_scan_line as usize;
        let fb = (*mode).frame_buffer_base as *mut u32;
        if fb.is_null() || width == 0 || height == 0 {
            serial_write("FerrumOS: framebuffer missing\n");
            return false;
        }
        serial_write("FerrumOS: framebuffer ");
        serial_write_u64(width as u64);
        serial_write("x");
        serial_write_u64(height as u64);
        serial_write("\n");

        // Colours in BGRX order as stored in the framebuffer.
        const BG: u32 = 0x0020_4030; // Deep green desktop.
        const BAR: u32 = 0x0010_2018; // Dark top bar.
        const WINDOW: u32 = 0x00F6_F0E0; // Cream window.
        const ACCENT: u32 = 0x00E0_8020; // Orange accent.
        let fill = |x0: usize, y0: usize, w: usize, h: usize, colour: u32| {
            for y in y0..core::cmp::min(y0 + h, height) {
                for x in x0..core::cmp::min(x0 + w, width) {
                    fb.add(y * stride + x).write_volatile(colour);
                }
            }
        };
        fill(0, 0, width, height, BG);
        fill(0, 0, width, 32, BAR);
        fill(width / 4, height / 4, width / 2, height / 2, WINDOW);
        fill(width / 4, height / 4, width / 2, 28, ACCENT);
        fill(width / 3, height - 56, width / 3, 40, BAR);

        // Read back sample pixels to verify the drawing landed.
        let bg_ok = fb.add(40 * stride + 10).read_volatile() == BG;
        let window_ok =
            fb.add((height / 2) * stride + width / 2).read_volatile() == WINDOW;
        serial_write("FerrumOS: desktop drawn\n");

        // Hold the desktop on screen briefly for the screenshot.
        let mut timer_event: *mut core::ffi::c_void = ptr::null_mut();
        if ((*boot_services).create_event)(0x8000_0000, 8, None, ptr::null_mut(), &mut timer_event)
            == 0
        {
            ((*boot_services).set_timer)(timer_event, 1, 1_000_000);
            for _ in 0..30 {
                let mut events = [timer_event];
                let mut index: usize = 0;
                ((*boot_services).wait_for_event)(1, events.as_mut_ptr(), &mut index);
            }
        }

        if bg_ok && window_ok {
            serial_write("FerrumOS: milestone 9 verified\n");
            true
        } else {
            serial_write("FerrumOS: desktop pixel check failed\n");
            false
        }
    }
}

/// One 64-bit IDT gate descriptor.
#[derive(Clone, Copy)]
#[repr(C, packed)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const fn empty() -> Self {
        IdtEntry {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }
    fn set(&mut self, handler: u64, selector: u16) {
        self.offset_low = handler as u16;
        self.selector = selector;
        self.ist = 0;
        self.type_attr = 0x8E; // Present, ring 0, interrupt gate.
        self.offset_mid = (handler >> 16) as u16;
        self.offset_high = (handler >> 32) as u32;
        self.reserved = 0;
    }
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::empty(); 256];
static mut BREAKPOINT_HIT: u8 = 0;

core::arch::global_asm!(
    ".global ferrum_breakpoint_handler",
    "ferrum_breakpoint_handler:",
    "mov byte ptr [rip + ferrum_breakpoint_flag], 1",
    "iretq",
    ".global ferrum_breakpoint_flag",
    "ferrum_breakpoint_flag: .byte 0",
);

extern "C" {
    fn ferrum_breakpoint_handler();
    static ferrum_breakpoint_flag: u8;
}

core::arch::global_asm!(
    ".global ferrum_timer_handler",
    "ferrum_timer_handler:",
    // Save every general-purpose register. The stack layout this
    // creates (r15 lowest, rax just below the interrupt frame) is
    // the layout unit-014 fabricates for a task's first switch-in.
    "push rax",
    "push rcx",
    "push rdx",
    "push rbx",
    "push rbp",
    "push rsi",
    "push rdi",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "inc dword ptr [rip + ferrum_timer_ticks]",
    "mov al, 0x20",
    "out 0x20, al",
    // Preemption (unit-014) only when enabled; otherwise this is the
    // plain unit-010 tick handler and returns to the same context.
    "cmp byte ptr [rip + ferrum_preempt_enabled], 0",
    "je ferrum_timer_done",
    "mov rax, qword ptr [rip + ferrum_current_task]",
    "lea rcx, [rip + ferrum_task_rsp]",
    "mov qword ptr [rcx + rax*8], rsp",
    "inc rax",
    "cmp rax, 3",
    "jb ferrum_timer_next_ok",
    "xor eax, eax",
    "ferrum_timer_next_ok:",
    "mov qword ptr [rip + ferrum_current_task], rax",
    "mov rsp, qword ptr [rcx + rax*8]",
    "inc dword ptr [rip + ferrum_switch_count]",
    // Record the switch order so the check can verify round-robin.
    "mov edx, dword ptr [rip + ferrum_switch_trace_len]",
    "cmp edx, 64",
    "jae ferrum_timer_done",
    "lea rcx, [rip + ferrum_switch_trace]",
    "mov byte ptr [rcx + rdx], al",
    "inc edx",
    "mov dword ptr [rip + ferrum_switch_trace_len], edx",
    "ferrum_timer_done:",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "pop rbx",
    "pop rdx",
    "pop rcx",
    "pop rax",
    "iretq",
    ".global ferrum_timer_ticks",
    "ferrum_timer_ticks: .long 0",
    ".global ferrum_preempt_enabled",
    "ferrum_preempt_enabled: .byte 0",
    ".balign 8",
    ".global ferrum_current_task",
    "ferrum_current_task: .quad 0",
    ".global ferrum_task_rsp",
    "ferrum_task_rsp: .quad 0, 0, 0",
    ".global ferrum_switch_count",
    "ferrum_switch_count: .long 0",
    ".global ferrum_switch_trace_len",
    "ferrum_switch_trace_len: .long 0",
    ".global ferrum_switch_trace",
    "ferrum_switch_trace: .fill 64, 1, 0",
);

extern "C" {
    fn ferrum_timer_handler();
    static ferrum_timer_ticks: u32;
    static ferrum_preempt_enabled: u8;
    static ferrum_current_task: u64;
    static ferrum_task_rsp: [u64; 3];
    static ferrum_switch_count: u32;
    static ferrum_switch_trace_len: u32;
    static ferrum_switch_trace: [u8; 64];
}

/// Unit-010: PIT timer IRQ driver.
///
/// Remaps the PIC so IRQ0 lands on vector 32, programs the PIT for
/// 100 Hz, and counts hardware timer interrupts in FerrumOS's own
/// handler. Reference behaviour: 100 Hz PIT gives about 100 ticks
/// per second, like the Linux timer interrupt.
fn pit_timer_check() -> bool {
    unsafe {
        // SAFETY: port I/O to PIC/PIT and IDT update are the unit under
        // test; interrupts stay off until the handler is installed.
        let cs: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        IDT[32].set(ferrum_timer_handler as *const () as usize as u64, cs);

        // Remap PIC: master vectors 0x20.., slave 0x28...
        outb(0x20, 0x11);
        outb(0xA0, 0x11);
        outb(0x21, 0x20);
        outb(0xA1, 0x28);
        outb(0x21, 0x04);
        outb(0xA1, 0x02);
        outb(0x21, 0x01);
        outb(0xA1, 0x01);
        // Unmask IRQ0 only.
        outb(0x21, 0xFE);
        outb(0xA1, 0xFF);

        // PIT channel 0, square wave, divisor for 100 Hz.
        let divisor: u16 = 11931;
        outb(0x43, 0x36);
        outb(0x40, (divisor & 0xFF) as u8);
        outb(0x40, (divisor >> 8) as u8);

        asm!("sti", options(nomem, nostack));
        let mut spins: u64 = 0;
        loop {
            let ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
            if ticks >= 50 {
                break;
            }
            asm!("hlt", options(nomem, nostack));
            spins += 1;
            if spins > 1_000_000 {
                asm!("cli", options(nomem, nostack));
                serial_write("FerrumOS: PIT timer IRQ timeout\n");
                return false;
            }
        }
        asm!("cli", options(nomem, nostack));
        let ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
        serial_write("FerrumOS: PIT timer IRQ ticks ");
        serial_write_u64(ticks as u64);
        serial_write("\n");
        if ticks >= 50 {
            serial_write("FerrumOS: unit-010 verified\n");
            true
        } else {
            false
        }
    }
}

/// Unit-009: leave UEFI boot services and handle an interrupt ourselves.
///
/// After ExitBootServices no firmware service may be called. FerrumOS
/// loads its own IDT, raises a breakpoint interrupt (int3), and its
/// own handler records the hit and returns. Reference behaviour: a
/// handled int3 returns to the next instruction, like Linux trap handling.
fn exit_boot_services_check(
    image_handle: *mut core::ffi::c_void,
    system_table: *mut EfiSystemTable,
) -> bool {
    const EFI_LOADER_DATA: u32 = 2;
    unsafe {
        // SAFETY: boot_services points to the firmware table for this image.
        let boot_services = (*system_table).boot_services;
        if boot_services.is_null() {
            return false;
        }
        // Allocate the memory-map buffer before the exit loop; allocating
        // inside the loop would change the map key.
        let mut map_buffer: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: allocate_pool writes a valid pointer on success.
        let status = ((*boot_services).allocate_pool)(EFI_LOADER_DATA, 32_768, &mut map_buffer);
        if status != 0 || map_buffer.is_null() {
            serial_write("FerrumOS: memory map buffer allocation failed\n");
            return false;
        }

        let mut exited = false;
        for _ in 0..5 {
            let mut map_size: usize = 32_768;
            let mut map_key: usize = 0;
            let mut descriptor_size: usize = 0;
            let mut descriptor_version: u32 = 0;
            // SAFETY: map_buffer is 32 KiB and the out-pointers are valid.
            let status = ((*boot_services).get_memory_map)(
                &mut map_size,
                map_buffer as *mut u8,
                &mut map_key,
                &mut descriptor_size,
                &mut descriptor_version,
            );
            if status != 0 {
                serial_write("FerrumOS: get memory map failed\n");
                return false;
            }
            // SAFETY: image_handle and map_key come from the firmware.
            let status = ((*boot_services).exit_boot_services)(image_handle, map_key);
            if status == 0 {
                exited = true;
                break;
            }
        }
        if !exited {
            serial_write("FerrumOS: exit boot services failed\n");
            return false;
        }
        serial_write("FerrumOS: boot services exited, kernel owns the machine\n");

        // From here: no firmware calls. Serial port and CPU only.
        // SAFETY: cli/lidt/int3 are the unit under test; the IDT below
        // is fully built before lidt, and vector 3 points at our handler.
        let cs: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        let handler = ferrum_breakpoint_handler as *const () as usize as u64;
        IDT[3].set(handler, cs);
        #[repr(C, packed)]
        struct IdtPointer {
            limit: u16,
            base: u64,
        }
        let idt_pointer = IdtPointer {
            limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16,
            base: core::ptr::addr_of!(IDT) as u64,
        };
        asm!("cli", options(nomem, nostack));
        asm!("lidt [{}]", in(reg) &idt_pointer, options(nostack));
        asm!("int3", options(nostack));
        let hit = core::ptr::addr_of!(ferrum_breakpoint_flag).read_volatile();
        let _ = BREAKPOINT_HIT;
        if hit == 1 {
            serial_write("FerrumOS: breakpoint interrupt handled by FerrumOS IDT\n");
            serial_write("FerrumOS: unit-009 verified\n");
            true
        } else {
            serial_write("FerrumOS: breakpoint handler did not run\n");
            false
        }
    }
}

core::arch::global_asm!(
    ".global ferrum_keyboard_handler",
    "ferrum_keyboard_handler:",
    "push rax",
    "in al, 0x60",
    "mov byte ptr [rip + ferrum_last_scancode], al",
    "inc dword ptr [rip + ferrum_keyboard_irqs]",
    "mov al, 0x20",
    "out 0x20, al",
    "pop rax",
    "iretq",
    ".global ferrum_last_scancode",
    "ferrum_last_scancode: .byte 0",
    ".global ferrum_keyboard_irqs",
    "ferrum_keyboard_irqs: .long 0",
);

extern "C" {
    fn ferrum_keyboard_handler();
    static ferrum_last_scancode: u8;
    static ferrum_keyboard_irqs: u32;
}

/// Unit-011: PS/2 keyboard IRQ driver.
///
/// Key presses arrive as IRQ1 interrupts on vector 33 and FerrumOS's
/// own handler reads the scancode from port 0x60. No UEFI input is
/// involved; boot services are already exited. Reference behaviour:
/// make codes 0x2D for 'x' and 0x15 for 'y', as in the Linux i8042 driver.
fn ps2_keyboard_check() -> bool {
    unsafe {
        // SAFETY: IDT update and PIC unmask are the unit under test;
        // interrupts are enabled only after the handler is installed.
        let cs: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        IDT[33].set(ferrum_keyboard_handler as *const () as usize as u64, cs);
        // Drain any pending scancode, then unmask IRQ0 and IRQ1.
        let _ = inb(0x60);
        outb(0x21, 0xFC);
        serial_write("FerrumOS: keyboard IRQ waiting\n");
        asm!("sti", options(nomem, nostack));
        let mut saw_x = false;
        let mut saw_y = false;
        let mut spins: u64 = 0;
        loop {
            let code = core::ptr::addr_of!(ferrum_last_scancode).read_volatile();
            if code == 0x2D {
                saw_x = true;
            }
            if code == 0x15 {
                saw_y = true;
            }
            if saw_x && saw_y {
                break;
            }
            asm!("hlt", options(nomem, nostack));
            spins += 1;
            if spins > 2_000_000 {
                asm!("cli", options(nomem, nostack));
                serial_write("FerrumOS: keyboard IRQ timeout\n");
                return false;
            }
        }
        asm!("cli", options(nomem, nostack));
        let irqs = core::ptr::addr_of!(ferrum_keyboard_irqs).read_volatile();
        serial_write("FerrumOS: keyboard IRQ scancodes x y, irqs ");
        serial_write_u64(irqs as u64);
        serial_write("\n");
        serial_write("FerrumOS: unit-011 verified\n");
        true
    }
}

/// Unit-012: heap allocator.
///
/// A first-fit free-list allocator over a FerrumOS-managed 256 KiB
/// heap, exposed through `GlobalAlloc` so `Box`, `Vec` and `String`
/// work without UEFI pool services. Blocks carry a 16-byte header;
/// allocation splits a free block when the remainder is usable, and
/// freeing coalesces neighbouring free blocks. Reference behaviour,
/// as with Linux kmalloc: returned memory honours the requested
/// alignment, freed memory is reusable, and an allocation larger
/// than the heap fails with a null pointer instead of corrupting it.
const HEAP_SIZE: usize = 256 * 1024;
const BLOCK_HEADER: usize = 16;

#[repr(align(16))]
struct HeapStorage([u8; HEAP_SIZE]);

static mut HEAP: HeapStorage = HeapStorage([0; HEAP_SIZE]);
static HEAP_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static HEAP_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Spinlock guard for the heap; the kernel is single-core here and
/// interrupt handlers never allocate.
struct HeapGuard;

impl HeapGuard {
    fn lock() -> Self {
        while HEAP_LOCK
            .compare_exchange_weak(
                false,
                true,
                core::sync::atomic::Ordering::Acquire,
                core::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            core::hint::spin_loop();
        }
        HeapGuard
    }
}

impl Drop for HeapGuard {
    fn drop(&mut self) {
        HEAP_LOCK.store(false, core::sync::atomic::Ordering::Release);
    }
}

/// The FerrumOS global allocator.
struct FerrumAllocator;

#[global_allocator]
static GLOBAL_ALLOCATOR: FerrumAllocator = FerrumAllocator;

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

impl FerrumAllocator {
    /// Initialise the heap as one free block. Caller holds the lock.
    fn ensure_ready(&self) {
        if !HEAP_READY.load(core::sync::atomic::Ordering::Relaxed) {
            // SAFETY: caller holds HEAP_LOCK, so no concurrent access;
            // HEAP is a dedicated static that nothing else touches.
            unsafe {
                let base = core::ptr::addr_of_mut!(HEAP.0) as *mut usize;
                base.write(HEAP_SIZE);
                base.add(1).write(1); // free flag
            }
            HEAP_READY.store(true, core::sync::atomic::Ordering::Relaxed);
        }
    }
}

// SAFETY: alloc/dealloc maintain the block invariants described on
// HEAP_SIZE above, under HEAP_LOCK; every returned pointer lies
// inside HEAP, honours the layout alignment, and dealloc is only
// called by the alloc crate with pointers this allocator returned.
unsafe impl GlobalAlloc for FerrumAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        let _guard = HeapGuard::lock();
        self.ensure_ready();
        // SAFETY: lock held; all accesses stay inside HEAP by the
        // block-size checks below.
        unsafe {
            let base = core::ptr::addr_of_mut!(HEAP.0) as *mut u8;
            let mut offset = 0usize;
            while offset + BLOCK_HEADER <= HEAP_SIZE {
                let header = base.add(offset) as *mut usize;
                let block_size = header.read();
                let is_free = header.add(1).read() != 0;
                if block_size == 0 || offset + block_size > HEAP_SIZE {
                    return ptr::null_mut();
                }
                if is_free {
                    // Header, then a 16-byte metadata slot, then the
                    // aligned payload; metadata never overlaps header.
                    let payload_addr = align_up(
                        base.add(offset + 2 * BLOCK_HEADER) as usize,
                        layout.align(),
                    );
                    let prefix = payload_addr - (base as usize + offset);
                    let needed = align_up(prefix + layout.size(), 16);
                    if needed <= block_size {
                        let used = if block_size - needed >= BLOCK_HEADER + 16 {
                            let rest = base.add(offset + needed) as *mut usize;
                            rest.write(block_size - needed);
                            rest.add(1).write(1);
                            needed
                        } else {
                            block_size
                        };
                        header.write(used);
                        header.add(1).write(0);
                        // Record block offset and size just before the
                        // payload so dealloc finds the block even when
                        // alignment padding was inserted.
                        let meta = (payload_addr - BLOCK_HEADER) as *mut usize;
                        meta.write(offset);
                        meta.add(1).write(used);
                        return payload_addr as *mut u8;
                    }
                }
                offset += block_size;
            }
            ptr::null_mut()
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() == 0 || ptr.is_null() {
            return;
        }
        let _guard = HeapGuard::lock();
        // SAFETY: lock held; ptr came from alloc above, so the
        // metadata word before it names a block inside HEAP.
        unsafe {
            let base = core::ptr::addr_of_mut!(HEAP.0) as *mut u8;
            let meta = (ptr as usize - BLOCK_HEADER) as *const usize;
            let offset = meta.read();
            if offset + BLOCK_HEADER > HEAP_SIZE {
                return;
            }
            let header = base.add(offset) as *mut usize;
            header.add(1).write(1);
            // Coalesce adjacent free blocks in one physical scan.
            let mut scan = 0usize;
            while scan + BLOCK_HEADER <= HEAP_SIZE {
                let cur = base.add(scan) as *mut usize;
                let cur_size = cur.read();
                if cur_size == 0 || scan + cur_size > HEAP_SIZE {
                    break;
                }
                if cur.add(1).read() != 0 && scan + cur_size < HEAP_SIZE {
                    let next = base.add(scan + cur_size) as *mut usize;
                    let next_size = next.read();
                    if next_size != 0
                        && scan + cur_size + next_size <= HEAP_SIZE
                        && next.add(1).read() != 0
                    {
                        cur.write(cur_size + next_size);
                        continue; // retry same block against its new neighbour
                    }
                }
                scan += cur_size;
            }
        }
    }
}

/// Unit-012 check: Box/Vec/String on the FerrumOS heap, alignment,
/// free-list reuse, and oversized allocation failing cleanly.
fn heap_check() -> bool {
    // Box, Vec and String through the global allocator.
    let boxed = alloc::boxed::Box::new(0xFE44_0000_1234_5678u64);
    let mut vec: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
    for i in 0..1000u32 {
        vec.push(i);
    }
    let sum: u32 = vec.iter().sum();
    let mut text = alloc::string::String::from("Ferrum");
    text.push_str("OS");
    if *boxed != 0xFE44_0000_1234_5678 || sum != 499_500 || text != "FerrumOS" {
        serial_write("FerrumOS: heap Box Vec String mismatch\n");
        return false;
    }
    serial_write("FerrumOS: heap allocator Box Vec String OK\n");
    drop(boxed);
    drop(vec);
    drop(text);

    // Raw allocation: 64-byte alignment, pattern, free, reuse.
    // SAFETY: layouts are valid; pointers are checked for null and
    // freed exactly once with the same layout.
    unsafe {
        let layout = match Layout::from_size_align(100, 64) {
            Ok(layout) => layout,
            Err(_) => return false,
        };
        let first = GLOBAL_ALLOCATOR.alloc(layout);
        if first.is_null() || !(first as usize).is_multiple_of(64) {
            serial_write("FerrumOS: heap aligned alloc failed\n");
            return false;
        }
        for i in 0..100 {
            first.add(i).write((i as u8) ^ 0x5A);
        }
        let mut pattern_ok = true;
        for i in 0..100 {
            if first.add(i).read() != (i as u8) ^ 0x5A {
                pattern_ok = false;
            }
        }
        GLOBAL_ALLOCATOR.dealloc(first, layout);
        let second = GLOBAL_ALLOCATOR.alloc(layout);
        let reused = second == first;
        if !second.is_null() {
            GLOBAL_ALLOCATOR.dealloc(second, layout);
        }
        if !pattern_ok || !reused {
            serial_write("FerrumOS: heap free-list reuse failed\n");
            return false;
        }
        serial_write("FerrumOS: heap free-list reuse OK\n");

        // Oversized allocation must fail with null, not corrupt.
        let huge = match Layout::from_size_align(HEAP_SIZE + 4096, 16) {
            Ok(layout) => layout,
            Err(_) => return false,
        };
        if !GLOBAL_ALLOCATOR.alloc(huge).is_null() {
            serial_write("FerrumOS: heap oversized alloc not null\n");
            return false;
        }
        serial_write("FerrumOS: heap oversized alloc null OK\n");
    }
    serial_write("FerrumOS: unit-012 verified\n");
    true
}

/// Unit-013: paging — FerrumOS builds and loads its own page tables.
///
/// A four-level x86-64 table identity-maps the first 4 GiB with
/// 2 MiB huge pages (kernel, stack, heap, IDT and firmware memory
/// keep working at the same addresses), and one extra 4 KiB mapping
/// aliases a test frame at a high virtual address. Loading CR3 with
/// FerrumOS's own PML4 replaces the firmware tables. Reference
/// behaviour, as in Linux: a write through the alias is visible at
/// the physical frame, and touching an unmapped address raises a
/// page fault (vector 14) with CR2 holding the faulting address.
const PAGE_PRESENT: u64 = 1 << 0;
const PAGE_WRITABLE: u64 = 1 << 1;
const PAGE_HUGE: u64 = 1 << 7;
const ALIAS_VIRT: u64 = 0x0000_0100_0000_0000; // PML4 index 2
const UNMAPPED_VIRT: u64 = 0x0000_0200_0000_0000; // PML4 index 4

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct PageTable {
    entries: [u64; 512],
}

impl PageTable {
    const EMPTY: Self = PageTable { entries: [0; 512] };
}

static mut PML4: PageTable = PageTable::EMPTY;
static mut IDENTITY_PDPT: PageTable = PageTable::EMPTY;
static mut IDENTITY_PDS: [PageTable; 4] = [PageTable::EMPTY; 4];
static mut ALIAS_PDPT: PageTable = PageTable::EMPTY;
static mut ALIAS_PD: PageTable = PageTable::EMPTY;
static mut ALIAS_PT: PageTable = PageTable::EMPTY;

#[repr(align(4096))]
struct TestFrame([u8; 4096]);

static mut PAGING_TEST_FRAME: TestFrame = TestFrame([0; 4096]);

core::arch::global_asm!(
    ".global ferrum_page_fault_handler",
    "ferrum_page_fault_handler:",
    "push rax",
    "mov rax, cr2",
    "mov qword ptr [rip + ferrum_fault_cr2], rax",
    "inc dword ptr [rip + ferrum_fault_count]",
    "mov rax, qword ptr [rip + ferrum_fault_recovery]",
    "mov qword ptr [rsp + 16], rax",
    "pop rax",
    "add rsp, 8",
    "iretq",
    ".global ferrum_fault_recovery",
    "ferrum_fault_recovery: .quad 0",
    ".global ferrum_fault_cr2",
    "ferrum_fault_cr2: .quad 0",
    ".global ferrum_fault_count",
    "ferrum_fault_count: .long 0",
);

extern "C" {
    fn ferrum_page_fault_handler();
    static ferrum_fault_recovery: u64;
    static ferrum_fault_cr2: u64;
    static ferrum_fault_count: u32;
}

/// Unit-013 check: build tables, load CR3, verify identity mapping,
/// alias mapping, heap still working, and a handled page fault.
fn paging_check() -> bool {
    // SAFETY: interrupts are off; the tables below identity-map all
    // memory the kernel uses before CR3 is loaded, entries are
    // present/writable and executable (NX bit clear), and the alias
    // and fault probes only touch FerrumOS's own test frame / an
    // intentionally unmapped address with a handler installed.
    unsafe {
        let pml4 = core::ptr::addr_of_mut!(PML4.entries) as *mut u64;
        let pdpt = core::ptr::addr_of_mut!(IDENTITY_PDPT.entries) as *mut u64;
        let pds_base = core::ptr::addr_of_mut!(IDENTITY_PDS) as *mut u64;
        for i in 0..4usize {
            let pd = pds_base.add(i * 512);
            for j in 0..512usize {
                let phys = ((i * 512 + j) as u64) * 2 * 1024 * 1024;
                pd.add(j)
                    .write_volatile(phys | PAGE_PRESENT | PAGE_WRITABLE | PAGE_HUGE);
            }
            pdpt.add(i)
                .write_volatile(pd as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        }
        pml4.write_volatile(pdpt as u64 | PAGE_PRESENT | PAGE_WRITABLE);

        // Alias mapping: ALIAS_VIRT -> PAGING_TEST_FRAME (4 KiB page).
        let frame = core::ptr::addr_of_mut!(PAGING_TEST_FRAME.0) as *mut u8;
        let alias_pdpt = core::ptr::addr_of_mut!(ALIAS_PDPT.entries) as *mut u64;
        let alias_pd = core::ptr::addr_of_mut!(ALIAS_PD.entries) as *mut u64;
        let alias_pt = core::ptr::addr_of_mut!(ALIAS_PT.entries) as *mut u64;
        alias_pt.write_volatile(frame as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        alias_pd.write_volatile(alias_pt as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        alias_pdpt.write_volatile(alias_pd as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        pml4.add(2)
            .write_volatile(alias_pdpt as u64 | PAGE_PRESENT | PAGE_WRITABLE);

        // Differential walk before loading: entries must decode to
        // the expected physical addresses and flags.
        let identity_entry = core::ptr::addr_of_mut!(IDENTITY_PDS[0].entries)
            .cast::<u64>()
            .read_volatile();
        if identity_entry != (PAGE_PRESENT | PAGE_WRITABLE | PAGE_HUGE)
            || alias_pt.read_volatile() & !0xFFF != frame as u64
            || pml4.add(4).read_volatile() != 0
        {
            serial_write("FerrumOS: paging table walk mismatch\n");
            return false;
        }

        // Install the page-fault handler before switching tables.
        let cs: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        IDT[14].set(ferrum_page_fault_handler as *const () as usize as u64, cs);

        // Load FerrumOS's own PML4 into CR3 (identity-mapped, so the
        // virtual address is the physical address).
        asm!("mov cr3, {}", in(reg) pml4 as u64, options(nostack));
        let cr3: u64;
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
        if cr3 & !0xFFF != pml4 as u64 {
            serial_write("FerrumOS: paging CR3 mismatch\n");
            return false;
        }
        serial_write("FerrumOS: paging own page tables loaded, CR3 ");
        serial_write_u64(cr3);
        serial_write("\n");

        // Identity mapping: frame, heap and stack work unchanged.
        frame.write_volatile(0xA5);
        let boxed = alloc::boxed::Box::new(0x0130_0130_0130_0130u64);
        if frame.read_volatile() != 0xA5 || *boxed != 0x0130_0130_0130_0130 {
            serial_write("FerrumOS: paging identity map failed\n");
            return false;
        }
        drop(boxed);
        serial_write("FerrumOS: paging identity map OK\n");

        // Alias mapping: write via alias VA, read via identity, and
        // the reverse; both name the same physical frame.
        let alias = ALIAS_VIRT as *mut u64;
        alias.write_volatile(0xFE44_0000_0000_0013);
        if (frame as *const u64).read_volatile() != 0xFE44_0000_0000_0013 {
            serial_write("FerrumOS: paging alias write not visible\n");
            return false;
        }
        (frame as *mut u64).add(1).write_volatile(0x1234_5678_9ABC_DEF0);
        if alias.add(1).read_volatile() != 0x1234_5678_9ABC_DEF0 {
            serial_write("FerrumOS: paging alias read mismatch\n");
            return false;
        }
        serial_write("FerrumOS: paging alias mapping OK\n");

        // Unmapped access must fault with CR2 = faulting address;
        // the handler redirects return to the recovery label.
        let recovery = core::ptr::addr_of!(ferrum_fault_recovery) as u64;
        asm!(
            "lea rax, [rip + 2f]",
            "mov qword ptr [rdx], rax",
            "mov rax, qword ptr [{addr}]",
            "2:",
            addr = in(reg) UNMAPPED_VIRT,
            in("rdx") recovery,
            out("rax") _,
            options(nostack)
        );
        let fault_cr2 = core::ptr::addr_of!(ferrum_fault_cr2).read_volatile();
        let fault_count = core::ptr::addr_of!(ferrum_fault_count).read_volatile();
        if fault_count != 1 || fault_cr2 != UNMAPPED_VIRT {
            serial_write("FerrumOS: paging page fault CR2 mismatch\n");
            return false;
        }
        serial_write("FerrumOS: paging page fault CR2 OK\n");
        serial_write("FerrumOS: unit-013 verified\n");
        true
    }
}

/// Unit-014: preemptive scheduler — the timer IRQ switches tasks.
///
/// Three contexts share the CPU: the kernel main task (0) and two
/// worker tasks (1, 2), each worker on its own 16 KiB stack. The
/// workers never yield, sleep, or call the scheduler; they only
/// increment a counter. The 100 Hz PIT interrupt handler saves all
/// general-purpose registers, stores the stack pointer, and resumes
/// the next context in round-robin order — the same contract as the
/// Linux timer-tick preemption: a task that never yields is still
/// switched out, every runnable task progresses, and registers (the
/// workers' local counters live in them) survive the switch. The
/// tasks use integer code only, so there is no FPU/SSE state to save.
#[repr(align(16))]
struct PreemptStack([u8; 16_384]);

static mut PREEMPT_STACK_A: PreemptStack = PreemptStack([0; 16_384]);
static mut PREEMPT_STACK_B: PreemptStack = PreemptStack([0; 16_384]);
static mut PREEMPT_A_COUNT: u64 = 0;
static mut PREEMPT_B_COUNT: u64 = 0;
static mut PREEMPT_ERROR: u8 = 0;

/// Worker task A: count up from 0, never yielding.
extern "C" fn preempt_task_a() -> ! {
    let mut local: u64 = 0;
    loop {
        local += 1;
        // SAFETY: single writer (this task); the main task only reads.
        // The read-back check catches a context switch that corrupts
        // the register holding `local`.
        unsafe {
            core::ptr::addr_of_mut!(PREEMPT_A_COUNT).write_volatile(local);
            if core::ptr::addr_of!(PREEMPT_A_COUNT).read_volatile() != local {
                core::ptr::addr_of_mut!(PREEMPT_ERROR).write_volatile(1);
            }
        }
        core::hint::spin_loop();
    }
}

/// Worker task B: count up from 1,000,000, never yielding. The offset
/// makes the two counters distinguishable in the verification.
extern "C" fn preempt_task_b() -> ! {
    let mut local: u64 = 1_000_000;
    loop {
        local += 1;
        // SAFETY: single writer (this task); the main task only reads.
        unsafe {
            core::ptr::addr_of_mut!(PREEMPT_B_COUNT).write_volatile(local);
            if core::ptr::addr_of!(PREEMPT_B_COUNT).read_volatile() != local {
                core::ptr::addr_of_mut!(PREEMPT_ERROR).write_volatile(1);
            }
        }
        core::hint::spin_loop();
    }
}

/// Fabricate a worker's first stack frame: fifteen zeroed saved
/// registers below a CPU interrupt frame (RIP, CS, RFLAGS, RSP, SS)
/// that `iretq` will load on the first switch-in. RFLAGS has IF set
/// so the worker runs with interrupts on and can be preempted. The
/// entry RSP is stack-top minus 8, the alignment a called function
/// expects. Returns the stack pointer the handler should resume.
///
/// # Safety
/// `stack` must name a dedicated 16 KiB stack nothing else uses, and
/// `entry` must be a never-returning task entry point.
unsafe fn preempt_initial_rsp(stack: *mut u8, entry: u64, cs: u16, ss: u16) -> u64 {
    let top = stack as u64 + 16_384;
    let frame = (top - 168) as *mut u64;
    for i in 0..15 {
        frame.add(i).write_volatile(0);
    }
    frame.add(15).write_volatile(entry);
    frame.add(16).write_volatile(cs as u64);
    frame.add(17).write_volatile(0x202); // RFLAGS: reserved bit + IF.
    frame.add(18).write_volatile(top - 8);
    frame.add(19).write_volatile(ss as u64);
    frame as u64
}

/// Unit-014 check: enable preemption, wait for at least twelve timer
/// switches with both workers progressing, verify the exact
/// round-robin switch order, then stop preemption and verify the
/// workers stay stopped while timer ticks keep arriving.
fn preemptive_scheduler_check() -> bool {
    // SAFETY: interrupts are off on entry. Both worker stacks and
    // entry points are FerrumOS statics; the IDT timer gate already
    // points at the handler, which only switches while the enable
    // flag set below is non-zero. Serial output happens only while
    // preemption is disabled, so it cannot interleave with a worker.
    unsafe {
        let cs: u16;
        let ss: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        asm!("mov {0:x}, ss", out(reg) ss, options(nomem, nostack, preserves_flags));
        IDT[32].set(ferrum_timer_handler as *const () as usize as u64, cs);

        let rsp_a = preempt_initial_rsp(
            core::ptr::addr_of_mut!(PREEMPT_STACK_A.0) as *mut u8,
            preempt_task_a as *const () as usize as u64,
            cs,
            ss,
        );
        let rsp_b = preempt_initial_rsp(
            core::ptr::addr_of_mut!(PREEMPT_STACK_B.0) as *mut u8,
            preempt_task_b as *const () as usize as u64,
            cs,
            ss,
        );
        let task_rsp = core::ptr::addr_of!(ferrum_task_rsp) as *mut u64;
        task_rsp.write_volatile(0); // Main task: saved on first switch.
        task_rsp.add(1).write_volatile(rsp_a);
        task_rsp.add(2).write_volatile(rsp_b);
        (core::ptr::addr_of!(ferrum_current_task) as *mut u64).write_volatile(0);
        (core::ptr::addr_of!(ferrum_switch_count) as *mut u32).write_volatile(0);
        (core::ptr::addr_of!(ferrum_switch_trace_len) as *mut u32).write_volatile(0);
        core::ptr::addr_of_mut!(PREEMPT_A_COUNT).write_volatile(0);
        core::ptr::addr_of_mut!(PREEMPT_B_COUNT).write_volatile(1_000_000);
        core::ptr::addr_of_mut!(PREEMPT_ERROR).write_volatile(0);
        // IRQ0 (timer) and IRQ1 (keyboard) unmasked, as unit-011 left it.
        outb(0x21, 0xFC);

        serial_write("FerrumOS: preemptive scheduler starting\n");
        let start_ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
        (core::ptr::addr_of!(ferrum_preempt_enabled) as *mut u8).write_volatile(1);
        asm!("sti", options(nomem, nostack));

        // Main task: sleep until woken by the timer; each wakeup the
        // round-robin may have run both workers since the last check.
        let mut timed_out = false;
        loop {
            let switches = core::ptr::addr_of!(ferrum_switch_count).read_volatile();
            let a = core::ptr::addr_of!(PREEMPT_A_COUNT).read_volatile();
            let b = core::ptr::addr_of!(PREEMPT_B_COUNT).read_volatile();
            if switches >= 12 && a > 1_000 && b > 1_001_000 {
                break;
            }
            let ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
            if ticks.wrapping_sub(start_ticks) > 300 {
                timed_out = true;
                break;
            }
            asm!("hlt", options(nomem, nostack));
        }

        asm!("cli", options(nomem, nostack));
        (core::ptr::addr_of!(ferrum_preempt_enabled) as *mut u8).write_volatile(0);
        (core::ptr::addr_of!(ferrum_current_task) as *mut u64).write_volatile(0);

        let switches = core::ptr::addr_of!(ferrum_switch_count).read_volatile();
        let a = core::ptr::addr_of!(PREEMPT_A_COUNT).read_volatile();
        let b = core::ptr::addr_of!(PREEMPT_B_COUNT).read_volatile();
        let error = core::ptr::addr_of!(PREEMPT_ERROR).read_volatile();
        let trace_len = core::ptr::addr_of!(ferrum_switch_trace_len).read_volatile();
        let trace = core::ptr::addr_of!(ferrum_switch_trace) as *const u8;

        serial_write("FerrumOS: preemptive task A count ");
        serial_write_u64(a);
        serial_write(", task B count ");
        serial_write_u64(b);
        serial_write(", switches ");
        serial_write_u64(switches as u64);
        serial_write("\n");

        if timed_out || error != 0 || switches < 12 {
            serial_write("FerrumOS: preemptive scheduler switch check failed\n");
            return false;
        }
        serial_write("FerrumOS: preemptive scheduler switches OK\n");

        // Differential: switches must follow exact round-robin order
        // main(0) -> A(1) -> B(2) -> main(0) -> ..., recorded by the
        // handler itself, not inferred from the counters.
        let mut order_ok = trace_len >= 12;
        for i in 0..12u32 {
            let expected = ((i + 1) % 3) as u8;
            if trace.add(i as usize).read_volatile() != expected {
                order_ok = false;
            }
        }
        if !order_ok {
            serial_write("FerrumOS: preemptive round-robin order failed\n");
            return false;
        }
        serial_write("FerrumOS: preemptive round-robin order OK\n");

        if a <= 1_000 || b <= 1_001_000 {
            serial_write("FerrumOS: preemptive tasks did not both progress\n");
            return false;
        }
        serial_write("FerrumOS: preemptive tasks both progressed OK\n");

        // Clean stop: with preemption disabled the timer must keep
        // ticking but neither worker may run again.
        let stop_ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
        asm!("sti", options(nomem, nostack));
        loop {
            let ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
            if ticks.wrapping_sub(stop_ticks) >= 20 {
                break;
            }
            asm!("hlt", options(nomem, nostack));
        }
        asm!("cli", options(nomem, nostack));
        let a_after = core::ptr::addr_of!(PREEMPT_A_COUNT).read_volatile();
        let b_after = core::ptr::addr_of!(PREEMPT_B_COUNT).read_volatile();
        let switches_after = core::ptr::addr_of!(ferrum_switch_count).read_volatile();
        if a_after != a || b_after != b || switches_after != switches {
            serial_write("FerrumOS: preemptive scheduler did not stop cleanly\n");
            return false;
        }
        serial_write("FerrumOS: preemptive scheduler stopped cleanly OK\n");
        serial_write("FerrumOS: unit-014 verified\n");
        true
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
    image_handle: *mut core::ffi::c_void,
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
    if !memory_check(system_table) {
        debug_exit(0x11);
        halt_loop()
    }
    if !scheduler_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !syscall_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !filesystem_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !shell_check(system_table) {
        debug_exit(0x11);
        halt_loop()
    }
    if !network_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !desktop_check(system_table) {
        debug_exit(0x11);
        halt_loop()
    }
    if !exit_boot_services_check(image_handle, system_table) {
        debug_exit(0x11);
        halt_loop()
    }
    if !pit_timer_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !ps2_keyboard_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !heap_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !paging_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !preemptive_scheduler_check() {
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
