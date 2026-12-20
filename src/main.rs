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

/// System call numbers: the Linux x86_64 numbering, so a program
/// written against Linux numbers reaches the same call in FerrumOS.
const SYS_READ: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_OPEN: u64 = 2;
const SYS_CLOSE: u64 = 3;
const SYS_STAT: u64 = 4;
const SYS_FSTAT: u64 = 5;
const SYS_POLL: u64 = 7;
const SYS_LSEEK: u64 = 8;
const SYS_SELECT: u64 = 23;
const SYS_PSELECT6: u64 = 270;
const SYS_PPOLL: u64 = 271;
const SYS_PIPE: u64 = 22;
const SYS_FCNTL: u64 = 72;
const SYS_PIPE2: u64 = 293;
const SYS_EPOLL_CREATE: u64 = 213;
const SYS_EPOLL_WAIT: u64 = 232;
const SYS_EPOLL_CTL: u64 = 233;
const SYS_EPOLL_PWAIT: u64 = 281;
const SYS_EPOLL_CREATE1: u64 = 291;
const SYS_EVENTFD: u64 = 284;
const SYS_EVENTFD2: u64 = 290;
const SYS_TIMERFD_CREATE: u64 = 283;
const SYS_TIMERFD_SETTIME: u64 = 286;
const SYS_TIMERFD_GETTIME: u64 = 287;
const SYS_SIGNALFD: u64 = 282;
const SYS_SIGNALFD4: u64 = 289;
const SYS_BRK: u64 = 12;
const SYS_RT_SIGACTION: u64 = 13;
const SYS_RT_SIGPROCMASK: u64 = 14;
const SYS_RT_SIGRETURN: u64 = 15;
const SYS_PAUSE: u64 = 34;
const SYS_SCHED_YIELD: u64 = 24;
const SYS_DUP: u64 = 32;
const SYS_DUP2: u64 = 33;
const SYS_GETPID: u64 = 39;
const SYS_FORK: u64 = 57;
const SYS_EXECVE: u64 = 59;
const SYS_WAIT4: u64 = 61;
const SYS_KILL: u64 = 62;
const SYS_UNAME: u64 = 63;
const SYS_GETCWD: u64 = 79;
const SYS_CHDIR: u64 = 80;
const SYS_MKDIR: u64 = 83;
const SYS_RMDIR: u64 = 84;
const SYS_UNLINK: u64 = 87;
const SYS_GETUID: u64 = 102;
const SYS_TKILL: u64 = 200;
const SYS_TGKILL: u64 = 234;
const SYS_GETGID: u64 = 104;
const SYS_GETEUID: u64 = 107;
const SYS_GETEGID: u64 = 108;
const SYS_GETPPID: u64 = 110;
const SYS_GETTID: u64 = 186;
const SYS_GETDENTS64: u64 = 217;
const SYS_CLOCK_GETTIME: u64 = 228;
const SYS_EXIT: u64 = 60;
const SYS_EXIT_GROUP: u64 = 231;

/// Linux errno values. A failing syscall returns the negated errno,
/// exactly as the Linux kernel returns it in rax.
const ENOENT: i64 = 2;
const ESRCH: i64 = 3;
const EINTR: i64 = 4;
const ENOEXEC: i64 = 8;
const ECHILD: i64 = 10;
const EAGAIN: i64 = 11;
const EACCES: i64 = 13;
const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const EBUSY: i64 = 16;
const EEXIST: i64 = 17;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const ENOSPC: i64 = 28;
const ESPIPE: i64 = 29;
const ERANGE: i64 = 34;
const ENAMETOOLONG: i64 = 36;
const E2BIG: i64 = 7;
const ENOSYS: i64 = 38;
const ENOTEMPTY: i64 = 39;
const EMFILE: i64 = 24;
const ENFILE: i64 = 23;
const EPIPE: i64 = 32;
const EPERM: i64 = 1;
const ELOOP: i64 = 40;

/// Open flags (Linux values).
const O_ACCMODE: u64 = 0o3;
const O_RDONLY: u64 = 0;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;
const O_DIRECTORY: u64 = 0o200000;
const O_NONBLOCK: u64 = 0o4000;
const O_DIRECT: u64 = 0o40000;
const O_CLOEXEC: u64 = 0o2000000;

const SYS_MAX_FILES: usize = 16;
const SYS_MAX_FDS: usize = 16;
const SYS_PATH_MAX: usize = 64;
const SYS_FILE_MAX: usize = 512;
const SYS_BRK_MAX: usize = 65_536;
/// Pipes (unit-025, capacity unit-028): one byte ring per pipe
/// with the Linux default capacity of 64 KiB. F_SETPIPE_SZ may
/// resize it between one page and PIPE_MAX_CAP, the Linux
/// default /proc/sys/fs/pipe-max-size, rounding the request up
/// to a power of two exactly as Linux does. Atomic writes up
/// to PIPE_BUF, blocking, EOF and SIGPIPE match Linux.
const MAX_PIPES: usize = 8;
const PIPE_DEFAULT_CAP: usize = 65_536;
const PIPE_MAX_CAP: usize = 1_048_576;
const PIPE_BUF: usize = 4096;

/// Readiness (unit-026): Linux poll event bits. POLLERR, POLLHUP
/// and POLLNVAL are reported whether or not they were requested,
/// exactly as on Linux; the rest are reported only when asked
/// for. A poll array may hold at most MAX_POLL_FDS entries (the
/// role RLIMIT_NOFILE plays on Linux: more is -EINVAL), and a
/// select may name at most FD_SETSIZE descriptors.
const POLLIN: u16 = 0x0001;
const POLLPRI: u16 = 0x0002;
const POLLOUT: u16 = 0x0004;
const POLLERR: u16 = 0x0008;
const POLLHUP: u16 = 0x0010;
const POLLNVAL: u16 = 0x0020;
const POLLRDNORM: u16 = 0x0040;
const POLLWRNORM: u16 = 0x0100;
const MAX_POLL_FDS: usize = 64;
const FD_SETSIZE: u64 = 1024;

/// Epoll (unit-027): Linux event bits (the poll bits plus the
/// epoll-only flags), the ctl operations, and the instance and
/// entry limits (the role /proc/sys/fs/epoll/max_user_watches
/// and RLIMIT_NOFILE play on Linux: a full instance is
/// -ENOSPC, no free instance or descriptor is -ENFILE/-EMFILE).
/// `struct epoll_event` is packed on x86_64: a u32 events field
/// and the u64 data field at offset 4, 12 bytes in all. Nesting
/// epoll instances inside each other is allowed to the Linux
/// depth of five; a loop or a deeper nest is -ELOOP.
const EPOLLIN: u32 = 0x0000_0001;
const EPOLLPRI: u32 = 0x0000_0002;
const EPOLLOUT: u32 = 0x0000_0004;
const EPOLLERR: u32 = 0x0000_0008;
const EPOLLHUP: u32 = 0x0000_0010;
const EPOLLRDNORM: u32 = 0x0000_0040;
const EPOLLWRNORM: u32 = 0x0000_0100;
const EPOLLRDHUP: u32 = 0x0000_2000;
const EPOLLEXCLUSIVE: u32 = 0x1000_0000;
const EPOLLWAKEUP: u32 = 0x2000_0000;
const EPOLLONESHOT: u32 = 0x4000_0000;
const EPOLLET: u32 = 0x8000_0000;
const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;
const MAX_EPOLL_INSTANCES: usize = 8;
const MAX_EPOLL_ENTRIES: usize = 16;
const EPOLL_MAX_NEST: usize = 5;
/// Linux caps maxevents at INT_MAX / sizeof(struct epoll_event).
const EPOLL_MAX_EVENTS: i64 = i32::MAX as i64 / 12;

/// Eventfd (unit-029): a u64 counter behind a descriptor.
/// The counter caps at EVENTFD_MAX (2^64 - 2); a write that
/// would pass it blocks (or -EAGAIN), writing 2^64 - 1 itself
/// is -EINVAL, and a read returns the whole counter (one in
/// semaphore mode) and resets it. The initial value is an
/// unsigned int, truncated exactly as the Linux syscall
/// signature truncates it.
const EFD_SEMAPHORE: u64 = 1;
const MAX_EVENTFDS: usize = 8;
const EVENTFD_MAX: u64 = u64::MAX - 1;

/// Timerfd (unit-030): a timer behind a descriptor, read as
/// a u64 count of expirations. CLOCK_REALTIME,
/// CLOCK_MONOTONIC and CLOCK_BOOTTIME are accepted and all
/// run on the 100 Hz PIT tick clock (FerrumOS has no wall
/// clock or suspend yet, so the three bases coincide); the
/// alarm clocks are -EPERM, as on a host without
/// CAP_WAKE_ALARM, and every other clock is -EINVAL.
/// TFD_TIMER_CANCEL_ON_SET is accepted as on Linux; with no
/// clock setting it never cancels. Times are tick-quantised:
/// a deadline is the first tick at or after the requested
/// time, exactly as readiness timeouts are measured.
const TFD_TIMER_ABSTIME: u64 = 1;
const TFD_TIMER_CANCEL_ON_SET: u64 = 2;
const MAX_TIMERFDS: usize = 8;
/// Linux caps a timerfd interval (and the remaining time it
/// reports) at KTIME_MAX, i64::MAX nanoseconds.
const TIMERFD_MAX_NS: u64 = i64::MAX as u64;

/// Signalfd (unit-031): pending signals behind a descriptor,
/// read as 128-byte `struct signalfd_siginfo` records. The
/// mask is the full 64-bit sigset Linux copies in; FerrumOS
/// signals are 1..=31, so bits above that (real-time signals,
/// SIGKILL, SIGSTOP) are accepted in the mask exactly as on
/// Linux and simply never become readable. SFD_NONBLOCK and
/// SFD_CLOEXEC are the O_NONBLOCK and O_CLOEXEC values.
const MAX_SIGNALFDS: usize = 8;
const SIGNALFD_SIGINFO_SIZE: usize = 128;

/// One file or directory behind the syscall interface. Files are
/// addressed by their normalised absolute path.
#[derive(Clone, Copy)]
struct SysFile {
    used: bool,
    deleted: bool,
    is_dir: bool,
    open_count: u32,
    perm: u32,
    path: [u8; SYS_PATH_MAX],
    path_len: usize,
    data: [u8; SYS_FILE_MAX],
    len: usize,
}

impl SysFile {
    const fn empty() -> Self {
        SysFile {
            used: false,
            deleted: false,
            is_dir: false,
            open_count: 0,
            perm: 0,
            path: [0; SYS_PATH_MAX],
            path_len: 0,
            data: [0; SYS_FILE_MAX],
            len: 0,
        }
    }
    fn path_is(&self, path: &[u8]) -> bool {
        self.used && !self.deleted && &self.path[..self.path_len] == path
    }
}

/// One open file description. Several descriptors (after dup) share
/// one description, and therefore share the file offset, as on Linux.
/// What an open description points at (unit-025 adds pipes).
const DESC_FILE: u8 = 0;
const DESC_PIPE_READ: u8 = 1;
const DESC_PIPE_WRITE: u8 = 2;
const DESC_EPOLL: u8 = 3;
const DESC_EVENTFD: u8 = 4;
const DESC_TIMERFD: u8 = 5;
const DESC_SIGNALFD: u8 = 6;

#[derive(Clone, Copy)]
struct OpenDesc {
    used: bool,
    refs: u32,
    file: usize,
    offset: usize,
    access: u64,
    append: bool,
    kind: u8,
    pipe: usize,
    /// Epoll instance index, when kind is DESC_EPOLL (unit-027).
    epoll: usize,
    /// Eventfd index, when kind is DESC_EVENTFD (unit-029).
    eventfd: usize,
    /// Timerfd index, when kind is DESC_TIMERFD (unit-030).
    timerfd: usize,
    /// Signalfd index, when kind is DESC_SIGNALFD (unit-031).
    signalfd: usize,
    nonblock: bool,
    /// O_DIRECT packet mode, on a pipe write end (unit-025).
    direct: bool,
}

impl OpenDesc {
    const fn empty() -> Self {
        OpenDesc {
            used: false,
            refs: 0,
            file: 0,
            offset: 0,
            access: 0,
            append: false,
            kind: DESC_FILE,
            pipe: 0,
            epoll: 0,
            eventfd: 0,
            timerfd: 0,
            signalfd: 0,
            nonblock: false,
            direct: false,
        }
    }
}

/// One pipe (unit-025): a byte ring plus, for O_DIRECT packet
/// mode, a bitmap marking the last byte of each packet in the
/// ring, so a read returns at most one packet and discards the
/// rest of it, as on Linux.
#[derive(Clone, Copy)]
struct Pipe {
    used: bool,
    packet: bool,
    head: usize,
    len: usize,
    /// Logical capacity (unit-028): the ring wraps at `cap`,
    /// which F_SETPIPE_SZ may move between one page and
    /// PIPE_MAX_CAP; the storage behind it is PIPE_MAX_CAP.
    cap: usize,
    /// Readiness generations (unit-027): `read_gen` moves when
    /// a reader may newly wake (data written, last writer
    /// closed), `write_gen` when a writer may (space freed,
    /// last reader closed, capacity grown). Edge-triggered
    /// epoll entries compare against them, so a second write
    /// to an undrained pipe is a new edge, as on Linux, while
    /// draining alone is not.
    read_gen: u64,
    write_gen: u64,
    buf: [u8; PIPE_MAX_CAP],
    pkt_end: [u64; PIPE_MAX_CAP / 64],
}

impl Pipe {
    const fn empty() -> Self {
        Pipe {
            used: false,
            packet: false,
            head: 0,
            len: 0,
            cap: PIPE_DEFAULT_CAP,
            read_gen: 0,
            write_gen: 0,
            buf: [0; PIPE_MAX_CAP],
            pkt_end: [0; PIPE_MAX_CAP / 64],
        }
    }

    /// Return to the empty, default-capacity state without
    /// materialising a whole Pipe value: at PIPE_MAX_CAP
    /// storage that temporary would not fit any kernel stack.
    /// Stale bytes in `buf` are unreachable while `len` is 0.
    fn reset(&mut self) {
        self.used = false;
        self.packet = false;
        self.head = 0;
        self.len = 0;
        self.cap = PIPE_DEFAULT_CAP;
        self.read_gen = 0;
        self.write_gen = 0;
        self.pkt_end.fill(0);
    }
}

/// Scratch for F_SETPIPE_SZ (unit-028): resizing relinearises
/// the ring through here so the bytes and packet-end marks
/// keep their order whatever the old head position was. The
/// kernel is single-threaded and interrupt handlers never
/// touch pipes, so one shared scratch is safe.
static mut PIPE_RESIZE_BUF: [u8; PIPE_MAX_CAP] = [0; PIPE_MAX_CAP];
static mut PIPE_RESIZE_PKT: [u64; PIPE_MAX_CAP / 64] =
    [0; PIPE_MAX_CAP / 64];

/// One epoll interest (unit-027): the descriptor number it was
/// registered with and the open description behind it (the
/// Linux (file, fd) key, so a dup of the same description under
/// another number is a separate interest, and closing the
/// registered number while a dup lives keeps the interest).
/// `target` is a description index, or -2/-3 for stdin/console.
/// `disabled` is the EPOLLONESHOT latch, cleared by
/// EPOLL_CTL_MOD; `et_ready`/`et_gen` remember the last
/// edge-triggered delivery, so an undrained descriptor is not
/// reported twice until a new edge (a generation move) arrives.
#[derive(Clone, Copy)]
struct EpollEntry {
    used: bool,
    fd: i32,
    target: i32,
    events: u32,
    data: u64,
    disabled: bool,
    et_ready: bool,
    et_gen: u64,
}

impl EpollEntry {
    const fn empty() -> Self {
        EpollEntry {
            used: false,
            fd: -1,
            target: -1,
            events: 0,
            data: 0,
            disabled: false,
            et_ready: false,
            et_gen: 0,
        }
    }
}

/// One epoll instance (unit-027): its interest list. The
/// instance lives behind an open description, so dup and fork
/// share it and it is freed when the last descriptor closes,
/// exactly as on Linux.
#[derive(Clone, Copy)]
struct EpollInstance {
    used: bool,
    entries: [EpollEntry; MAX_EPOLL_ENTRIES],
    /// Where the next collect starts: delivered interests
    /// rotate to the back of the ready list, as on Linux, so
    /// repeated maxevents=1 waits walk the ready set instead
    /// of returning the same interest forever.
    cursor: usize,
}

impl EpollInstance {
    const fn empty() -> Self {
        EpollInstance {
            used: false,
            entries: [EpollEntry::empty(); MAX_EPOLL_ENTRIES],
            cursor: 0,
        }
    }
}

/// One eventfd (unit-029): the counter and its mode, plus the
/// per-direction readiness generations edge-triggered epoll
/// compares against: `read_gen` moves on every successful
/// write (even of zero, as on Linux), `write_gen` on every
/// successful read, so a partial semaphore drain is no new
/// readable edge and a small write is no new writable edge.
#[derive(Clone, Copy)]
struct EventFd {
    used: bool,
    counter: u64,
    semaphore: bool,
    read_gen: u64,
    write_gen: u64,
}

impl EventFd {
    const fn empty() -> Self {
        EventFd {
            used: false,
            counter: 0,
            semaphore: false,
            read_gen: 0,
            write_gen: 0,
        }
    }
}

/// One timerfd (unit-030): the next deadline in PIT ticks,
/// the periodic interval (nanoseconds as set, capped at
/// TIMERFD_MAX_NS, and in whole ticks for accrual), and the
/// expirations not yet read. Expirations accrue lazily
/// against the tick clock whenever the timer is touched;
/// `read_gen` moves only when the pending count leaves zero,
/// so an undrained periodic timer is one edge-triggered
/// epoll edge however often it expires, and draining (or
/// re-arming) makes the next expiry a new edge, as on Linux.
#[derive(Clone, Copy)]
struct TimerFd {
    used: bool,
    armed: bool,
    deadline_tick: u64,
    interval_ns: u64,
    interval_ticks: u64,
    pending: u64,
    read_gen: u64,
}

impl TimerFd {
    const fn empty() -> Self {
        TimerFd {
            used: false,
            armed: false,
            deadline_tick: 0,
            interval_ns: 0,
            interval_ticks: 0,
            pending: 0,
            read_gen: 0,
        }
    }

    /// Expirations due by tick `now` that have not accrued
    /// yet: one for a one-shot timer, and one per interval
    /// since the deadline for a periodic timer.
    fn due(&self, now: u64) -> u64 {
        if !self.armed || now < self.deadline_tick {
            return 0;
        }
        match (now - self.deadline_tick).checked_div(self.interval_ticks) {
            Some(periods) => periods + 1,
            None => 1,
        }
    }

    /// Pending expirations including those due by `now`,
    /// without mutating: poll and epoll readiness read this.
    fn pending_at(&self, now: u64) -> u64 {
        self.pending.saturating_add(self.due(now))
    }

    /// Accrue expirations due by `now` into `pending`,
    /// advancing a periodic deadline past `now` and disarming
    /// a one-shot timer. Returns true when the pending count
    /// left zero, the transition that wakes readers and is a
    /// new edge-triggered edge.
    fn accrue(&mut self, now: u64) -> bool {
        let due = self.due(now);
        if due == 0 {
            return false;
        }
        let woke = self.pending == 0;
        if woke {
            self.read_gen += 1;
        }
        self.pending = self.pending.saturating_add(due);
        if self.interval_ticks == 0 {
            self.armed = false;
        } else {
            self.deadline_tick = self
                .deadline_tick
                .saturating_add(due.saturating_mul(self.interval_ticks));
        }
        woke
    }

    /// (interval, remaining) in nanoseconds as
    /// timerfd_gettime and timerfd_settime's old value report
    /// them: the interval as set, and the time to the next
    /// expiry (zero when disarmed, even with expirations
    /// pending; a periodic timer with pending expirations
    /// reports the time to its next one), both capped at
    /// TIMERFD_MAX_NS as on Linux. Call after `accrue`.
    fn report(&self, now: u64) -> (u64, u64) {
        if !self.armed {
            return (0, 0);
        }
        let remaining = self
            .deadline_tick
            .saturating_sub(now)
            .saturating_mul(10_000_000)
            .min(TIMERFD_MAX_NS);
        (self.interval_ns, remaining)
    }
}

/// One signalfd (unit-031): the signal mask it accepts and
/// the readiness generation edge-triggered epoll compares
/// against. The pending signals themselves live per process
/// (unit-024), so an inherited or dup'd signalfd reads the
/// reading process's pending pool, as on Linux. `read_gen`
/// moves when a signal in the mask newly becomes pending,
/// or when a mask update newly includes a pending signal:
/// a second signal while undrained is a new edge, a partial
/// drain or a coalesced re-send is not, as on Linux.
#[derive(Clone, Copy)]
struct SignalFd {
    used: bool,
    mask: u64,
    read_gen: u64,
}

impl SignalFd {
    const fn empty() -> Self {
        SignalFd {
            used: false,
            mask: 0,
            read_gen: 0,
        }
    }
}

/// One `struct signalfd_siginfo` record (unit-031), 128
/// bytes: signo at 0, errno at 4 (always 0), code at 8
/// (SI_USER for kill, SI_TKILL for tkill/tgkill, CLD_* for
/// SIGCHLD), sender pid at 12, uid at 16 (0, the only uid
/// FerrumOS has), and the SIGCHLD status at 40; every other
/// field and the pad are zero, as on Linux for these signals.
fn signalfd_record(sig: u64, code: i32, pid: u64, status: i32) -> [u8; 128] {
    let mut record = [0u8; SIGNALFD_SIGINFO_SIZE];
    record[0..4].copy_from_slice(&(sig as u32).to_le_bytes());
    record[8..12].copy_from_slice(&code.to_le_bytes());
    record[12..16].copy_from_slice(&(pid as u32).to_le_bytes());
    record[40..44].copy_from_slice(&status.to_le_bytes());
    record
}

/// Kernel state behind the syscall ABI: files, descriptors, the
/// current directory and the program break arena.
struct SyscallState {
    files: [SysFile; SYS_MAX_FILES],
    descs: [OpenDesc; SYS_MAX_FDS],
    /// Descriptor table: -1 closed, -2 stdin, -3 console output,
    /// otherwise an index into `descs`.
    fds: [i32; SYS_MAX_FDS],
    /// FD_CLOEXEC per descriptor (unit-025): a property of the
    /// descriptor, not of the description dup shares.
    fd_cloexec: [bool; SYS_MAX_FDS],
    pipes: [Pipe; MAX_PIPES],
    epolls: [EpollInstance; MAX_EPOLL_INSTANCES],
    eventfds: [EventFd; MAX_EVENTFDS],
    timerfds: [TimerFd; MAX_TIMERFDS],
    signalfds: [SignalFd; MAX_SIGNALFDS],
    /// EPOLLEXCLUSIVE claims (unit-027): (target, generation,
    /// instance) of the last exclusive delivery for a target,
    /// so a second instance watching the same descriptor
    /// exclusively is not woken for the same edge. The claim
    /// ring is overwritten oldest-first.
    exclusive_claims: [(i32, u64, usize); MAX_EPOLL_ENTRIES],
    exclusive_next: usize,
    cwd: [u8; SYS_PATH_MAX],
    cwd_len: usize,
    brk_arena: [u8; SYS_BRK_MAX],
    brk_len: usize,
}

impl SyscallState {
    const fn new() -> Self {
        let mut files = [SysFile::empty(); SYS_MAX_FILES];
        files[0].used = true;
        files[0].is_dir = true;
        files[0].perm = 0o755;
        files[0].path[0] = b'/';
        files[0].path_len = 1;
        let mut cwd = [0u8; SYS_PATH_MAX];
        cwd[0] = b'/';
        SyscallState {
            files,
            descs: [OpenDesc::empty(); SYS_MAX_FDS],
            fds: [-2, -3, -3, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            fd_cloexec: [false; SYS_MAX_FDS],
            pipes: [Pipe::empty(); MAX_PIPES],
            epolls: [EpollInstance::empty(); MAX_EPOLL_INSTANCES],
            eventfds: [EventFd::empty(); MAX_EVENTFDS],
            timerfds: [TimerFd::empty(); MAX_TIMERFDS],
            signalfds: [SignalFd::empty(); MAX_SIGNALFDS],
            exclusive_claims: [(-1, 0, usize::MAX); MAX_EPOLL_ENTRIES],
            exclusive_next: 0,
            cwd,
            cwd_len: 1,
            brk_arena: [0; SYS_BRK_MAX],
            brk_len: 0,
        }
    }

    fn find(&self, path: &[u8]) -> Option<usize> {
        self.files.iter().position(|file| file.path_is(path))
    }

    /// The parent directory of `path` must exist and be a directory.
    fn check_parent(&self, path: &[u8]) -> Result<(), i64> {
        let mut slash = 0;
        for (i, &byte) in path.iter().enumerate() {
            if byte == b'/' {
                slash = i;
            }
        }
        let parent = if slash == 0 { &path[..1] } else { &path[..slash] };
        match self.find(parent) {
            None => Err(-ENOENT),
            Some(idx) if !self.files[idx].is_dir => Err(-ENOTDIR),
            Some(_) => Ok(()),
        }
    }

    fn create(&mut self, path: &[u8], is_dir: bool, perm: u32) -> Result<usize, i64> {
        self.check_parent(path)?;
        let slot = self.files.iter().position(|file| !file.used).ok_or(-ENOSPC)?;
        let file = &mut self.files[slot];
        *file = SysFile::empty();
        file.used = true;
        file.is_dir = is_dir;
        file.perm = perm & 0o7777;
        file.path[..path.len()].copy_from_slice(path);
        file.path_len = path.len();
        Ok(slot)
    }

    /// Lowest free descriptor at or above `min_fd` (fcntl
    /// F_DUPFD), with the given close-on-exec flag.
    fn alloc_fd_from(
        &mut self,
        desc: usize,
        min_fd: usize,
        cloexec: bool,
    ) -> Result<i64, i64> {
        for fd in min_fd..SYS_MAX_FDS {
            if self.fds[fd] == -1 {
                self.fds[fd] = desc as i32;
                self.fd_cloexec[fd] = cloexec;
                return Ok(fd as i64);
            }
        }
        Err(-EMFILE)
    }

    /// Open read/write references to pipe `idx`, counting every
    /// descriptor reference (dup and fork each take one), which
    /// is what decides EOF and SIGPIPE on Linux.
    fn pipe_refs(&self, idx: usize) -> (u32, u32) {
        let mut readers = 0;
        let mut writers = 0;
        for desc in &self.descs {
            if desc.used && desc.pipe == idx {
                match desc.kind {
                    DESC_PIPE_READ => readers += desc.refs,
                    DESC_PIPE_WRITE => writers += desc.refs,
                    _ => {}
                }
            }
        }
        (readers, writers)
    }

    fn desc_of(&self, fd: u64) -> Result<usize, i64> {
        if fd >= SYS_MAX_FDS as u64 || self.fds[fd as usize] < 0 {
            return Err(-EBADF);
        }
        Ok(self.fds[fd as usize] as usize)
    }

    fn close_fd(&mut self, fd: u64) -> i64 {
        if fd >= SYS_MAX_FDS as u64 || self.fds[fd as usize] == -1 {
            return -EBADF;
        }
        let slot = self.fds[fd as usize];
        self.fds[fd as usize] = -1;
        self.fd_cloexec[fd as usize] = false;
        if slot >= 0 {
            let desc = &mut self.descs[slot as usize];
            desc.refs -= 1;
            let kind = desc.kind;
            let pipe_idx = desc.pipe;
            let epoll_idx = desc.epoll;
            if desc.refs == 0 {
                desc.used = false;
                if kind == DESC_FILE {
                    let file_idx = desc.file;
                    let file = &mut self.files[file_idx];
                    file.open_count -= 1;
                    if file.deleted && file.open_count == 0 {
                        file.used = false;
                    }
                }
                // The last descriptor of a watched description
                // removes its epoll interests everywhere, and
                // the last descriptor of an epoll instance
                // frees the instance, as on Linux (unit-027).
                // A dup still holding the description keeps
                // both alive, so this runs only at refs == 0.
                for instance in &mut self.epolls {
                    for entry in &mut instance.entries {
                        if entry.used && entry.target == slot {
                            entry.used = false;
                        }
                    }
                }
                if kind == DESC_EPOLL {
                    self.epolls[epoll_idx] = EpollInstance::empty();
                }
                if kind == DESC_EVENTFD {
                    let eventfd_idx = desc.eventfd;
                    self.eventfds[eventfd_idx] = EventFd::empty();
                }
                if kind == DESC_TIMERFD {
                    let timerfd_idx = desc.timerfd;
                    self.timerfds[timerfd_idx] = TimerFd::empty();
                }
                if kind == DESC_SIGNALFD {
                    let signalfd_idx = desc.signalfd;
                    self.signalfds[signalfd_idx] = SignalFd::empty();
                }
            }
            if kind == DESC_PIPE_READ || kind == DESC_PIPE_WRITE {
                // The last description of a pipe frees it; any
                // close can turn a blocked read into EOF or a
                // blocked write into SIGPIPE, so wake them all
                // to re-try (unit-025). The generation move is
                // the edge epoll reports for EOF/EPOLLERR.
                if kind == DESC_PIPE_WRITE {
                    self.pipes[pipe_idx].read_gen += 1;
                } else {
                    self.pipes[pipe_idx].write_gen += 1;
                }
                let still_open = self.descs.iter().any(|desc| {
                    desc.used
                        && (desc.kind == DESC_PIPE_READ
                            || desc.kind == DESC_PIPE_WRITE)
                        && desc.pipe == pipe_idx
                });
                if !still_open {
                    self.pipes[pipe_idx].reset();
                }
            }
            // Any close can change readiness (EOF, an interest
            // removed, an instance freed): wake every waiter
            // to re-try against the new state.
            wake_pipe_waiters();
        }
        0
    }
}

/// The syscall state of the process currently running. The file
/// table is shared by every process (one filesystem); the
/// descriptor table and current directory are saved and restored
/// per process by the unit-023 process model, so fork duplicates
/// them and execve preserves them, as on Linux.
static mut SYSCALL_STATE: SyscallState = SyscallState::new();

/// Identity of the process currently running, for getpid and
/// getppid. The kernel's own checks run as pid 1 with no parent.
static mut CURRENT_PID: u64 = 1;
static mut CURRENT_PPID: u64 = 0;

/// Copy a NUL-terminated user string into `out`, returning its length.
fn read_cstr(ptr: u64, out: &mut [u8; 128]) -> Result<usize, i64> {
    if ptr == 0 {
        return Err(-EFAULT);
    }
    let mut len = 0;
    loop {
        // SAFETY: the caller passes a user string pointer; the kernel
        // reads at most 128 bytes and stops at the NUL terminator.
        let byte = unsafe { (ptr as *const u8).add(len).read() };
        if byte == 0 {
            return Ok(len);
        }
        if len >= out.len() {
            return Err(-ENAMETOOLONG);
        }
        out[len] = byte;
        len += 1;
    }
}

/// Resolve a user path against the current directory into a
/// normalised absolute path in `out`, returning its length.
/// `.` and `..` components are folded the way Linux folds them.
fn resolve_path(state: &SyscallState, ptr: u64, out: &mut [u8; SYS_PATH_MAX]) -> Result<usize, i64> {
    let mut raw = [0u8; 128];
    let raw_len = read_cstr(ptr, &mut raw)?;
    resolve_path_bytes(state, &raw[..raw_len], out)
}

/// The path folding itself, on bytes already copied from the
/// caller. execve (unit-023) copies its path through the user
/// page tables first, then resolves it here.
fn resolve_path_bytes(
    state: &SyscallState,
    raw: &[u8],
    out: &mut [u8; SYS_PATH_MAX],
) -> Result<usize, i64> {
    if raw.is_empty() {
        return Err(-ENOENT);
    }
    let mut len;
    if raw[0] == b'/' {
        out[0] = b'/';
        len = 1;
    } else {
        out[..state.cwd_len].copy_from_slice(&state.cwd[..state.cwd_len]);
        len = state.cwd_len;
    }
    for component in raw.split(|&byte| byte == b'/') {
        if component.is_empty() || component == b"." {
            continue;
        }
        if component == b".." {
            if len > 1 {
                let mut slash = len - 1;
                while slash > 0 && out[slash] != b'/' {
                    slash -= 1;
                }
                len = if slash == 0 { 1 } else { slash };
            }
            continue;
        }
        let needed = len + if len > 1 { 1 } else { 0 } + component.len();
        if needed > SYS_PATH_MAX {
            return Err(-ENAMETOOLONG);
        }
        if len > 1 {
            out[len] = b'/';
            len += 1;
        }
        out[len..len + component.len()].copy_from_slice(component);
        len += component.len();
    }
    Ok(len)
}

/// Fill a Linux x86_64 `struct stat` (144 bytes) at `ptr`.
fn fill_stat(ptr: u64, mode: u32, size: i64, ino: u64) -> i64 {
    if ptr == 0 {
        return -EFAULT;
    }
    // SAFETY: the caller passes a writable struct stat buffer; the
    // kernel writes exactly the 144 bytes of the Linux layout.
    unsafe {
        let base = ptr as *mut u8;
        core::ptr::write_bytes(base, 0, 144);
        (base as *mut u64).write_unaligned(1); // st_dev
        (base.add(8) as *mut u64).write_unaligned(ino); // st_ino
        (base.add(16) as *mut u64).write_unaligned(1); // st_nlink
        (base.add(24) as *mut u32).write_unaligned(mode); // st_mode
        (base.add(48) as *mut i64).write_unaligned(size); // st_size
        (base.add(56) as *mut i64).write_unaligned(512); // st_blksize
        (base.add(64) as *mut i64).write_unaligned((size + 511) / 512); // st_blocks
    }
    0
}

/// Fill a Linux `struct utsname` (six 65-byte fields) at `ptr`.
fn fill_uname(ptr: u64) -> i64 {
    if ptr == 0 {
        return -EFAULT;
    }
    let fields: [&[u8]; 6] = [
        b"FerrumOS",
        b"ferrum",
        b"0.1.0",
        b"#1 FerrumOS",
        b"x86_64",
        b"(none)",
    ];
    // SAFETY: the caller passes a writable struct utsname buffer;
    // the kernel writes exactly 6 * 65 bytes.
    unsafe {
        let base = ptr as *mut u8;
        core::ptr::write_bytes(base, 0, 6 * 65);
        for (i, field) in fields.iter().enumerate() {
            core::ptr::copy_nonoverlapping(field.as_ptr(), base.add(i * 65), field.len());
        }
    }
    0
}


/// Outcome of one read or write attempt (unit-025): completed
/// with the Linux return value, or it would block and the
/// process scheduler must park the caller until a peer acts.
enum IoOutcome {
    Done(i64),
    WouldBlock,
}

/// Read from `fd`, copying out through `out(offset, bytes)`,
/// which returns false on a bad user buffer. The same core
/// serves the direct dispatch (kernel and non-scheduler user
/// calls, copying to the raw pointer) and the process
/// scheduler (copying through the user page tables), so file
/// and pipe semantics cannot drift apart.
fn do_read(
    state: &mut SyscallState,
    fd: u64,
    count: usize,
    out: &mut dyn FnMut(usize, &[u8]) -> bool,
    proc: Option<usize>,
) -> IoOutcome {
    if fd < SYS_MAX_FDS as u64 && state.fds[fd as usize] == -2 {
        return IoOutcome::Done(0); // stdin: no input queued, EOF.
    }
    let desc_idx = match state.desc_of(fd) {
        Ok(idx) => idx,
        Err(err) => return IoOutcome::Done(err),
    };
    let desc = state.descs[desc_idx];
    if desc.access == O_WRONLY {
        return IoOutcome::Done(-EBADF);
    }
    if desc.kind == DESC_EVENTFD {
        // Eventfd read (unit-029): fewer than 8 bytes is
        // -EINVAL, an empty counter blocks or -EAGAIN (that
        // error comes before any buffer fault, as on Linux),
        // and a successful read takes the whole counter, or
        // one in semaphore mode. The counter is taken before
        // the copy out, so a faulting buffer is -EFAULT and
        // the value is lost, exactly as on Linux.
        if count < 8 {
            return IoOutcome::Done(-EINVAL);
        }
        let eventfd = &mut state.eventfds[desc.eventfd];
        if eventfd.counter == 0 {
            if desc.nonblock {
                return IoOutcome::Done(-EAGAIN);
            }
            return IoOutcome::WouldBlock;
        }
        let value = if eventfd.semaphore {
            eventfd.counter -= 1;
            1
        } else {
            let value = eventfd.counter;
            eventfd.counter = 0;
            value
        };
        eventfd.write_gen += 1;
        // Freed counter space may let a blocked writer proceed.
        wake_pipe_waiters();
        if !out(0, &value.to_le_bytes()) {
            return IoOutcome::Done(-EFAULT);
        }
        return IoOutcome::Done(8);
    }
    if desc.kind == DESC_TIMERFD {
        // Timerfd read (unit-030): fewer than 8 bytes is
        // -EINVAL, no expirations blocks or -EAGAIN (that
        // error comes before any buffer fault, as on Linux),
        // and a successful read takes every pending
        // expiration. The count is taken before the copy
        // out, so a faulting buffer is -EFAULT and the
        // expirations are lost, exactly as on Linux.
        if count < 8 {
            return IoOutcome::Done(-EINVAL);
        }
        let timer = &mut state.timerfds[desc.timerfd];
        timer.accrue(ticks_now());
        if timer.pending == 0 {
            if desc.nonblock {
                return IoOutcome::Done(-EAGAIN);
            }
            return IoOutcome::WouldBlock;
        }
        let value = timer.pending;
        timer.pending = 0;
        if !out(0, &value.to_le_bytes()) {
            return IoOutcome::Done(-EFAULT);
        }
        return IoOutcome::Done(8);
    }
    if desc.kind == DESC_SIGNALFD {
        // Signalfd read (unit-031): fewer than 128 bytes is
        // -EINVAL, no pending signal in the mask blocks or
        // -EAGAIN (before any buffer fault, as on Linux),
        // and each whole 128 bytes of count takes the lowest
        // pending signal in the mask, dequeued before its
        // record is copied out: a faulting copy loses that
        // signal, returning the records already copied or
        // -EFAULT when none were, exactly as on Linux. A
        // pending signal that is unblocked with a default
        // stop or terminate action is never taken here:
        // delivery stops or ends the process instead, as on
        // Linux, while a caught or blocked signal is read.
        // The direct dispatch has no process and therefore
        // no pending pool, so it never reads a record.
        if count < SIGNALFD_SIGINFO_SIZE {
            return IoOutcome::Done(-EINVAL);
        }
        let Some(proc_idx) = proc else {
            return if desc.nonblock {
                IoOutcome::Done(-EAGAIN)
            } else {
                IoOutcome::WouldBlock
            };
        };
        let mask = state.signalfds[desc.signalfd].mask;
        let mut copied = 0usize;
        while copied + SIGNALFD_SIGINFO_SIZE <= count {
            // SAFETY: single-threaded kernel; the process
            // table is only touched from the scheduler and
            // its event handler, and proc_idx is the reader.
            let record = unsafe {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[proc_idx]);
                let pending = proc.pending & mask;
                if pending == 0 {
                    None
                } else {
                    let sig = u64::from(pending.trailing_zeros()) + 1;
                    if proc.blocked & sig_bit(sig) == 0
                        && proc.handlers[sig as usize] == SIG_DFL
                        && sig_default_action(sig) != 1
                    {
                        None
                    } else {
                        proc.pending &= !sig_bit(sig);
                        Some(signalfd_record(
                            sig,
                            proc.sig_code[sig as usize],
                            proc.sig_pid[sig as usize],
                            proc.sig_status[sig as usize],
                        ))
                    }
                }
            };
            let Some(record) = record else {
                break;
            };
            if !out(copied, &record) {
                return IoOutcome::Done(if copied > 0 {
                    copied as i64
                } else {
                    -EFAULT
                });
            }
            copied += SIGNALFD_SIGINFO_SIZE;
        }
        if copied > 0 {
            return IoOutcome::Done(copied as i64);
        }
        if desc.nonblock {
            return IoOutcome::Done(-EAGAIN);
        }
        // A blocking read parks; when the only pending
        // signal has a default stop or terminate action,
        // the scheduler's interruption path delivers it
        // instead of completing the read.
        return IoOutcome::WouldBlock;
    }
    if count == 0 {
        return IoOutcome::Done(0);
    }
    if desc.kind == DESC_EPOLL {
        return IoOutcome::Done(-EINVAL); // epoll fds cannot be read.
    }
    if desc.kind == DESC_PIPE_READ {
        let pipe = &state.pipes[desc.pipe];
        if pipe.len == 0 {
            let (_, writers) = state.pipe_refs(desc.pipe);
            if writers == 0 {
                return IoOutcome::Done(0); // EOF: last writer gone.
            }
            if desc.nonblock {
                return IoOutcome::Done(-EAGAIN);
            }
            return IoOutcome::WouldBlock;
        }
        // Packet mode: at most one packet, and the unread rest
        // of that packet is discarded.
        let available = if pipe.packet {
            let mut n = 0;
            while n < pipe.len {
                let at = (pipe.head + n) % pipe.cap;
                n += 1;
                if pipe.pkt_end[at / 64] & (1u64 << (at % 64)) != 0 {
                    break;
                }
            }
            n
        } else {
            pipe.len
        };
        let n = core::cmp::min(count, available);
        let head = pipe.head;
        let first = core::cmp::min(n, pipe.cap - head);
        // Copy first, advance only on success: a faulting
        // buffer consumes nothing.
        let chunk = &state.pipes[desc.pipe].buf[head..head + first];
        let mut copied = out(0, chunk);
        if copied && n > first {
            let chunk = &state.pipes[desc.pipe].buf[..n - first];
            copied = out(first, chunk);
        }
        if !copied {
            return IoOutcome::Done(-EFAULT);
        }
        let consumed = if state.pipes[desc.pipe].packet {
            available
        } else {
            n
        };
        let pipe = &mut state.pipes[desc.pipe];
        for i in 0..consumed {
            let at = (pipe.head + i) % pipe.cap;
            pipe.pkt_end[at / 64] &= !(1u64 << (at % 64));
        }
        pipe.head = (pipe.head + consumed) % pipe.cap;
        pipe.len -= consumed;
        pipe.write_gen += 1;
        if pipe.len == 0 {
            pipe.head = 0;
        }
        // Freed space may let a blocked writer proceed.
        wake_pipe_waiters();
        return IoOutcome::Done(n as i64);
    }
    let file = &state.files[desc.file];
    if file.is_dir {
        return IoOutcome::Done(-EISDIR);
    }
    let available = file.len.saturating_sub(desc.offset);
    let n = core::cmp::min(count, available);
    if n > 0 && !out(0, &state.files[desc.file].data[desc.offset..desc.offset + n]) {
        return IoOutcome::Done(-EFAULT);
    }
    state.descs[desc_idx].offset += n;
    IoOutcome::Done(n as i64)
}

/// Write to `fd`, copying in through `input(offset, bytes)`.
/// `atomic` is true while a pipe write of at most PIPE_BUF has
/// written nothing yet: it then blocks (or -EAGAIN) until the
/// whole count fits, never writing part of it, as on Linux.
/// The second return value asks the caller to raise SIGPIPE in
/// the writing process: the write failed with -EPIPE because
/// no reader remains.
fn do_write(
    state: &mut SyscallState,
    fd: u64,
    count: usize,
    atomic: bool,
    input: &dyn Fn(usize, &mut [u8]) -> bool,
) -> (IoOutcome, bool) {
    if fd < SYS_MAX_FDS as u64 && state.fds[fd as usize] == -3 {
        // Console output, in chunks so no large buffer is needed.
        let mut done = 0;
        while done < count {
            let mut chunk = [0u8; 256];
            let n = core::cmp::min(count - done, chunk.len());
            if !input(done, &mut chunk[..n]) {
                return (IoOutcome::Done(-EFAULT), false);
            }
            for &byte in &chunk[..n] {
                serial_write_byte(byte);
            }
            done += n;
        }
        return (IoOutcome::Done(count as i64), false);
    }
    let desc_idx = match state.desc_of(fd) {
        Ok(idx) => idx,
        Err(err) => return (IoOutcome::Done(err), false),
    };
    let desc = state.descs[desc_idx];
    if desc.access == O_RDONLY {
        return (IoOutcome::Done(-EBADF), false);
    }
    if desc.kind == DESC_EVENTFD {
        // Eventfd write (unit-029): exactly 8 bytes, copied
        // in before any other check past the size, so a bad
        // buffer is -EFAULT even when the write would block.
        // The value 2^64 - 1 is -EINVAL; a sum past
        // EVENTFD_MAX blocks or -EAGAIN and adds nothing.
        if count != 8 {
            return (IoOutcome::Done(-EINVAL), false);
        }
        let mut bytes = [0u8; 8];
        if !input(0, &mut bytes) {
            return (IoOutcome::Done(-EFAULT), false);
        }
        let value = u64::from_le_bytes(bytes);
        if value == u64::MAX {
            return (IoOutcome::Done(-EINVAL), false);
        }
        let eventfd = &mut state.eventfds[desc.eventfd];
        if value > EVENTFD_MAX - eventfd.counter {
            if desc.nonblock {
                return (IoOutcome::Done(-EAGAIN), false);
            }
            return (IoOutcome::WouldBlock, false);
        }
        eventfd.counter += value;
        eventfd.read_gen += 1;
        // A raised counter may wake a blocked reader.
        wake_pipe_waiters();
        return (IoOutcome::Done(8), false);
    }
    if desc.kind == DESC_TIMERFD {
        // A timerfd cannot be written, whatever the count
        // or buffer, as on Linux (unit-030).
        return (IoOutcome::Done(-EINVAL), false);
    }
    if desc.kind == DESC_SIGNALFD {
        // A signalfd cannot be written, whatever the count
        // or buffer, as on Linux (unit-031).
        return (IoOutcome::Done(-EINVAL), false);
    }
    if count == 0 {
        return (IoOutcome::Done(0), false);
    }
    if desc.kind == DESC_EPOLL {
        return (IoOutcome::Done(-EINVAL), false);
    }
    if desc.kind == DESC_PIPE_WRITE {
        let (readers, _) = state.pipe_refs(desc.pipe);
        if readers == 0 {
            return (IoOutcome::Done(-EPIPE), true);
        }
        let space = state.pipes[desc.pipe].cap - state.pipes[desc.pipe].len;
        if space == 0 || (atomic && count > space) {
            if desc.nonblock {
                return (IoOutcome::Done(-EAGAIN), false);
            }
            return (IoOutcome::WouldBlock, false);
        }
        let n = core::cmp::min(count, space);
        let pipe = &mut state.pipes[desc.pipe];
        let tail = (pipe.head + pipe.len) % pipe.cap;
        let first = core::cmp::min(n, pipe.cap - tail);
        if !input(0, &mut pipe.buf[tail..tail + first]) {
            return (IoOutcome::Done(-EFAULT), false);
        }
        if n > first && !input(first, &mut pipe.buf[..n - first]) {
            return (IoOutcome::Done(-EFAULT), false);
        }
        if pipe.packet {
            // Each PIPE_BUF-sized piece is one packet.
            let mut at = PIPE_BUF;
            while at < n {
                let pos = (tail + at - 1) % pipe.cap;
                pipe.pkt_end[pos / 64] |= 1u64 << (pos % 64);
                at += PIPE_BUF;
            }
            let pos = (tail + n - 1) % pipe.cap;
            pipe.pkt_end[pos / 64] |= 1u64 << (pos % 64);
        }
        pipe.len += n;
        pipe.read_gen += 1;
        // New data (or a reader's EOF) may wake a blocked reader.
        wake_pipe_waiters();
        return (IoOutcome::Done(n as i64), false);
    }
    let file = &mut state.files[desc.file];
    let pos = if desc.append { file.len } else { desc.offset };
    if pos >= SYS_FILE_MAX {
        return (IoOutcome::Done(-ENOSPC), false);
    }
    let n = core::cmp::min(count, SYS_FILE_MAX - pos);
    if !input(0, &mut file.data[pos..pos + n]) {
        return (IoOutcome::Done(-EFAULT), false);
    }
    if pos + n > file.len {
        file.len = pos + n;
    }
    state.descs[desc_idx].offset = pos + n;
    (IoOutcome::Done(n as i64), false)
}

/// Create a pipe (unit-025): the two lowest free descriptors,
/// read end O_RDONLY and write end O_WRONLY, both with the
/// pipe2 flags (O_NONBLOCK shared per description, O_CLOEXEC
/// per descriptor, O_DIRECT packet mode on the write end).
/// Nothing is allocated when the flags are bad or the table
/// has fewer than two free descriptors (-EMFILE).
fn do_pipe(state: &mut SyscallState, flags: u64) -> Result<(i64, i64), i64> {
    if flags & !(O_NONBLOCK | O_CLOEXEC | O_DIRECT) != 0 {
        return Err(-EINVAL);
    }
    let free_fds = state.fds.iter().filter(|&&fd| fd == -1).count();
    if free_fds < 2 {
        return Err(-EMFILE);
    }
    let pipe_idx = state
        .pipes
        .iter()
        .position(|pipe| !pipe.used)
        .ok_or(-ENFILE)?;
    let mut desc_slots = [usize::MAX; 2];
    let mut found = 0;
    for (idx, desc) in state.descs.iter().enumerate() {
        if !desc.used && found < 2 {
            desc_slots[found] = idx;
            found += 1;
        }
    }
    if found < 2 {
        return Err(-ENFILE);
    }
    state.pipes[pipe_idx].reset();
    state.pipes[pipe_idx].used = true;
    state.pipes[pipe_idx].packet = flags & O_DIRECT != 0;
    let ends = [
        (DESC_PIPE_READ, O_RDONLY, false),
        (DESC_PIPE_WRITE, O_WRONLY, flags & O_DIRECT != 0),
    ];
    let mut fds = [0i64; 2];
    for (i, &(kind, access, direct)) in ends.iter().enumerate() {
        state.descs[desc_slots[i]] = OpenDesc {
            used: true,
            refs: 1,
            file: 0,
            offset: 0,
            access,
            append: false,
            kind,
            pipe: pipe_idx,
            epoll: 0,
            eventfd: 0,
            timerfd: 0,
            signalfd: 0,
            nonblock: flags & O_NONBLOCK != 0,
            direct,
        };
        // Two free descriptors were counted above, so this
        // cannot fail; the error arm keeps the code total.
        fds[i] = state.alloc_fd_from(desc_slots[i], 0, flags & O_CLOEXEC != 0)?;
    }
    Ok((fds[0], fds[1]))
}

/// dup / fcntl F_DUPFD: a new descriptor for the same open
/// description, taking a reference; close-on-exec only when
/// F_DUPFD_CLOEXEC asks for it, never inherited by dup.
fn do_dup(state: &mut SyscallState, fd: u64, min_fd: u64, cloexec: bool) -> i64 {
    if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
        return -EBADF;
    }
    if min_fd >= SYS_MAX_FDS as u64 {
        return -EINVAL;
    }
    let slot = state.fds[fd as usize];
    match state.alloc_fd_from(slot as usize, min_fd as usize, cloexec) {
        Ok(new_fd) => {
            if slot >= 0 {
                state.descs[slot as usize].refs += 1;
            }
            new_fd
        }
        Err(err) => err,
    }
}

/// dup2: `new_fd` becomes a copy of `old_fd`, closing whatever
/// it held first (which can give a pipe its EOF or SIGPIPE).
fn do_dup2(state: &mut SyscallState, old_fd: u64, new_fd: u64) -> i64 {
    if old_fd >= SYS_MAX_FDS as u64 || state.fds[old_fd as usize] == -1 {
        return -EBADF;
    }
    if new_fd >= SYS_MAX_FDS as u64 {
        return -EBADF;
    }
    if old_fd == new_fd {
        return new_fd as i64;
    }
    if state.fds[new_fd as usize] != -1 {
        state.close_fd(new_fd);
    }
    let slot = state.fds[old_fd as usize];
    state.fds[new_fd as usize] = slot;
    state.fd_cloexec[new_fd as usize] = false;
    if slot >= 0 {
        state.descs[slot as usize].refs += 1;
    }
    new_fd as i64
}

/// F_SETPIPE_SZ (unit-028), with the Linux rules verified
/// against the host kernel: the argument is taken as an
/// unsigned int, a value above 2^31 is -EINVAL, a value above
/// pipe-max-size (PIPE_MAX_CAP here) is -EPERM, the request
/// rounds up to a power of two with a one-page minimum, and
/// shrinking below the bytes currently in the pipe is -EBUSY.
/// A successful resize preserves the queued bytes and packet
/// marks in order and wakes writers the new space may free.
fn set_pipe_size(state: &mut SyscallState, pipe_idx: usize, arg: u64) -> i64 {
    let size = u64::from(arg as u32);
    if size > (1 << 31) {
        return -EINVAL;
    }
    if size > PIPE_MAX_CAP as u64 {
        return -EPERM;
    }
    let new_cap = (size as usize).next_power_of_two().max(PIPE_BUF);
    {
        let pipe = &mut state.pipes[pipe_idx];
        if pipe.len > new_cap {
            return -EBUSY;
        }
        if new_cap == pipe.cap {
            return new_cap as i64;
        }
        // SAFETY: single-threaded kernel; interrupt handlers
        // never touch pipes or this scratch, and no other
        // reference to it is live.
        let scratch =
            unsafe { &mut *core::ptr::addr_of_mut!(PIPE_RESIZE_BUF) };
        // SAFETY: as above, for the packet-mark scratch.
        let scratch_pkt =
            unsafe { &mut *core::ptr::addr_of_mut!(PIPE_RESIZE_PKT) };
        for word in scratch_pkt.iter_mut() {
            *word = 0;
        }
        for i in 0..pipe.len {
            let at = (pipe.head + i) % pipe.cap;
            scratch[i] = pipe.buf[at];
            if pipe.pkt_end[at / 64] & (1u64 << (at % 64)) != 0 {
                scratch_pkt[i / 64] |= 1u64 << (i % 64);
            }
        }
        pipe.buf[..pipe.len].copy_from_slice(&scratch[..pipe.len]);
        pipe.pkt_end.copy_from_slice(scratch_pkt);
        pipe.head = 0;
        pipe.cap = new_cap;
        pipe.write_gen += 1;
    }
    wake_pipe_waiters();
    new_cap as i64
}

/// fcntl (unit-025, with the pipes it configures): F_DUPFD,
/// F_GETFD/F_SETFD (close-on-exec), F_GETFL/F_SETFL (access
/// mode, O_APPEND, O_NONBLOCK, O_DIRECT on a packet pipe),
/// F_DUPFD_CLOEXEC and F_GETPIPE_SZ/F_SETPIPE_SZ (unit-028).
fn do_fcntl(state: &mut SyscallState, fd: u64, cmd: u64, arg: u64) -> i64 {
    const F_DUPFD: u64 = 0;
    const F_GETFD: u64 = 1;
    const F_SETFD: u64 = 2;
    const F_GETFL: u64 = 3;
    const F_SETFL: u64 = 4;
    const F_SETPIPE_SZ: u64 = 1031;
    const F_GETPIPE_SZ: u64 = 1032;
    const F_DUPFD_CLOEXEC: u64 = 1030;
    if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
        return -EBADF;
    }
    match cmd {
        F_DUPFD => return do_dup(state, fd, arg, false),
        F_DUPFD_CLOEXEC => return do_dup(state, fd, arg, true),
        F_GETFD => return i64::from(state.fd_cloexec[fd as usize]),
        F_SETFD => {
            state.fd_cloexec[fd as usize] = arg & 1 != 0;
            return 0;
        }
        _ => {}
    }
    let slot = state.fds[fd as usize];
    if slot < 0 {
        // stdin/stdout/stderr: access mode only, as on Linux.
        return match cmd {
            F_GETFL => {
                if slot == -2 {
                    O_RDONLY as i64
                } else {
                    O_WRONLY as i64
                }
            }
            F_SETFL => 0,
            // Not a pipe: Linux answers -EBADF for both
            // pipe-size commands on any other descriptor.
            F_GETPIPE_SZ | F_SETPIPE_SZ => -EBADF,
            _ => -EINVAL,
        };
    }
    let desc_copy = state.descs[slot as usize];
    match cmd {
        F_GETPIPE_SZ => {
            // Only a pipe end has a size; every other
            // descriptor (file, epoll, eventfd, timerfd, signalfd)
            // is -EBADF, as on Linux.
            return if desc_copy.kind == DESC_PIPE_READ
                || desc_copy.kind == DESC_PIPE_WRITE
            {
                state.pipes[desc_copy.pipe].cap as i64
            } else {
                -EBADF
            };
        }
        F_SETPIPE_SZ => {
            return if desc_copy.kind == DESC_PIPE_READ
                || desc_copy.kind == DESC_PIPE_WRITE
            {
                set_pipe_size(state, desc_copy.pipe, arg)
            } else {
                -EBADF
            };
        }
        _ => {}
    }
    let desc = &mut state.descs[slot as usize];
    match cmd {
        F_GETFL => {
            let mut flags = desc.access;
            if desc.append {
                flags |= O_APPEND;
            }
            if desc.nonblock {
                flags |= O_NONBLOCK;
            }
            if desc.direct {
                flags |= O_DIRECT;
            }
            flags as i64
        }
        F_SETFL => {
            // Only these status flags can change; the rest of
            // the argument is ignored, as on Linux.
            desc.append = arg & O_APPEND != 0;
            desc.nonblock = arg & O_NONBLOCK != 0;
            0
        }
        _ => -EINVAL,
    }
}

/// One poll descriptor (unit-026), copied in from the caller:
/// the Linux `struct pollfd` fd and events fields. The revents
/// field is written back only when the call completes.
#[derive(Clone, Copy)]
struct PollEntry {
    fd: i32,
    events: u16,
}

impl PollEntry {
    const fn empty() -> Self {
        PollEntry { fd: -1, events: 0 }
    }
}

/// The 100 Hz PIT tick count (unit-010), the clock every
/// readiness timeout is measured against.
fn ticks_now() -> u64 {
    // SAFETY: the tick counter is written by the timer IRQ
    // handler; a volatile read sees the current value.
    unsafe { core::ptr::addr_of!(ferrum_timer_ticks).read_volatile() as u64 }
}

/// The tick at which a timeout of `ns` nanoseconds expires:
/// rounded up to whole 10 ms ticks, so a timeout never fires
/// early in tick time, as on Linux.
fn deadline_after_ns(ns: u64) -> u64 {
    ticks_now().saturating_add(ns.div_ceil(10_000_000))
}

/// Nanoseconds left until `deadline`, never more than the
/// timeout originally asked for: the value Linux writes back
/// into a select timeval or a ppoll/pselect timespec.
fn remaining_ns(deadline: u64, original_ns: u64) -> u64 {
    let ticks_left = deadline.saturating_sub(ticks_now());
    core::cmp::min(original_ns, ticks_left.saturating_mul(10_000_000))
}

/// Sleep in the kernel until the tick count reaches `deadline`.
/// Used where no peer process can change the answer (a direct
/// dispatch timeout) and by the process scheduler when every
/// process is waiting on a timeout. Interrupts are off on
/// entry and off again on return; the timer IRQ (unit-010) and
/// the keyboard IRQ (unit-011) are the only unmasked lines and
/// both handlers are safe to run here.
fn wait_until_tick(deadline: u64) {
    // SAFETY: sti/hlt/cli around a volatile tick read; the IDT
    // and PIC were set up by unit-009/010/011 and preemption
    // (unit-014) is disabled outside its own check.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
        let mut spins = 0u64;
        while ticks_now() < deadline {
            core::arch::asm!("hlt", options(nomem, nostack));
            spins += 1;
            if spins > 10_000_000 {
                break;
            }
        }
        core::arch::asm!("cli", options(nomem, nostack));
    }
}

/// Validate a Linux timespec timeout: null is infinite (the
/// caller handles that), a negative field or a nanosecond
/// field at or above one second is -EINVAL.
fn timespec_ns(sec: i64, nsec: i64) -> Result<u64, i64> {
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(-EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64))
}

/// Validate a Linux timeval timeout: a negative field is
/// -EINVAL, and a microsecond field at or above one second
/// carries into the seconds, as on Linux.
fn timeval_ns(sec: i64, usec: i64) -> Result<u64, i64> {
    if sec < 0 || usec < 0 {
        return Err(-EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add((usec as u64).saturating_mul(1_000)))
}

/// The full readiness mask of one open description (unit-026,
/// widened to the epoll bits in unit-027), before it is
/// filtered by what the caller asked for: a regular file or
/// directory is always ready both ways, stdin is at EOF
/// (POLLHUP, as a closed input reports on Linux), the console
/// is always writable, a pipe read end reports data and the
/// last writer going away, a pipe write end reports space and
/// the last reader going away (POLLERR, with POLLOUT), and an
/// epoll instance reports readable while any of its interests
/// is deliverable (nesting, to the Linux depth). `target` is a
/// description index or -2/-3 for stdin/console.
fn desc_poll_mask(state: &SyscallState, target: i32, depth: usize, pending: u64) -> u32 {
    match target {
        -2 => u32::from(POLLHUP),
        -3 => u32::from(POLLOUT | POLLWRNORM),
        slot if slot >= 0 && (slot as usize) < SYS_MAX_FDS => {
            let desc = state.descs[slot as usize];
            if !desc.used {
                return 0;
            }
            match desc.kind {
                DESC_PIPE_READ => {
                    let mut mask = 0u32;
                    if state.pipes[desc.pipe].len > 0 {
                        mask |= u32::from(POLLIN | POLLRDNORM);
                    }
                    let (_, writers) = state.pipe_refs(desc.pipe);
                    if writers == 0 {
                        mask |= u32::from(POLLHUP);
                    }
                    mask
                }
                DESC_PIPE_WRITE => {
                    let (readers, _) = state.pipe_refs(desc.pipe);
                    if readers == 0 {
                        u32::from(POLLERR | POLLOUT | POLLWRNORM)
                    } else if state.pipes[desc.pipe].len
                        < state.pipes[desc.pipe].cap
                    {
                        u32::from(POLLOUT | POLLWRNORM)
                    } else {
                        0
                    }
                }
                DESC_EVENTFD => {
                    // Readable while the counter is nonzero,
                    // writable while a write of one still
                    // fits under EVENTFD_MAX (unit-029).
                    let counter = state.eventfds[desc.eventfd].counter;
                    let mut mask = 0u32;
                    if counter > 0 {
                        mask |= u32::from(POLLIN | POLLRDNORM);
                    }
                    if counter < EVENTFD_MAX {
                        mask |= u32::from(POLLOUT | POLLWRNORM);
                    }
                    mask
                }
                DESC_TIMERFD => {
                    // Readable while expirations are pending,
                    // never writable, as on Linux (unit-030).
                    if state.timerfds[desc.timerfd]
                        .pending_at(ticks_now())
                        > 0
                    {
                        u32::from(POLLIN | POLLRDNORM)
                    } else {
                        0
                    }
                }
                DESC_SIGNALFD => {
                    // Readable while a signal in the mask is
                    // pending for the calling process, never
                    // writable, as on Linux (unit-031). The
                    // pending pool is the caller's, so a
                    // signalfd inherited from a parent does
                    // not report the parent's signals.
                    if pending & state.signalfds[desc.signalfd].mask != 0 {
                        u32::from(POLLIN | POLLRDNORM)
                    } else {
                        0
                    }
                }
                DESC_EPOLL => {
                    if depth >= EPOLL_MAX_NEST {
                        return 0;
                    }
                    let instance = &state.epolls[desc.epoll];
                    if instance.used
                        && instance.entries.iter().any(|entry| {
                            entry.used
                                && epoll_entry_mask(
                                    state,
                                    entry,
                                    depth + 1,
                                    pending,
                                ) != 0
                        })
                    {
                        EPOLLIN | EPOLLRDNORM
                    } else {
                        0
                    }
                }
                _ => u32::from(POLLIN | POLLOUT | POLLRDNORM | POLLWRNORM),
            }
        }
        _ => 0,
    }
}

/// The readiness mask of one descriptor number, for poll and
/// select (unit-026): an unopened number is POLLNVAL.
fn fd_poll_mask(state: &SyscallState, fd: i32, pending: u64) -> u16 {
    if fd < 0 {
        return 0;
    }
    if fd as usize >= SYS_MAX_FDS || state.fds[fd as usize] == -1 {
        return POLLNVAL;
    }
    desc_poll_mask(state, state.fds[fd as usize], 0, pending) as u16
}

/// The readiness generation of a watched description
/// (unit-027): the counter whose move is a new edge for an
/// edge-triggered interest. Pipes carry one per direction; an
/// epoll instance folds its interests' generations and masks
/// together, so an underlying edge moves the outer generation
/// too; stdin and the console never move.
fn desc_ready_gen(
    state: &SyscallState,
    target: i32,
    depth: usize,
    events: u32,
    pending: u64,
) -> u64 {
    match target {
        slot if slot >= 0 && (slot as usize) < SYS_MAX_FDS => {
            let desc = state.descs[slot as usize];
            if !desc.used {
                return 0;
            }
            match desc.kind {
                DESC_PIPE_READ => state.pipes[desc.pipe].read_gen,
                DESC_PIPE_WRITE => state.pipes[desc.pipe].write_gen,
                DESC_EVENTFD => {
                    // One descriptor, two directions
                    // (unit-029): the generation follows the
                    // interest, so a partial semaphore drain
                    // is no new readable edge and a small
                    // write is no new writable edge, as the
                    // host kernel reports them. An interest
                    // in both directions folds both.
                    let eventfd = &state.eventfds[desc.eventfd];
                    let readable =
                        events & (EPOLLIN | EPOLLRDNORM | EPOLLPRI) != 0;
                    let writable =
                        events & (EPOLLOUT | EPOLLWRNORM) != 0;
                    match (readable, writable) {
                        (true, true) => eventfd
                            .read_gen
                            .wrapping_mul(0x100_0000_01B3)
                            ^ eventfd.write_gen,
                        (false, true) => eventfd.write_gen,
                        _ => eventfd.read_gen,
                    }
                }
                DESC_TIMERFD => {
                    // The generation moves when the pending
                    // count leaves zero (unit-030). An expiry
                    // that has not accrued yet already counts
                    // as that move here, so the edge is the
                    // same whether accrual or this read of
                    // the generation observes it first; more
                    // expirations while undrained move
                    // nothing, as on Linux.
                    let timer = &state.timerfds[desc.timerfd];
                    if timer.pending == 0
                        && timer.pending_at(ticks_now()) > 0
                    {
                        timer.read_gen + 1
                    } else {
                        timer.read_gen
                    }
                }
                DESC_SIGNALFD => state.signalfds[desc.signalfd].read_gen,
                DESC_EPOLL => {
                    if depth >= EPOLL_MAX_NEST {
                        return 0;
                    }
                    let mut gen = 0x9E37_79B9_7F4A_7C15u64;
                    for entry in &state.epolls[desc.epoll].entries {
                        if entry.used {
                            gen = gen
                                .wrapping_mul(0x100_0000_01B3)
                                ^ desc_ready_gen(state, entry.target, depth + 1, entry.events, pending)
                                ^ u64::from(epoll_entry_mask(
                                    state,
                                    entry,
                                    depth + 1,
                                    pending,
                                ));
                        }
                    }
                    gen
                }
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// The event mask one epoll interest would report right now
/// (unit-027), or 0 when it is not deliverable: the requested
/// bits that are ready, plus EPOLLERR and EPOLLHUP whether or
/// not they were requested, as on Linux. A one-shot interest
/// that has fired reports nothing until EPOLL_CTL_MOD re-arms
/// it, and an edge-triggered interest reports once per edge:
/// ready, then quiet until the generation moves (new data,
/// EOF, freed space) or readiness drops and returns.
fn epoll_entry_mask(
    state: &SyscallState,
    entry: &EpollEntry,
    depth: usize,
    pending: u64,
) -> u32 {
    if entry.disabled {
        return 0;
    }
    let ready = desc_poll_mask(state, entry.target, depth, pending);
    let reported = ready & (entry.events | EPOLLERR | EPOLLHUP);
    if reported == 0 {
        return 0;
    }
    if entry.events & EPOLLET != 0
        && entry.et_ready
        && entry.et_gen == desc_ready_gen(state, entry.target, depth, entry.events, pending)
    {
        return 0;
    }
    reported
}

/// Collect up to `maxevents` deliverable interests of epoll
/// instance `inst` (unit-027) into `out` as (events, data)
/// pairs, with the entry indices in `indices`, returning the
/// count. Nothing is committed here: the caller writes the
/// results to the caller first and then calls
/// `epoll_commit`, so a faulting result buffer loses no edge
/// and fires no one-shot, and interests beyond `maxevents`
/// stay deliverable for the next wait, as on Linux. An
/// EPOLLEXCLUSIVE interest another instance already claimed
/// for this generation is skipped.
fn epoll_collect(
    state: &SyscallState,
    inst: usize,
    maxevents: usize,
    out: &mut [(u32, u64); MAX_EPOLL_ENTRIES],
    indices: &mut [usize; MAX_EPOLL_ENTRIES],
    pending: u64,
) -> usize {
    let mut count = 0usize;
    let cursor = state.epolls[inst].cursor;
    for step in 0..MAX_EPOLL_ENTRIES {
        let i = (cursor + step) % MAX_EPOLL_ENTRIES;
        let entry = &state.epolls[inst].entries[i];
        if count >= maxevents.min(MAX_EPOLL_ENTRIES) {
            break;
        }
        if !entry.used {
            continue;
        }
        let reported = epoll_entry_mask(state, entry, 0, pending);
        if reported == 0 {
            continue;
        }
        if entry.events & EPOLLEXCLUSIVE != 0 {
            let gen = desc_ready_gen(state, entry.target, 0, entry.events, pending);
            let claimed = state.exclusive_claims.iter().any(|&(target, at, by)| {
                target == entry.target && at == gen && by != inst
            });
            if claimed {
                continue;
            }
        }
        out[count] = (reported, entry.data);
        indices[count] = i;
        count += 1;
    }
    count
}

/// Commit a delivered epoll result set (unit-027): the
/// delivered edge-triggered interests remember this edge, the
/// delivered one-shot interests latch off until re-armed, and
/// exclusive deliveries claim their generation. Interests
/// that are no longer ready forget their edge, so readiness
/// returning is reported again.
fn epoll_commit(
    state: &mut SyscallState,
    inst: usize,
    indices: &[usize],
    pending: u64,
) {
    let mut forget = [false; MAX_EPOLL_ENTRIES];
    for (i, entry) in state.epolls[inst].entries.iter().enumerate() {
        if entry.used
            && desc_poll_mask(state, entry.target, 0, pending)
                & (entry.events | EPOLLERR | EPOLLHUP)
                == 0
        {
            forget[i] = true;
        }
    }
    for (i, entry) in state.epolls[inst].entries.iter_mut().enumerate() {
        if forget[i] {
            entry.et_ready = false;
        }
    }
    for &i in indices {
        let entry = state.epolls[inst].entries[i];
        if !entry.used {
            continue;
        }
        let gen = desc_ready_gen(state, entry.target, 0, entry.events, pending);
        if entry.events & EPOLLEXCLUSIVE != 0 {
            let at = state.exclusive_next;
            state.exclusive_claims[at] = (entry.target, gen, inst);
            state.exclusive_next = (at + 1) % MAX_EPOLL_ENTRIES;
        }
        let slot = &mut state.epolls[inst].entries[i];
        slot.et_ready = true;
        slot.et_gen = gen;
        if entry.events & EPOLLONESHOT != 0 {
            slot.disabled = true;
        }
    }
    if let Some(&last) = indices.last() {
        state.epolls[inst].cursor = (last + 1) % MAX_EPOLL_ENTRIES;
    }
}

/// The nesting depth of epoll instance `inst` (unit-027): one
/// plus the deepest epoll interest inside it. Cycles cannot
/// be built (epoll_ctl refuses them), so this terminates.
fn epoll_depth(state: &SyscallState, inst: usize, depth: usize) -> usize {
    if depth > EPOLL_MAX_NEST {
        return depth;
    }
    let mut deepest = 0usize;
    for entry in &state.epolls[inst].entries {
        if entry.used && entry.target >= 0 {
            let desc = state.descs[entry.target as usize];
            if desc.used && desc.kind == DESC_EPOLL {
                deepest = deepest.max(epoll_depth(state, desc.epoll, depth + 1));
            }
        }
    }
    deepest + 1
}

/// True when epoll instance `inst` already watches instance
/// `wanted`, directly or through nested instances: adding the
/// reverse interest would close a loop (-ELOOP, unit-027).
fn epoll_reaches(
    state: &SyscallState,
    inst: usize,
    wanted: usize,
    depth: usize,
) -> bool {
    if inst == wanted {
        return true;
    }
    if depth > EPOLL_MAX_NEST {
        return false;
    }
    state.epolls[inst].entries.iter().any(|entry| {
        entry.used
            && entry.target >= 0
            && {
                let desc = state.descs[entry.target as usize];
                desc.used
                    && desc.kind == DESC_EPOLL
                    && epoll_reaches(state, desc.epoll, wanted, depth + 1)
            }
    })
}

/// Create an epoll instance (unit-027) behind a new
/// descriptor: -EMFILE when the descriptor table is full,
/// -ENFILE when no instance or description is free, as on
/// Linux. The description is O_RDWR, as fcntl F_GETFL reports
/// for an epoll descriptor on Linux.
fn do_epoll_create(state: &mut SyscallState, cloexec: bool) -> i64 {
    if !state.fds.contains(&-1) {
        return -EMFILE;
    }
    let Some(inst) = state.epolls.iter().position(|e| !e.used) else {
        return -ENFILE;
    };
    let Some(desc_idx) = state.descs.iter().position(|desc| !desc.used)
    else {
        return -ENFILE;
    };
    state.epolls[inst] = EpollInstance::empty();
    state.epolls[inst].used = true;
    state.descs[desc_idx] = OpenDesc {
        used: true,
        refs: 1,
        file: 0,
        offset: 0,
        access: O_RDWR,
        append: false,
        kind: DESC_EPOLL,
        pipe: 0,
        epoll: inst,
        eventfd: 0,
        timerfd: 0,
        signalfd: 0,
        nonblock: false,
        direct: false,
    };
    match state.alloc_fd_from(desc_idx, 0, cloexec) {
        Ok(fd) => fd,
        Err(err) => {
            state.descs[desc_idx].used = false;
            state.epolls[inst].used = false;
            err
        }
    }
}

/// Create an eventfd (unit-029) behind a new descriptor:
/// -EINVAL for flags outside EFD_SEMAPHORE, O_NONBLOCK and
/// O_CLOEXEC, -EMFILE when the descriptor table is full,
/// -ENFILE when no eventfd or description is free, in the
/// host kernel's order. The description is O_RDWR, as fcntl
/// F_GETFL reports for an eventfd on Linux; semaphore mode is
/// a property of the counter, not of the status flags.
fn do_eventfd_create(state: &mut SyscallState, initval: u32, flags: u64) -> i64 {
    if flags & !(EFD_SEMAPHORE | O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if !state.fds.contains(&-1) {
        return -EMFILE;
    }
    let Some(idx) = state.eventfds.iter().position(|e| !e.used) else {
        return -ENFILE;
    };
    let Some(desc_idx) = state.descs.iter().position(|desc| !desc.used)
    else {
        return -ENFILE;
    };
    state.eventfds[idx] = EventFd {
        used: true,
        counter: u64::from(initval),
        semaphore: flags & EFD_SEMAPHORE != 0,
        read_gen: 0,
        write_gen: 0,
    };
    state.descs[desc_idx] = OpenDesc {
        used: true,
        refs: 1,
        file: 0,
        offset: 0,
        access: O_RDWR,
        append: false,
        kind: DESC_EVENTFD,
        pipe: 0,
        epoll: 0,
        eventfd: idx,
        timerfd: 0,
        signalfd: 0,
        nonblock: flags & O_NONBLOCK != 0,
        direct: false,
    };
    match state.alloc_fd_from(desc_idx, 0, flags & O_CLOEXEC != 0) {
        Ok(fd) => fd,
        Err(err) => {
            state.descs[desc_idx].used = false;
            state.eventfds[idx].used = false;
            err
        }
    }
}

/// True when descriptor number `fd` is an eventfd (unit-029):
/// the buffer pre-checks let its reads and writes through to
/// the core, which gives -EINVAL/-EAGAIN/-EFAULT in Linux's
/// order and takes the counter before a faulting copy out.
fn fd_is_eventfd(state: &SyscallState, fd: u64) -> bool {
    fd < SYS_MAX_FDS as u64
        && state.fds[fd as usize] >= 0
        && state.descs[state.fds[fd as usize] as usize].kind == DESC_EVENTFD
}

/// Create a timerfd (unit-030) behind a new descriptor:
/// -EINVAL for flags outside TFD_NONBLOCK and TFD_CLOEXEC
/// (the O_NONBLOCK and O_CLOEXEC values), then -EPERM for
/// the alarm clocks and -EINVAL for any clock other than
/// CLOCK_REALTIME, CLOCK_MONOTONIC and CLOCK_BOOTTIME, then
/// -EMFILE when the descriptor table is full and -ENFILE
/// when no timerfd or description is free, in the host
/// kernel's order. The clock and flags are ints, truncated
/// exactly as the Linux syscall signature truncates them.
/// The description is O_RDWR, as fcntl F_GETFL reports for
/// a timerfd on Linux, and the timer starts disarmed.
fn do_timerfd_create(state: &mut SyscallState, clock: i32, flags: u32) -> i64 {
    if u64::from(flags) & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    match clock {
        0 | 1 | 7 => {}
        8 | 9 => return -EPERM,
        _ => return -EINVAL,
    }
    if !state.fds.contains(&-1) {
        return -EMFILE;
    }
    let Some(idx) = state.timerfds.iter().position(|t| !t.used) else {
        return -ENFILE;
    };
    let Some(desc_idx) = state.descs.iter().position(|desc| !desc.used)
    else {
        return -ENFILE;
    };
    state.timerfds[idx] = TimerFd::empty();
    state.timerfds[idx].used = true;
    state.descs[desc_idx] = OpenDesc {
        used: true,
        refs: 1,
        file: 0,
        offset: 0,
        access: O_RDWR,
        append: false,
        kind: DESC_TIMERFD,
        pipe: 0,
        epoll: 0,
        eventfd: 0,
        timerfd: idx,
        signalfd: 0,
        nonblock: u64::from(flags) & O_NONBLOCK != 0,
        direct: false,
    };
    match state.alloc_fd_from(desc_idx, 0, u64::from(flags) & O_CLOEXEC != 0) {
        Ok(fd) => fd,
        Err(err) => {
            state.descs[desc_idx].used = false;
            state.timerfds[idx].used = false;
            err
        }
    }
}

/// True when descriptor number `fd` is a timerfd (unit-030):
/// the buffer pre-checks let its reads and writes through to
/// the core, which gives -EINVAL/-EAGAIN/-EFAULT in Linux's
/// order and takes the expirations before a faulting copy
/// out.
fn fd_is_timerfd(state: &SyscallState, fd: u64) -> bool {
    fd < SYS_MAX_FDS as u64
        && state.fds[fd as usize] >= 0
        && state.descs[state.fds[fd as usize] as usize].kind == DESC_TIMERFD
}

/// The timerfd behind descriptor number `fd` (unit-030):
/// -EBADF for an unopened number, -EINVAL for a descriptor
/// that is not a timerfd, as on Linux.
fn timerfd_of(state: &SyscallState, fd: u64) -> Result<usize, i64> {
    if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
        return Err(-EBADF);
    }
    let slot = state.fds[fd as usize];
    if slot < 0 || state.descs[slot as usize].kind != DESC_TIMERFD {
        return Err(-EINVAL);
    }
    Ok(state.descs[slot as usize].timerfd)
}

/// timerfd_settime core (unit-030), shared by the direct
/// dispatch and the process scheduler; `new_value` is the
/// copied-in (interval, value) timespec fields, whose
/// -EFAULT the caller gives first, as Linux copies the new
/// value before checking anything else. Then, in the host
/// kernel's order: -EINVAL for a negative or out-of-range
/// timespec field, -EINVAL for flags outside
/// TFD_TIMER_ABSTIME and TFD_TIMER_CANCEL_ON_SET (the flags
/// are an int, truncated as the signature truncates them),
/// -EBADF for an unopened descriptor and -EINVAL for one
/// that is not a timerfd. A zero it_value disarms whatever
/// the flags; any successful set clears pending
/// expirations, and an expiry already due (an abstime in
/// the past) accrues at once. Returns the old (interval,
/// remaining) for the caller to copy out, whose -EFAULT
/// comes after the timer has been set, as on Linux. Blocked
/// readers and readiness waiters wake to re-try against the
/// new setting: arming in the past completes a blocked
/// read, disarming or arming in the future parks it again.
fn do_timerfd_settime(
    state: &mut SyscallState,
    fd: u64,
    flags: u32,
    new_value: [(i64, i64); 2],
) -> Result<(u64, u64), i64> {
    let interval_ns = timespec_ns(new_value[0].0, new_value[0].1)?;
    let value_ns = timespec_ns(new_value[1].0, new_value[1].1)?;
    if u64::from(flags) & !(TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET) != 0 {
        return Err(-EINVAL);
    }
    let idx = timerfd_of(state, fd)?;
    let now = ticks_now();
    let timer = &mut state.timerfds[idx];
    timer.accrue(now);
    let old = timer.report(now);
    timer.pending = 0;
    if value_ns == 0 {
        timer.armed = false;
        timer.interval_ns = 0;
        timer.interval_ticks = 0;
    } else {
        timer.armed = true;
        timer.interval_ns = interval_ns.min(TIMERFD_MAX_NS);
        timer.interval_ticks = if interval_ns == 0 {
            0
        } else {
            interval_ns.div_ceil(10_000_000)
        };
        timer.deadline_tick = if u64::from(flags) & TFD_TIMER_ABSTIME != 0 {
            value_ns.div_ceil(10_000_000)
        } else {
            now.saturating_add(value_ns.div_ceil(10_000_000))
        };
        timer.accrue(now);
    }
    wake_pipe_waiters();
    Ok(old)
}

/// timerfd_gettime core (unit-030): the (interval,
/// remaining) pair, with -EBADF/-EINVAL for the descriptor
/// before any buffer fault, as on Linux.
fn do_timerfd_gettime(
    state: &mut SyscallState,
    fd: u64,
) -> Result<(u64, u64), i64> {
    let idx = timerfd_of(state, fd)?;
    let now = ticks_now();
    let timer = &mut state.timerfds[idx];
    timer.accrue(now);
    Ok(timer.report(now))
}

/// Create or update a signalfd (unit-031), shared by the
/// direct dispatch and the process scheduler. The caller
/// validates the sigset size (-EINVAL) and copies the mask
/// in (-EFAULT) first, in the host kernel's order; then
/// flags outside SFD_NONBLOCK and SFD_CLOEXEC are -EINVAL.
/// With fd -1 a new descriptor is created (-EMFILE when the
/// table is full, -ENFILE when no signalfd or description
/// is free), O_RDWR as fcntl F_GETFL reports on Linux.
/// With an existing signalfd the mask is replaced and the
/// same descriptor returned; the flags are validated but
/// change neither O_NONBLOCK nor close-on-exec, as on
/// Linux. Any other descriptor is -EBADF when unopened and
/// -EINVAL when it is not a signalfd. `pending` is the
/// calling process's pending pool (0 in the direct
/// dispatch): a mask update that newly includes a pending
/// signal is a new edge-triggered edge and wakes blocked
/// readers and readiness waiters to re-try.
fn do_signalfd(
    state: &mut SyscallState,
    fd: i64,
    mask: u64,
    flags: u64,
    pending: u64,
) -> i64 {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if fd != -1 {
        if fd < 0 || fd >= SYS_MAX_FDS as i64 || state.fds[fd as usize] == -1 {
            return -EBADF;
        }
        let slot = state.fds[fd as usize];
        if slot < 0 || state.descs[slot as usize].kind != DESC_SIGNALFD {
            return -EINVAL;
        }
        let signalfd = &mut state.signalfds[state.descs[slot as usize].signalfd];
        if pending & mask & !signalfd.mask != 0 {
            signalfd.read_gen += 1;
        }
        signalfd.mask = mask;
        wake_pipe_waiters();
        return fd;
    }
    if !state.fds.contains(&-1) {
        return -EMFILE;
    }
    let Some(idx) = state.signalfds.iter().position(|s| !s.used) else {
        return -ENFILE;
    };
    let Some(desc_idx) = state.descs.iter().position(|desc| !desc.used)
    else {
        return -ENFILE;
    };
    state.signalfds[idx] = SignalFd {
        used: true,
        mask,
        read_gen: 0,
    };
    state.descs[desc_idx] = OpenDesc {
        used: true,
        refs: 1,
        file: 0,
        offset: 0,
        access: O_RDWR,
        append: false,
        kind: DESC_SIGNALFD,
        pipe: 0,
        epoll: 0,
        eventfd: 0,
        timerfd: 0,
        signalfd: idx,
        nonblock: flags & O_NONBLOCK != 0,
        direct: false,
    };
    match state.alloc_fd_from(desc_idx, 0, flags & O_CLOEXEC != 0) {
        Ok(fd) => fd,
        Err(err) => {
            state.descs[desc_idx].used = false;
            state.signalfds[idx].used = false;
            err
        }
    }
}

/// True when descriptor number `fd` is a signalfd
/// (unit-031): the buffer pre-checks let its reads and
/// writes through to the core, which gives
/// -EINVAL/-EAGAIN/-EFAULT in Linux's order and takes the
/// signal before a faulting copy out.
fn fd_is_signalfd(state: &SyscallState, fd: u64) -> bool {
    fd < SYS_MAX_FDS as u64
        && state.fds[fd as usize] >= 0
        && state.descs[state.fds[fd as usize] as usize].kind == DESC_SIGNALFD
}

/// Write an (interval, remaining) nanosecond pair as a
/// Linux `struct itimerspec` (32 bytes) at `ptr`.
fn fill_itimerspec(ptr: u64, pair: (u64, u64)) {
    // SAFETY: the caller passes a writable struct
    // itimerspec; exactly its 32 bytes are written.
    unsafe {
        (ptr as *mut i64).write_unaligned((pair.0 / 1_000_000_000) as i64);
        (ptr as *mut i64)
            .add(1)
            .write_unaligned((pair.0 % 1_000_000_000) as i64);
        (ptr as *mut i64)
            .add(2)
            .write_unaligned((pair.1 / 1_000_000_000) as i64);
        (ptr as *mut i64)
            .add(3)
            .write_unaligned((pair.1 % 1_000_000_000) as i64);
    }
}

/// The same pair as 32 little-endian bytes, for copying out
/// through the user page tables in the process scheduler.
fn itimerspec_bytes(pair: (u64, u64)) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    let fields = [
        (pair.0 / 1_000_000_000) as i64,
        (pair.0 % 1_000_000_000) as i64,
        (pair.1 / 1_000_000_000) as i64,
        (pair.1 % 1_000_000_000) as i64,
    ];
    for (i, field) in fields.iter().enumerate() {
        bytes[i * 8..i * 8 + 8].copy_from_slice(&field.to_le_bytes());
    }
    bytes
}

/// epoll_ctl core (unit-027), shared by the direct dispatch
/// and the process scheduler; `event` is the copied-in
/// (events, data) for ADD/MOD, whose -EFAULT the caller gives
/// first, as Linux copies the event before checking either
/// descriptor. Error order matches the host kernel: -EBADF
/// for either descriptor, -EINVAL when epfd is not an epoll
/// instance, is the target itself, or the operation is
/// unknown, -EPERM for a regular file or directory, -EEXIST
/// for a duplicate ADD, -ENOENT for MOD/DEL of an interest
/// that is not there, -ELOOP for a nesting loop or a nest
/// deeper than five, -ENOSPC for a full instance, and
/// -EINVAL for EPOLLEXCLUSIVE combined with EPOLLONESHOT or
/// used with MOD. A successful change wakes every readiness
/// waiter to re-try, as a peer's epoll_wait may now complete.
fn do_epoll_ctl(
    state: &mut SyscallState,
    epfd: u64,
    op: u64,
    fd: u64,
    event: Option<(u32, u64)>,
) -> i64 {
    if epfd >= SYS_MAX_FDS as u64 || state.fds[epfd as usize] == -1 {
        return -EBADF;
    }
    if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
        return -EBADF;
    }
    let ep_target = state.fds[epfd as usize];
    let target = state.fds[fd as usize];
    if ep_target < 0
        || state.descs[ep_target as usize].kind != DESC_EPOLL
        || ep_target == target
    {
        return -EINVAL;
    }
    if op != EPOLL_CTL_ADD && op != EPOLL_CTL_DEL && op != EPOLL_CTL_MOD {
        return -EINVAL;
    }
    let inst = state.descs[ep_target as usize].epoll;
    let existing = state.epolls[inst]
        .entries
        .iter()
        .position(|entry| entry.used && entry.fd == fd as i32 && entry.target == target);
    match op {
        EPOLL_CTL_ADD => {
            let Some((events, data)) = event else {
                return -EFAULT;
            };
            if events & EPOLLEXCLUSIVE != 0 && events & EPOLLONESHOT != 0 {
                return -EINVAL;
            }
            if target >= 0
                && state.descs[target as usize].kind == DESC_FILE
            {
                return -EPERM;
            }
            if existing.is_some() {
                return -EEXIST;
            }
            if target >= 0
                && state.descs[target as usize].kind == DESC_EPOLL
            {
                let inner = state.descs[target as usize].epoll;
                if epoll_reaches(state, inner, inst, 0)
                    || epoll_depth(state, inner, 0) >= EPOLL_MAX_NEST
                {
                    return -ELOOP;
                }
            }
            let Some(slot) = state.epolls[inst]
                .entries
                .iter()
                .position(|entry| !entry.used)
            else {
                return -ENOSPC;
            };
            state.epolls[inst].entries[slot] = EpollEntry {
                used: true,
                fd: fd as i32,
                target,
                events,
                data,
                disabled: false,
                et_ready: false,
                et_gen: 0,
            };
        }
        EPOLL_CTL_MOD => {
            let Some((events, data)) = event else {
                return -EFAULT;
            };
            if events & EPOLLEXCLUSIVE != 0 {
                return -EINVAL;
            }
            let Some(slot) = existing else {
                return -ENOENT;
            };
            let entry = &mut state.epolls[inst].entries[slot];
            entry.events = events;
            entry.data = data;
            // MOD re-arms a fired one-shot and is a fresh
            // edge for an edge-triggered interest, as on
            // Linux: ready data is reported again.
            entry.disabled = false;
            entry.et_ready = false;
        }
        _ => {
            let Some(slot) = existing else {
                return -ENOENT;
            };
            state.epolls[inst].entries[slot].used = false;
        }
    }
    wake_pipe_waiters();
    0
}

/// Validate an epoll_wait call's descriptors (unit-027):
/// -EBADF for an unopened epfd, -EINVAL when it is not an
/// epoll instance or maxevents is outside 1..=EPOLL_MAX_EVENTS,
/// in the host kernel's order. Returns the instance index.
fn epoll_wait_instance(
    state: &SyscallState,
    epfd: u64,
    maxevents: i64,
) -> Result<usize, i64> {
    if epfd >= SYS_MAX_FDS as u64 || state.fds[epfd as usize] == -1 {
        return Err(-EBADF);
    }
    let target = state.fds[epfd as usize];
    if target < 0 || state.descs[target as usize].kind != DESC_EPOLL {
        return Err(-EINVAL);
    }
    if maxevents <= 0 || maxevents > EPOLL_MAX_EVENTS {
        return Err(-EINVAL);
    }
    Ok(state.descs[target as usize].epoll)
}

/// Evaluate a poll array against the current state, filling
/// `revents` and returning how many entries are ready. A
/// negative descriptor is ignored with revents 0; POLLERR,
/// POLLHUP and POLLNVAL are reported unasked, everything else
/// only when requested, as on Linux.
fn eval_poll(
    state: &SyscallState,
    entries: &[PollEntry],
    revents: &mut [u16; MAX_POLL_FDS],
    pending: u64,
) -> i64 {
    let mut ready = 0i64;
    for (i, entry) in entries.iter().enumerate() {
        revents[i] = if entry.fd < 0 {
            0
        } else {
            fd_poll_mask(state, entry.fd, pending)
                & (entry.events | POLLERR | POLLHUP | POLLNVAL)
        };
        if revents[i] != 0 {
            ready += 1;
        }
    }
    ready
}

/// Evaluate select descriptor sets (the first 64 descriptors;
/// `bad_high` records a set bit at or above 64, which names no
/// open descriptor here). An invalid descriptor in any set is
/// -EBADF, as on Linux, where poll would report POLLNVAL.
/// Read readiness is data, EOF or an error; write readiness is
/// space or an error; the exception set reports POLLPRI, which
/// no FerrumOS descriptor raises. Returns the ready count and
/// the three output masks.
fn eval_select(
    state: &SyscallState,
    nfds: u64,
    input: [u64; 3],
    bad_high: bool,
    pending: u64,
) -> Result<(i64, [u64; 3]), i64> {
    if bad_high {
        return Err(-EBADF);
    }
    let mut output = [0u64; 3];
    let mut ready = 0i64;
    let limit = core::cmp::min(nfds, 64);
    let mut fd = 0u64;
    while fd < limit {
        let bit = 1u64 << fd;
        if input[0] & bit == 0 && input[1] & bit == 0 && input[2] & bit == 0 {
            fd += 1;
            continue;
        }
        if fd as usize >= SYS_MAX_FDS || state.fds[fd as usize] == -1 {
            return Err(-EBADF);
        }
        let mask = fd_poll_mask(state, fd as i32, pending);
        if input[0] & bit != 0 && mask & (POLLIN | POLLHUP | POLLERR) != 0 {
            output[0] |= bit;
            ready += 1;
        }
        if input[1] & bit != 0 && mask & (POLLOUT | POLLERR) != 0 {
            output[1] |= bit;
            ready += 1;
        }
        if input[2] & bit != 0 && mask & POLLPRI != 0 {
            output[2] |= bit;
            ready += 1;
        }
        fd += 1;
    }
    Ok((ready, output))
}

/// Kernel side of the system call interface, unit-020 expansion.
///
/// Linux x86_64 numbers, six argument registers' worth of arguments,
/// negated-errno returns, a descriptor table whose dup'd entries
/// share one open file description, and real file state behind
/// open/read/write/lseek/stat/getdents64. A user program may only
/// reach the kernel through this dispatch.
fn syscall(number: u64, args: [u64; 6]) -> i64 {
    // SAFETY: single-threaded kernel; interrupt handlers never touch
    // the syscall state, so this is the only live reference.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(SYSCALL_STATE) };
    match number {
        SYS_READ => {
            // Direct dispatch: the buffer is dereferenced as
            // given (kernel callers and user calls outside the
            // process scheduler, whose pointers the entry stub
            // already validated). A pipe read that would block
            // here has no peer process to switch to, so it
            // reports -EAGAIN; user programs under the
            // scheduler take the blocking path instead
            // (unit-025).
            let (fd, buf, count) = (args[0], args[1], args[2] as usize);
            if count > 0
                && buf == 0
                && !fd_is_eventfd(state, fd)
                && !fd_is_timerfd(state, fd)
                && !fd_is_signalfd(state, fd)
            {
                // Still -EBADF first for a bad descriptor, as
                // on Linux; do_read decides the order by
                // checking the descriptor before copying. An
                // eventfd, timerfd or signalfd read goes to
                // the core instead: its -EINVAL/-EAGAIN come
                // before the buffer fault and a faulting copy
                // still takes the counter, expirations or
                // signal, as on Linux (unit-029, unit-030,
                // unit-031).
                if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
                    return -EBADF;
                }
                return -EFAULT;
            }
            let mut out = |offset: usize, bytes: &[u8]| {
                if buf == 0 {
                    return false;
                }
                // SAFETY: the caller passes a writable buffer
                // of `count` bytes; at most `count` are copied.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        (buf as *mut u8).add(offset),
                        bytes.len(),
                    );
                }
                true
            };
            match do_read(state, fd, count, &mut out, None) {
                IoOutcome::Done(result) => result,
                IoOutcome::WouldBlock => -EAGAIN,
            }
        }
        SYS_WRITE => {
            let (fd, buf, count) = (args[0], args[1], args[2] as usize);
            if count > 0
                && buf == 0
                && !fd_is_eventfd(state, fd)
                && !fd_is_timerfd(state, fd)
                && !fd_is_signalfd(state, fd)
            {
                if fd >= SYS_MAX_FDS as u64 || state.fds[fd as usize] == -1 {
                    return -EBADF;
                }
                return -EFAULT;
            }
            let input = |offset: usize, bytes: &mut [u8]| {
                if buf == 0 {
                    return false;
                }
                // SAFETY: the caller passes a readable buffer
                // of `count` bytes; at most `count` are copied.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (buf as *const u8).add(offset),
                        bytes.as_mut_ptr(),
                        bytes.len(),
                    );
                }
                true
            };
            let (outcome, _sigpipe) =
                do_write(state, fd, count, count <= PIPE_BUF, &input);
            match outcome {
                IoOutcome::Done(result) => result,
                IoOutcome::WouldBlock => -EAGAIN,
            }
        }
        SYS_PIPE | SYS_PIPE2 => {
            let flags = if number == SYS_PIPE { 0 } else { args[1] };
            if args[0] == 0 {
                return -EFAULT;
            }
            match do_pipe(state, flags) {
                Ok((read_fd, write_fd)) => {
                    // SAFETY: the caller passes a writable
                    // int[2]; exactly those 8 bytes are written.
                    unsafe {
                        (args[0] as *mut i32).write_unaligned(read_fd as i32);
                        (args[0] as *mut i32).add(1).write_unaligned(write_fd as i32);
                    }
                    0
                }
                Err(err) => err,
            }
        }
        SYS_FCNTL => do_fcntl(state, args[0], args[1], args[2]),
        SYS_OPEN => {
            let (path_ptr, flags, mode) = (args[0], args[1], args[2] as u32);
            let access = flags & O_ACCMODE;
            if access == O_ACCMODE {
                return -EINVAL;
            }
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, path_ptr, &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            let existing = state.find(&path[..path_len]);
            let file_idx = match existing {
                Some(idx) => {
                    if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
                        return -EEXIST;
                    }
                    idx
                }
                None => {
                    if flags & O_CREAT == 0 {
                        // Distinguish a missing parent component the
                        // way Linux does: ENOENT either way here,
                        // ENOTDIR when a component is a plain file.
                        return match state.check_parent(&path[..path_len]) {
                            Err(err) => err,
                            Ok(()) => -ENOENT,
                        };
                    }
                    match state.create(&path[..path_len], false, mode) {
                        Ok(idx) => idx,
                        Err(err) => return err,
                    }
                }
            };
            let file = &mut state.files[file_idx];
            if file.is_dir && access != O_RDONLY {
                return -EISDIR;
            }
            if !file.is_dir && flags & O_DIRECTORY != 0 {
                return -ENOTDIR;
            }
            if flags & O_TRUNC != 0 && !file.is_dir && access != O_RDONLY {
                file.len = 0;
            }
            file.open_count += 1;
            let desc_idx = match state.descs.iter().position(|desc| !desc.used) {
                Some(idx) => idx,
                None => {
                    state.files[file_idx].open_count -= 1;
                    return -ENOSPC;
                }
            };
            state.descs[desc_idx] = OpenDesc {
                used: true,
                refs: 1,
                file: file_idx,
                offset: 0,
                access,
                append: flags & O_APPEND != 0,
                kind: DESC_FILE,
                pipe: 0,
                epoll: 0,
                eventfd: 0,
                timerfd: 0,
                signalfd: 0,
                nonblock: flags & O_NONBLOCK != 0,
                direct: false,
            };
            match state.alloc_fd_from(desc_idx, 0, flags & O_CLOEXEC != 0) {
                Ok(fd) => fd,
                Err(err) => {
                    state.descs[desc_idx].used = false;
                    state.files[file_idx].open_count -= 1;
                    err
                }
            }
        }
        SYS_CLOSE => state.close_fd(args[0]),
        SYS_STAT => {
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, args[0], &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            match state.find(&path[..path_len]) {
                None => -ENOENT,
                Some(idx) => {
                    let file = &state.files[idx];
                    let mode = if file.is_dir { 0o040000 } else { 0o100000 } | file.perm;
                    fill_stat(args[1], mode, file.len as i64, idx as u64 + 1)
                }
            }
        }
        SYS_FSTAT => {
            let fd = args[0];
            if fd < SYS_MAX_FDS as u64 && state.fds[fd as usize] < -1 {
                // stdin/stdout/stderr: a character device, as on Linux.
                return fill_stat(args[1], 0o020620, 0, 0);
            }
            match state.desc_of(fd) {
                Err(err) => err,
                Ok(desc_idx) => {
                    let desc = state.descs[desc_idx];
                    if desc.kind == DESC_EPOLL {
                        // An anonymous-inode descriptor: mode
                        // 0600 with no file type, as on Linux.
                        return fill_stat(
                            args[1],
                            0o600,
                            0,
                            0xE000 + desc.epoll as u64,
                        );
                    }
                    if desc.kind == DESC_EVENTFD {
                        // An anonymous-inode descriptor, like
                        // epoll: mode 0600, no file type.
                        return fill_stat(
                            args[1],
                            0o600,
                            0,
                            0xD000 + desc.eventfd as u64,
                        );
                    }
                    if desc.kind == DESC_TIMERFD {
                        // An anonymous-inode descriptor, like
                        // epoll and eventfd: mode 0600, no
                        // file type (unit-030).
                        return fill_stat(
                            args[1],
                            0o600,
                            0,
                            0xC000 + desc.timerfd as u64,
                        );
                    }
                    if desc.kind == DESC_SIGNALFD {
                        // An anonymous-inode descriptor, like
                        // epoll, eventfd and timerfd: mode
                        // 0600, no file type (unit-031).
                        return fill_stat(
                            args[1],
                            0o600,
                            0,
                            0xB000 + desc.signalfd as u64,
                        );
                    }
                    if desc.kind != DESC_FILE {
                        // A pipe is a FIFO, mode 0600, size 0.
                        return fill_stat(
                            args[1],
                            0o010600,
                            0,
                            0xF000 + desc.pipe as u64,
                        );
                    }
                    let file = &state.files[desc.file];
                    let mode = if file.is_dir { 0o040000 } else { 0o100000 } | file.perm;
                    fill_stat(args[1], mode, file.len as i64, desc.file as u64 + 1)
                }
            }
        }
        SYS_LSEEK => {
            let (fd, offset, whence) = (args[0], args[1] as i64, args[2]);
            if fd < SYS_MAX_FDS as u64 && state.fds[fd as usize] < -1 {
                return -ESPIPE;
            }
            let desc_idx = match state.desc_of(fd) {
                Ok(idx) => idx,
                Err(err) => return err,
            };
            let desc = state.descs[desc_idx];
            if desc.kind == DESC_EPOLL || desc.kind == DESC_EVENTFD {
                return 0; // Linux lets lseek on epoll/eventfd succeed.
            }
            if desc.kind == DESC_TIMERFD || desc.kind == DESC_SIGNALFD {
                // Linux lets lseek on a timerfd or signalfd
                // succeed and return 0 for
                // SEEK_SET..SEEK_HOLE; any other whence is
                // -EINVAL (unit-030, unit-031).
                return if (0..=4).contains(&(args[2] as i32)) {
                    0
                } else {
                    -EINVAL
                };
            }
            if desc.kind != DESC_FILE {
                return -ESPIPE; // Pipes cannot be seeked.
            }
            let base = match whence {
                0 => 0i64,                                     // SEEK_SET
                1 => desc.offset as i64,                       // SEEK_CUR
                2 => state.files[desc.file].len as i64,        // SEEK_END
                _ => return -EINVAL,
            };
            let new_offset = base + offset;
            if new_offset < 0 {
                return -EINVAL;
            }
            state.descs[desc_idx].offset = new_offset as usize;
            new_offset
        }
        SYS_BRK => {
            let base = state.brk_arena.as_mut_ptr() as u64;
            let current = base + state.brk_len as u64;
            let wanted = args[0];
            if wanted == 0 {
                return current as i64;
            }
            if wanted < base || wanted > base + SYS_BRK_MAX as u64 {
                return current as i64; // Linux: failure returns the old break.
            }
            let new_len = (wanted - base) as usize;
            if new_len > state.brk_len {
                // Newly exposed heap pages read as zero, as on Linux.
                for byte in &mut state.brk_arena[state.brk_len..new_len] {
                    *byte = 0;
                }
            }
            state.brk_len = new_len;
            wanted as i64
        }
        SYS_SCHED_YIELD => 0,
        SYS_DUP => do_dup(state, args[0], 0, false),
        SYS_DUP2 => do_dup2(state, args[0], args[1]),
        // SAFETY: single-threaded kernel; the process model sets
        // these before running a process and restores pid 1 after.
        SYS_GETPID | SYS_GETTID => unsafe {
            core::ptr::addr_of!(CURRENT_PID).read_volatile() as i64
        },
        SYS_GETPPID => unsafe {
            core::ptr::addr_of!(CURRENT_PPID).read_volatile() as i64
        },
        SYS_GETUID | SYS_GETGID | SYS_GETEUID | SYS_GETEGID => 0,
        SYS_UNAME => fill_uname(args[0]),
        SYS_GETCWD => {
            let (buf, size) = (args[0], args[1] as usize);
            if buf == 0 || size == 0 {
                return -EINVAL;
            }
            if size < state.cwd_len + 1 {
                return -ERANGE;
            }
            // SAFETY: the caller passes a writable buffer of `size`
            // bytes, checked above to hold the path and its NUL.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    state.cwd.as_ptr(),
                    buf as *mut u8,
                    state.cwd_len,
                );
                (buf as *mut u8).add(state.cwd_len).write(0);
            }
            // The raw Linux syscall returns the length including NUL.
            (state.cwd_len + 1) as i64
        }
        SYS_CHDIR => {
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, args[0], &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            match state.find(&path[..path_len]) {
                None => -ENOENT,
                Some(idx) if !state.files[idx].is_dir => -ENOTDIR,
                Some(_) => {
                    state.cwd = path;
                    state.cwd_len = path_len;
                    0
                }
            }
        }
        SYS_MKDIR => {
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, args[0], &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            if state.find(&path[..path_len]).is_some() {
                return -EEXIST;
            }
            match state.create(&path[..path_len], true, args[1] as u32) {
                Ok(_) => 0,
                Err(err) => err,
            }
        }
        SYS_RMDIR => {
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, args[0], &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            let idx = match state.find(&path[..path_len]) {
                None => return -ENOENT,
                Some(idx) => idx,
            };
            if !state.files[idx].is_dir {
                return -ENOTDIR;
            }
            if path_len == 1 {
                return -EBUSY;
            }
            // Non-empty when another entry lives directly under it.
            let prefix = &path[..path_len];
            let non_empty = state.files.iter().any(|file| {
                file.used
                    && !file.deleted
                    && file.path_len > path_len
                    && &file.path[..path_len] == prefix
                    && file.path[path_len] == b'/'
            });
            if non_empty {
                return -ENOTEMPTY;
            }
            state.files[idx].used = false;
            0
        }
        SYS_UNLINK => {
            let mut path = [0u8; SYS_PATH_MAX];
            let path_len = match resolve_path(state, args[0], &mut path) {
                Ok(len) => len,
                Err(err) => return err,
            };
            let idx = match state.find(&path[..path_len]) {
                None => return -ENOENT,
                Some(idx) => idx,
            };
            let file = &mut state.files[idx];
            if file.is_dir {
                return -EISDIR;
            }
            // The name goes now; the content lives until the last
            // open descriptor closes, as on Linux.
            file.deleted = true;
            file.path_len = 0;
            if file.open_count == 0 {
                file.used = false;
            }
            0
        }
        SYS_GETDENTS64 => {
            let (fd, buf, count) = (args[0], args[1], args[2] as usize);
            let desc_idx = match state.desc_of(fd) {
                Ok(idx) => idx,
                Err(err) => return err,
            };
            let desc = state.descs[desc_idx];
            if desc.kind != DESC_FILE {
                return -ENOTDIR;
            }
            let dir = state.files[desc.file];
            if !dir.is_dir {
                return -ENOTDIR;
            }
            if buf == 0 {
                return -EFAULT;
            }
            // Collect ".", ".." and the direct children.
            #[derive(Clone, Copy)]
            struct DirEntry {
                ino: u64,
                kind: u8,
                name: [u8; SYS_PATH_MAX],
                name_len: usize,
            }
            let mut entries = [DirEntry { ino: 0, kind: 0, name: [0; SYS_PATH_MAX], name_len: 0 };
                SYS_MAX_FILES + 2];
            let mut entry_count = 0;
            let dir_path = &dir.path[..dir.path_len];
            for (name, ino) in [(&b"."[..], desc.file as u64 + 1), (&b".." [..], 1)] {
                entries[entry_count].ino = ino;
                entries[entry_count].kind = 4; // DT_DIR
                entries[entry_count].name[..name.len()].copy_from_slice(name);
                entries[entry_count].name_len = name.len();
                entry_count += 1;
            }
            for (idx, file) in state.files.iter().enumerate() {
                if !file.used || file.deleted || idx == desc.file {
                    continue;
                }
                let path = &file.path[..file.path_len];
                let is_child = if dir.path_len == 1 {
                    path.len() > 1 && !path[1..].contains(&b'/')
                } else {
                    path.len() > dir.path_len
                        && &path[..dir.path_len] == dir_path
                        && path[dir.path_len] == b'/'
                        && !path[dir.path_len + 1..].contains(&b'/')
                };
                if is_child {
                    let name_start = if dir.path_len == 1 { 1 } else { dir.path_len + 1 };
                    let name = &path[name_start..];
                    entries[entry_count].ino = idx as u64 + 1;
                    entries[entry_count].kind = if file.is_dir { 4 } else { 8 }; // DT_DIR/DT_REG
                    entries[entry_count].name[..name.len()].copy_from_slice(name);
                    entries[entry_count].name_len = name.len();
                    entry_count += 1;
                }
            }
            // Emit linux_dirent64 records from the saved position.
            let mut written = 0usize;
            let mut index = desc.offset;
            while index < entry_count {
                let entry = entries[index];
                let reclen = (19 + entry.name_len + 1 + 7) & !7;
                if written + reclen > count {
                    if written == 0 {
                        return -EINVAL;
                    }
                    break;
                }
                // SAFETY: the caller passes a writable buffer of
                // `count` bytes; each record is checked to fit.
                unsafe {
                    let record = (buf as *mut u8).add(written);
                    core::ptr::write_bytes(record, 0, reclen);
                    (record as *mut u64).write_unaligned(entry.ino);
                    (record.add(8) as *mut i64).write_unaligned(index as i64 + 1);
                    (record.add(16) as *mut u16).write_unaligned(reclen as u16);
                    record.add(18).write(entry.kind);
                    core::ptr::copy_nonoverlapping(
                        entry.name.as_ptr(),
                        record.add(19),
                        entry.name_len,
                    );
                }
                written += reclen;
                index += 1;
            }
            state.descs[desc_idx].offset = index;
            written as i64
        }
        SYS_CLOCK_GETTIME => {
            // CLOCK_MONOTONIC (1) and CLOCK_MONOTONIC_RAW (4), from
            // the 100 Hz PIT tick count (unit-010).
            if args[0] != 1 && args[0] != 4 {
                return -EINVAL;
            }
            if args[1] == 0 {
                return -EFAULT;
            }
            // SAFETY: the tick counter is written by the timer IRQ
            // handler; a volatile read sees the current value.
            let ticks = unsafe { core::ptr::addr_of!(ferrum_timer_ticks).read_volatile() } as i64;
            // SAFETY: the caller passes a writable struct timespec.
            unsafe {
                (args[1] as *mut i64).write_unaligned(ticks / 100);
                (args[1] as *mut i64).add(1).write_unaligned((ticks % 100) * 10_000_000);
            }
            0
        }
        SYS_POLL | SYS_PPOLL => {
            // Direct dispatch (unit-026): no peer process can
            // change readiness while this runs, so a finite
            // timeout simply elapses against the tick clock
            // and an infinite one waits, as on Linux. User
            // programs under the process scheduler take the
            // blocking path in handle_process_event instead,
            // where a peer's write or close wakes the caller.
            // The ppoll signal mask has no process to apply to
            // here; only its size is validated.
            let (fds_ptr, nfds) = (args[0], args[1]);
            if nfds > MAX_POLL_FDS as u64 {
                return -EINVAL;
            }
            let timeout_ns: Option<u64> = if number == SYS_POLL {
                let timeout_ms = args[2] as i32;
                if timeout_ms < 0 {
                    None
                } else {
                    Some(timeout_ms as u64 * 1_000_000)
                }
            } else {
                if args[3] != 0 && args[4] != 8 {
                    return -EINVAL;
                }
                if args[2] == 0 {
                    None
                } else {
                    // SAFETY: the caller passes a readable
                    // struct timespec; exactly its two fields
                    // are read.
                    let (sec, nsec) = unsafe {
                        (
                            (args[2] as *const i64).read_unaligned(),
                            (args[2] as *const i64).add(1).read_unaligned(),
                        )
                    };
                    match timespec_ns(sec, nsec) {
                        Ok(ns) => Some(ns),
                        Err(err) => return err,
                    }
                }
            };
            if nfds > 0 && fds_ptr == 0 {
                return -EFAULT;
            }
            let mut entries = [PollEntry::empty(); MAX_POLL_FDS];
            let mut i = 0usize;
            while i < nfds as usize {
                // SAFETY: the caller passes a readable array
                // of nfds struct pollfd; the fd and events
                // fields of each are read.
                unsafe {
                    let at = (fds_ptr as *const u8).add(i * 8);
                    entries[i].fd = (at as *const i32).read_unaligned();
                    entries[i].events =
                        (at.add(4) as *const u16).read_unaligned();
                }
                i += 1;
            }
            let deadline = timeout_ns.map(deadline_after_ns);
            let mut revents = [0u16; MAX_POLL_FDS];
            let ready = loop {
                let ready =
                    eval_poll(state, &entries[..nfds as usize], &mut revents, 0);
                if ready > 0 {
                    break ready;
                }
                match deadline {
                    Some(at) if ticks_now() >= at => break 0,
                    Some(at) => wait_until_tick(at),
                    None => wait_until_tick(ticks_now() + 1),
                }
            };
            let mut i = 0usize;
            while i < nfds as usize {
                // SAFETY: the caller passes a writable array
                // of nfds struct pollfd; only each revents
                // field is written.
                unsafe {
                    ((fds_ptr as *mut u8).add(i * 8 + 6) as *mut u16)
                        .write_unaligned(revents[i]);
                }
                i += 1;
            }
            if number == SYS_PPOLL && args[2] != 0 {
                if let (Some(at), Some(original)) = (deadline, timeout_ns) {
                    let left = remaining_ns(at, original);
                    // SAFETY: the caller passes a writable
                    // struct timespec; Linux writes the time
                    // remaining back into it.
                    unsafe {
                        (args[2] as *mut i64)
                            .write_unaligned((left / 1_000_000_000) as i64);
                        (args[2] as *mut i64).add(1).write_unaligned(
                            (left % 1_000_000_000) as i64,
                        );
                    }
                }
            }
            ready
        }
        SYS_SELECT | SYS_PSELECT6 => {
            // Direct dispatch, as for poll above. The pselect6
            // signal mask is validated (struct shape and size)
            // but has no process to apply to here.
            let nfds_arg = args[0] as i64;
            if nfds_arg < 0 || nfds_arg as u64 > FD_SETSIZE {
                return -EINVAL;
            }
            let nfds = nfds_arg as u64;
            let timeout_ns: Option<u64> = if number == SYS_SELECT {
                if args[4] == 0 {
                    None
                } else {
                    // SAFETY: the caller passes a readable
                    // struct timeval; exactly its two fields
                    // are read.
                    let (sec, usec) = unsafe {
                        (
                            (args[4] as *const i64).read_unaligned(),
                            (args[4] as *const i64).add(1).read_unaligned(),
                        )
                    };
                    match timeval_ns(sec, usec) {
                        Ok(ns) => Some(ns),
                        Err(err) => return err,
                    }
                }
            } else {
                if args[5] != 0 {
                    // SAFETY: the caller passes a readable
                    // struct { sigset_t *ss; size_t ss_len; }.
                    let (ss, ss_len) = unsafe {
                        (
                            (args[5] as *const u64).read_unaligned(),
                            (args[5] as *const u64).add(1).read_unaligned(),
                        )
                    };
                    if ss != 0 && ss_len != 8 {
                        return -EINVAL;
                    }
                }
                if args[4] == 0 {
                    None
                } else {
                    // SAFETY: the caller passes a readable
                    // struct timespec; exactly its two fields
                    // are read.
                    let (sec, nsec) = unsafe {
                        (
                            (args[4] as *const i64).read_unaligned(),
                            (args[4] as *const i64).add(1).read_unaligned(),
                        )
                    };
                    match timespec_ns(sec, nsec) {
                        Ok(ns) => Some(ns),
                        Err(err) => return err,
                    }
                }
            };
            // Copy the three sets in, ignoring bits at or
            // above nfds, as Linux does.
            let words = nfds.div_ceil(64) as usize;
            let mut input = [0u64; 3];
            let mut bad_high = false;
            for set in 0..3 {
                let ptr = args[1 + set];
                if ptr == 0 {
                    continue;
                }
                let mut word = 0usize;
                while word < words {
                    // SAFETY: the caller passes a readable
                    // fd_set of FDS_BYTES(nfds) bytes.
                    let mut bits = unsafe {
                        (ptr as *const u64).add(word).read_unaligned()
                    };
                    let base = word as u64 * 64;
                    if base + 64 > nfds {
                        bits &= (1u64 << (nfds - base)) - 1;
                    }
                    if word == 0 {
                        input[set] = bits;
                    } else if bits != 0 {
                        bad_high = true;
                    }
                    word += 1;
                }
            }
            let deadline = timeout_ns.map(deadline_after_ns);
            let (ready, output) = loop {
                match eval_select(state, nfds, input, bad_high, 0) {
                    Err(err) => return err,
                    Ok((ready, output)) if ready > 0 => break (ready, output),
                    Ok(_) => match deadline {
                        Some(at) if ticks_now() >= at => {
                            break (0, [0u64; 3]);
                        }
                        Some(at) => wait_until_tick(at),
                        None => wait_until_tick(ticks_now() + 1),
                    },
                }
            };
            for set in 0..3 {
                let ptr = args[1 + set];
                if ptr == 0 {
                    continue;
                }
                let mut word = 0usize;
                while word < words {
                    // SAFETY: the caller passes a writable
                    // fd_set of FDS_BYTES(nfds) bytes; ready
                    // bits go in the first word, the rest is
                    // cleared, as on Linux.
                    unsafe {
                        (ptr as *mut u64).add(word).write_unaligned(
                            if word == 0 { output[set] } else { 0 },
                        );
                    }
                    word += 1;
                }
            }
            if args[4] != 0 {
                if let (Some(at), Some(original)) = (deadline, timeout_ns) {
                    let left = remaining_ns(at, original);
                    // SAFETY: the caller passes a writable
                    // timeval (select) or timespec (pselect6);
                    // Linux writes the time remaining back.
                    unsafe {
                        (args[4] as *mut i64)
                            .write_unaligned((left / 1_000_000_000) as i64);
                        (args[4] as *mut i64).add(1).write_unaligned(
                            if number == SYS_SELECT {
                                ((left % 1_000_000_000) / 1_000) as i64
                            } else {
                                (left % 1_000_000_000) as i64
                            },
                        );
                    }
                }
            }
            ready
        }
        SYS_EPOLL_CREATE | SYS_EPOLL_CREATE1 => {
            // Direct dispatch (unit-027). epoll_create's size
            // must be positive and is otherwise ignored;
            // epoll_create1 takes only EPOLL_CLOEXEC.
            if number == SYS_EPOLL_CREATE {
                if args[0] as i32 <= 0 {
                    return -EINVAL;
                }
                do_epoll_create(state, false)
            } else if args[0] & !O_CLOEXEC != 0 {
                -EINVAL
            } else {
                do_epoll_create(state, args[0] & O_CLOEXEC != 0)
            }
        }
        SYS_EPOLL_CTL => {
            // The event is copied in first for ADD/MOD, so a
            // null event is -EFAULT before either descriptor
            // is checked, as on Linux; DEL ignores it.
            let event = if args[1] == EPOLL_CTL_ADD || args[1] == EPOLL_CTL_MOD
            {
                if args[3] == 0 {
                    return -EFAULT;
                }
                // SAFETY: the caller passes a readable packed
                // struct epoll_event; its 12 bytes are read.
                let (events, data) = unsafe {
                    (
                        (args[3] as *const u32).read_unaligned(),
                        (args[3] as *const u8).add(4).cast::<u64>()
                            .read_unaligned(),
                    )
                };
                Some((events, data))
            } else {
                None
            };
            do_epoll_ctl(state, args[0], args[1], args[2], event)
        }
        SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT => {
            // Direct dispatch, as for poll: no peer can change
            // readiness here, so a finite timeout elapses
            // against the tick clock. The pwait signal mask
            // has no process to apply to; only its size is
            // validated, before the descriptors, as on Linux.
            if number == SYS_EPOLL_PWAIT && args[4] != 0 && args[5] != 8 {
                return -EINVAL;
            }
            let inst = match epoll_wait_instance(
                state,
                args[0],
                args[2] as i32 as i64,
            ) {
                Ok(inst) => inst,
                Err(err) => return err,
            };
            let timeout_ms = args[3] as i32;
            let deadline = if timeout_ms < 0 {
                None
            } else {
                Some(deadline_after_ns(timeout_ms as u64 * 1_000_000))
            };
            loop {
                let mut out = [(0u32, 0u64); MAX_EPOLL_ENTRIES];
                let mut indices = [0usize; MAX_EPOLL_ENTRIES];
                let count = epoll_collect(
                    state,
                    inst,
                    args[2] as usize,
                    &mut out,
                    &mut indices,
                    0,
                );
                if count > 0 {
                    if args[1] == 0 {
                        return -EFAULT;
                    }
                    let mut i = 0usize;
                    while i < count {
                        // SAFETY: the caller passes a writable
                        // array of maxevents packed struct
                        // epoll_event; only the first `count`
                        // 12-byte records are written.
                        unsafe {
                            let at = (args[1] as *mut u8).add(i * 12);
                            (at as *mut u32).write_unaligned(out[i].0);
                            at.add(4)
                                .cast::<u64>()
                                .write_unaligned(out[i].1);
                        }
                        i += 1;
                    }
                    epoll_commit(state, inst, &indices[..count], 0);
                    return count as i64;
                }
                match deadline {
                    Some(at) if ticks_now() >= at => return 0,
                    Some(at) => wait_until_tick(at),
                    None => wait_until_tick(ticks_now() + 1),
                }
            }
        }
        SYS_EVENTFD | SYS_EVENTFD2 => {
            // Direct dispatch (unit-029). The initial value
            // is an unsigned int; the old eventfd call takes
            // no flags.
            let flags = if number == SYS_EVENTFD { 0 } else { args[1] };
            do_eventfd_create(state, args[0] as u32, flags)
        }
        SYS_TIMERFD_CREATE => {
            // Direct dispatch (unit-030); the clock and
            // flags are ints.
            do_timerfd_create(state, args[0] as i32, args[1] as u32)
        }
        SYS_TIMERFD_SETTIME => {
            // The new value is copied in first, so a null
            // pointer is -EFAULT before the flags or the
            // descriptor are checked, as on Linux; the old
            // value is copied out after the timer is set.
            if args[2] == 0 {
                return -EFAULT;
            }
            // SAFETY: the caller passes a readable struct
            // itimerspec; exactly its four fields are read.
            let field = |at: usize| unsafe {
                (args[2] as *const i64).add(at).read_unaligned()
            };
            let new_value = [(field(0), field(1)), (field(2), field(3))];
            match do_timerfd_settime(state, args[0], args[1] as u32, new_value)
            {
                Ok(old) => {
                    if args[3] != 0 {
                        fill_itimerspec(args[3], old);
                    }
                    0
                }
                Err(err) => err,
            }
        }
        SYS_TIMERFD_GETTIME => {
            // The descriptor is checked before the buffer,
            // as on Linux: -EBADF/-EINVAL before -EFAULT.
            match do_timerfd_gettime(state, args[0]) {
                Ok(pair) => {
                    if args[1] == 0 {
                        -EFAULT
                    } else {
                        fill_itimerspec(args[1], pair);
                        0
                    }
                }
                Err(err) => err,
            }
        }
        SYS_SIGNALFD | SYS_SIGNALFD4 => {
            // Direct dispatch (unit-031): the sigset size
            // is -EINVAL before the mask copy is -EFAULT,
            // then the core validates flags and descriptor,
            // in the host kernel's order. The old signalfd
            // call takes no flags. There is no process here,
            // so the pending pool is empty.
            if args[2] != 8 {
                return -EINVAL;
            }
            if args[1] == 0 {
                return -EFAULT;
            }
            // SAFETY: the caller passes a readable sigset;
            // exactly its 8 bytes are read.
            let mask = unsafe { (args[1] as *const u64).read_unaligned() };
            let flags = if number == SYS_SIGNALFD { 0 } else { args[3] };
            do_signalfd(state, args[0] as i32 as i64, mask, flags, 0)
        }
        SYS_EXIT | SYS_EXIT_GROUP => args[0] as i64,
        _ => -ENOSYS,
    }
}

/// Three-argument convenience wrapper over the six-argument dispatch.
fn sys(number: u64, arg1: u64, arg2: u64, arg3: u64) -> i64 {
    syscall(number, [arg1, arg2, arg3, 0, 0, 0])
}

/// A user program. It knows nothing about the kernel except syscalls.
fn user_program() -> i64 {
    let message = b"Hello from user program via syscall\n";
    let written = sys(SYS_WRITE, 1, message.as_ptr() as u64, message.len() as u64);
    if written != message.len() as i64 {
        return -1;
    }
    let pid = sys(SYS_GETPID, 0, 0, 0);
    if pid != 1 {
        return -1;
    }
    let unknown = sys(9999, 0, 0, 0);
    if unknown != -ENOSYS {
        return -1;
    }
    sys(SYS_EXIT, 0, 0, 0)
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

/// Unit-020 check: the expanded Linux syscall ABI, exercised the
/// way a Linux program would use it, with exact results and exact
/// negated-errno failures checked at every step.
fn syscall_abi_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }

    // Directory and current-directory calls.
    check!(sys(SYS_MKDIR, c"/work".as_ptr() as u64, 0o755, 0) == 0,
        "FerrumOS: syscall mkdir failed\n");
    check!(sys(SYS_MKDIR, c"/work".as_ptr() as u64, 0o755, 0) == -EEXIST,
        "FerrumOS: syscall mkdir EEXIST mismatch\n");
    check!(sys(SYS_CHDIR, c"/work".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: syscall chdir failed\n");
    let mut cwd_buf = [0u8; 64];
    let cwd_len = sys(SYS_GETCWD, cwd_buf.as_mut_ptr() as u64, 64, 0);
    check!(cwd_len == 6 && &cwd_buf[..5] == b"/work" && cwd_buf[5] == 0,
        "FerrumOS: syscall getcwd mismatch\n");
    check!(sys(SYS_OPEN, c"missing.txt".as_ptr() as u64, O_RDONLY, 0) == -ENOENT,
        "FerrumOS: syscall open ENOENT mismatch\n");

    // Create, write, seek and read back a file by relative path.
    let fd = sys(SYS_OPEN, c"note.txt".as_ptr() as u64, O_RDWR | O_CREAT, 0o644);
    check!(fd == 3, "FerrumOS: syscall open fd mismatch\n");
    let message = b"FerrumOS syscall ABI";
    check!(sys(SYS_WRITE, fd as u64, message.as_ptr() as u64, message.len() as u64) == 20,
        "FerrumOS: syscall write mismatch\n");
    check!(sys(SYS_LSEEK, fd as u64, 0, 0) == 0, "FerrumOS: syscall lseek failed\n");
    let mut buf = [0u8; 64];
    check!(sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 64) == 20
        && &buf[..20] == message,
        "FerrumOS: syscall read mismatch\n");
    serial_write("FerrumOS: syscall open write read lseek OK\n");

    // dup shares the open file description and its offset.
    let dup_fd = sys(SYS_DUP, fd as u64, 0, 0);
    check!(dup_fd == 4, "FerrumOS: syscall dup fd mismatch\n");
    check!(sys(SYS_LSEEK, dup_fd as u64, 9, 0) == 9, "FerrumOS: syscall dup lseek failed\n");
    check!(sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 7) == 7
        && &buf[..7] == b"syscall",
        "FerrumOS: syscall dup shared offset mismatch\n");
    check!(sys(SYS_LSEEK, fd as u64, 0, 1) == 16, "FerrumOS: syscall SEEK_CUR mismatch\n");

    // O_APPEND writes at the end regardless of the offset.
    let append_fd = sys(SYS_OPEN, c"note.txt".as_ptr() as u64, O_WRONLY | O_APPEND, 0);
    check!(append_fd == 5, "FerrumOS: syscall append fd mismatch\n");
    check!(sys(SYS_WRITE, append_fd as u64, b"!".as_ptr() as u64, 1) == 1,
        "FerrumOS: syscall append write mismatch\n");
    check!(sys(SYS_CLOSE, append_fd as u64, 0, 0) == 0, "FerrumOS: syscall close failed\n");
    check!(sys(SYS_LSEEK, fd as u64, 0, 2) == 21, "FerrumOS: syscall SEEK_END mismatch\n");
    check!(sys(SYS_LSEEK, fd as u64, 0, 0) == 0, "FerrumOS: syscall rewind failed\n");
    check!(sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 64) == 21
        && &buf[..21] == b"FerrumOS syscall ABI!",
        "FerrumOS: syscall append read mismatch\n");
    serial_write("FerrumOS: syscall dup shared offset append OK\n");

    // fstat and stat report the Linux mode bits and size.
    let mut stat_buf = [0u8; 144];
    check!(sys(SYS_FSTAT, fd as u64, stat_buf.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: syscall fstat failed\n");
    let mode = u32::from_le_bytes([stat_buf[24], stat_buf[25], stat_buf[26], stat_buf[27]]);
    let size = i64::from_le_bytes([
        stat_buf[48], stat_buf[49], stat_buf[50], stat_buf[51],
        stat_buf[52], stat_buf[53], stat_buf[54], stat_buf[55],
    ]);
    check!(mode == 0o100644 && size == 21, "FerrumOS: syscall fstat fields mismatch\n");
    check!(sys(SYS_STAT, c"/work".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: syscall stat failed\n");
    let mode = u32::from_le_bytes([stat_buf[24], stat_buf[25], stat_buf[26], stat_buf[27]]);
    check!(mode == 0o040755, "FerrumOS: syscall stat dir mode mismatch\n");

    // getdents64 lists ".", ".." and the file, with types.
    let dir_fd = sys(SYS_OPEN, c".".as_ptr() as u64, O_RDONLY | O_DIRECTORY, 0);
    check!(dir_fd == 5, "FerrumOS: syscall open dir fd mismatch\n");
    let mut dents = [0u8; 512];
    let dents_len = sys(SYS_GETDENTS64, dir_fd as u64, dents.as_mut_ptr() as u64, 512);
    check!(dents_len > 0, "FerrumOS: syscall getdents64 failed\n");
    let (mut saw_dot, mut saw_dotdot, mut saw_note) = (false, false, false);
    let mut pos = 0usize;
    while pos < dents_len as usize {
        let reclen = u16::from_le_bytes([dents[pos + 16], dents[pos + 17]]) as usize;
        check!(reclen >= 20 && pos + reclen <= dents_len as usize,
            "FerrumOS: syscall getdents64 record mismatch\n");
        let name = &dents[pos + 19..pos + reclen];
        let name_len = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
        match &name[..name_len] {
            b"." => saw_dot = dents[pos + 18] == 4,
            b".." => saw_dotdot = dents[pos + 18] == 4,
            b"note.txt" => saw_note = dents[pos + 18] == 8,
            _ => {}
        }
        pos += reclen;
    }
    check!(saw_dot && saw_dotdot && saw_note, "FerrumOS: syscall getdents64 names mismatch\n");
    check!(sys(SYS_CLOSE, dir_fd as u64, 0, 0) == 0, "FerrumOS: syscall close dir failed\n");
    serial_write("FerrumOS: syscall stat fstat getdents64 OK\n");

    // uname, identity, brk and the monotonic clock.
    let mut uts = [0u8; 6 * 65];
    check!(sys(SYS_UNAME, uts.as_mut_ptr() as u64, 0, 0) == 0,
        "FerrumOS: syscall uname failed\n");
    check!(&uts[..8] == b"FerrumOS" && &uts[4 * 65..4 * 65 + 6] == b"x86_64",
        "FerrumOS: syscall uname fields mismatch\n");
    check!(sys(SYS_GETPID, 0, 0, 0) == 1 && sys(SYS_GETPPID, 0, 0, 0) == 0
        && sys(SYS_GETUID, 0, 0, 0) == 0 && sys(SYS_GETTID, 0, 0, 0) == 1,
        "FerrumOS: syscall identity mismatch\n");
    let break_start = sys(SYS_BRK, 0, 0, 0);
    check!(break_start > 0, "FerrumOS: syscall brk query failed\n");
    check!(sys(SYS_BRK, (break_start + 4096) as u64, 0, 0) == break_start + 4096,
        "FerrumOS: syscall brk grow failed\n");
    // SAFETY: the grown break arena is writable kernel memory the
    // syscall just handed to the program.
    unsafe {
        ((break_start + 4000) as *mut u8).write(0x5A);
        check!(((break_start + 4000) as *const u8).read() == 0x5A,
            "FerrumOS: syscall brk memory mismatch\n");
    }
    check!(sys(SYS_BRK, break_start as u64, 0, 0) == break_start,
        "FerrumOS: syscall brk shrink failed\n");
    check!(sys(SYS_BRK, (break_start + 10_000_000) as u64, 0, 0) == break_start,
        "FerrumOS: syscall brk failure mismatch\n");
    let mut ts1 = [0i64; 2];
    let mut ts2 = [0i64; 2];
    check!(sys(SYS_CLOCK_GETTIME, 1, ts1.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: syscall clock_gettime failed\n");
    check!(sys(SYS_CLOCK_GETTIME, 1, ts2.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: syscall clock_gettime again failed\n");
    check!(ts1[1] >= 0 && ts1[1] < 1_000_000_000
        && (ts2[0] > ts1[0] || (ts2[0] == ts1[0] && ts2[1] >= ts1[1])),
        "FerrumOS: syscall clock monotonic mismatch\n");
    serial_write("FerrumOS: syscall uname brk clock identity OK\n");

    // Exact negated-errno failures, as Linux returns them.
    check!(sys(SYS_READ, 99, buf.as_mut_ptr() as u64, 1) == -EBADF,
        "FerrumOS: syscall EBADF mismatch\n");
    check!(sys(SYS_WRITE, 1, 0, 3) == -EFAULT, "FerrumOS: syscall EFAULT mismatch\n");
    check!(sys(9999, 0, 0, 0) == -ENOSYS, "FerrumOS: syscall ENOSYS mismatch\n");
    check!(sys(SYS_LSEEK, 1, 0, 0) == -ESPIPE, "FerrumOS: syscall ESPIPE mismatch\n");
    check!(sys(SYS_CHDIR, c"note.txt".as_ptr() as u64, 0, 0) == -ENOTDIR,
        "FerrumOS: syscall ENOTDIR mismatch\n");
    check!(sys(SYS_UNLINK, c"/work".as_ptr() as u64, 0, 0) == -EISDIR,
        "FerrumOS: syscall EISDIR mismatch\n");
    check!(sys(SYS_RMDIR, c"/work".as_ptr() as u64, 0, 0) == -ENOTEMPTY,
        "FerrumOS: syscall ENOTEMPTY mismatch\n");
    serial_write("FerrumOS: syscall errno semantics OK\n");

    // Unlink removes the name; the open file stays readable.
    check!(sys(SYS_UNLINK, c"note.txt".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: syscall unlink failed\n");
    check!(sys(SYS_OPEN, c"note.txt".as_ptr() as u64, O_RDONLY, 0) == -ENOENT,
        "FerrumOS: syscall unlink ENOENT mismatch\n");
    check!(sys(SYS_LSEEK, fd as u64, 0, 0) == 0, "FerrumOS: syscall unlink lseek failed\n");
    check!(sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 8) == 8
        && &buf[..8] == b"FerrumOS",
        "FerrumOS: syscall unlink open read mismatch\n");
    check!(sys(SYS_CLOSE, dup_fd as u64, 0, 0) == 0, "FerrumOS: syscall close dup failed\n");
    check!(sys(SYS_CLOSE, fd as u64, 0, 0) == 0, "FerrumOS: syscall close fd failed\n");
    check!(sys(SYS_CLOSE, fd as u64, 0, 0) == -EBADF,
        "FerrumOS: syscall double close mismatch\n");
    check!(sys(SYS_CHDIR, c"/".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: syscall chdir root failed\n");
    check!(sys(SYS_RMDIR, c"/work".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: syscall rmdir failed\n");
    check!(sys(SYS_STAT, c"/work".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == -ENOENT,
        "FerrumOS: syscall rmdir stat mismatch\n");
    serial_write("FerrumOS: syscall unlink open file OK\n");
    serial_write("FerrumOS: unit-020 verified\n");
    true
}

/// Unit-021: coreutils in Rust — ls, cat, echo, cp, rm.
///
/// These are user programs in the GNU coreutils sense: they know
/// nothing about kernel internals and reach the system only through
/// the Linux-numbered syscall dispatch (unit-020), write to stdout
/// (fd 1) and stderr (fd 2), and return GNU-style exit codes
/// (0 success, 1 error, 2 for ls usage/access trouble). Output and
/// diagnostics follow the GNU reference behaviour: one name per
/// line when stdout is not a terminal, sorted directory listings,
/// dotfiles hidden unless -a, and
/// "prog: cannot ... 'path': <errno string>" error messages.
const CU_PATH_MAX: usize = 128;
const CU_FLAG_A: u64 = 1;
const CU_FLAG_R: u64 = 2;
const CU_FLAG_F: u64 = 4;

/// Write all bytes to a descriptor; false on error.
fn cu_write(fd: u64, bytes: &[u8]) -> bool {
    let mut done = 0;
    while done < bytes.len() {
        let n = sys(SYS_WRITE, fd, bytes[done..].as_ptr() as u64, (bytes.len() - done) as u64);
        if n <= 0 {
            return false;
        }
        done += n as usize;
    }
    true
}

fn cu_out(bytes: &[u8]) -> bool {
    cu_write(1, bytes)
}

fn cu_err(bytes: &[u8]) -> bool {
    cu_write(2, bytes)
}

/// The strerror text for the errnos coreutils can meet.
fn cu_strerror(errno: i64) -> &'static [u8] {
    match errno {
        ENOENT => b"No such file or directory",
        EBADF => b"Bad file descriptor",
        EFAULT => b"Bad address",
        EBUSY => b"Device or resource busy",
        EEXIST => b"File exists",
        ENOTDIR => b"Not a directory",
        EISDIR => b"Is a directory",
        EINVAL => b"Invalid argument",
        ENOSPC => b"No space left on device",
        ENAMETOOLONG => b"File name too long",
        ENOTEMPTY => b"Directory not empty",
        _ => b"Unknown error",
    }
}

/// "<prog>: <what> '<path>': <strerror>\n" on stderr, GNU style.
fn cu_error_path(prog: &[u8], what: &[u8], path: &[u8], errno: i64) {
    cu_err(prog);
    cu_err(b": ");
    cu_err(what);
    cu_err(b" '");
    cu_err(path);
    cu_err(b"': ");
    cu_err(cu_strerror(errno));
    cu_err(b"\n");
}

/// "<prog>: <path>: <strerror>\n" on stderr (cat style, no quotes).
fn cu_error_plain(prog: &[u8], path: &[u8], errno: i64) {
    cu_err(prog);
    cu_err(b": ");
    cu_err(path);
    cu_err(b": ");
    cu_err(cu_strerror(errno));
    cu_err(b"\n");
}

/// GNU invalid-option diagnostic.
fn cu_invalid_option(prog: &[u8], flag: u8) {
    cu_err(prog);
    cu_err(b": invalid option -- '");
    cu_err(&[flag]);
    cu_err(b"'\nTry '");
    cu_err(prog);
    cu_err(b" --help' for more information.\n");
}

/// Copy a path argument into a NUL-terminated buffer for syscalls.
/// None when it cannot fit.
fn cu_cstr(path: &[u8], out: &mut [u8; CU_PATH_MAX]) -> Option<u64> {
    if path.len() >= CU_PATH_MAX {
        return None;
    }
    out[..path.len()].copy_from_slice(path);
    out[path.len()] = 0;
    Some(out.as_ptr() as u64)
}

/// The stat fields coreutils use.
struct CuStat {
    mode: u32,
    ino: u64,
}

impl CuStat {
    fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
    fn perm(&self) -> u32 {
        self.mode & 0o7777
    }
}

fn cu_parse_stat(buf: &[u8; 144]) -> CuStat {
    CuStat {
        ino: u64::from_le_bytes([buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]]),
        mode: u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]),
    }
}

fn cu_stat(path: &[u8]) -> Result<CuStat, i64> {
    let mut cpath = [0u8; CU_PATH_MAX];
    let ptr = cu_cstr(path, &mut cpath).ok_or(ENAMETOOLONG)?;
    let mut buf = [0u8; 144];
    let rc = sys(SYS_STAT, ptr, buf.as_mut_ptr() as u64, 0);
    if rc < 0 {
        return Err(-rc);
    }
    Ok(cu_parse_stat(&buf))
}

fn cu_fstat(fd: u64) -> Result<CuStat, i64> {
    let mut buf = [0u8; 144];
    let rc = sys(SYS_FSTAT, fd, buf.as_mut_ptr() as u64, 0);
    if rc < 0 {
        return Err(-rc);
    }
    Ok(cu_parse_stat(&buf))
}

fn cu_open(path: &[u8], flags: u64, mode: u32) -> Result<u64, i64> {
    let mut cpath = [0u8; CU_PATH_MAX];
    let ptr = cu_cstr(path, &mut cpath).ok_or(ENAMETOOLONG)?;
    let rc = sys(SYS_OPEN, ptr, flags, mode as u64);
    if rc < 0 {
        Err(-rc)
    } else {
        Ok(rc as u64)
    }
}

fn cu_flag_bit(flag: u8) -> u64 {
    match flag {
        b'a' => CU_FLAG_A,
        b'r' | b'R' => CU_FLAG_R,
        b'f' => CU_FLAG_F,
        _ => 0,
    }
}

/// Split arguments into flags and operands, GNU style: "--" ends
/// option parsing, single-dash groups combine. Err(flag) names the
/// unknown option; Err(0) means too many operands.
fn cu_parse<'a>(
    args: &[&'a [u8]],
    allowed: u64,
    operands: &mut [&'a [u8]; 8],
) -> Result<(u64, usize), u8> {
    let mut flags = 0u64;
    let mut count = 0usize;
    let mut only_operands = false;
    for &arg in args {
        if !only_operands && arg == b"--" {
            only_operands = true;
            continue;
        }
        if !only_operands && arg.len() > 1 && arg[0] == b'-' {
            for &flag in &arg[1..] {
                let bit = cu_flag_bit(flag);
                if bit == 0 || allowed & bit == 0 {
                    return Err(flag);
                }
                flags |= bit;
            }
        } else {
            if count >= operands.len() {
                return Err(0);
            }
            operands[count] = arg;
            count += 1;
        }
    }
    Ok((flags, count))
}

/// Report a cu_parse failure the GNU way.
fn cu_parse_error(prog: &[u8], flag: u8) {
    if flag == 0 {
        cu_err(prog);
        cu_err(b": too many operands\n");
    } else {
        cu_invalid_option(prog, flag);
    }
}

/// Read a directory's entry names through getdents64.
fn cu_read_dir(
    path: &[u8],
    names: &mut [[u8; 64]; 18],
    lens: &mut [usize; 18],
) -> Result<usize, i64> {
    let fd = cu_open(path, O_RDONLY | O_DIRECTORY, 0)?;
    let mut count = 0usize;
    loop {
        let mut buf = [0u8; 512];
        let n = sys(SYS_GETDENTS64, fd, buf.as_mut_ptr() as u64, 512);
        if n < 0 {
            sys(SYS_CLOSE, fd, 0, 0);
            return Err(-n);
        }
        if n == 0 {
            break;
        }
        let mut pos = 0usize;
        while pos < n as usize {
            let reclen = u16::from_le_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if reclen < 20 || pos + reclen > n as usize {
                sys(SYS_CLOSE, fd, 0, 0);
                return Err(EINVAL);
            }
            let raw = &buf[pos + 19..pos + reclen];
            let name_len = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
            if count < names.len() && name_len < 64 {
                names[count][..name_len].copy_from_slice(&raw[..name_len]);
                lens[count] = name_len;
                count += 1;
            }
            pos += reclen;
        }
    }
    sys(SYS_CLOSE, fd, 0, 0);
    Ok(count)
}

/// Join a directory and a name into `out`, returning the length.
fn cu_join(dir: &[u8], name: &[u8], out: &mut [u8; CU_PATH_MAX]) -> Option<usize> {
    let sep = if dir == b"/" { 0 } else { 1 };
    let total = dir.len() + sep + name.len();
    if total >= CU_PATH_MAX {
        return None;
    }
    out[..dir.len()].copy_from_slice(dir);
    if sep == 1 {
        out[dir.len()] = b'/';
    }
    out[dir.len() + sep..total].copy_from_slice(name);
    Some(total)
}

/// The final component of a path, ignoring trailing slashes.
fn cu_basename(path: &[u8]) -> &[u8] {
    let mut end = path.len();
    while end > 1 && path[end - 1] == b'/' {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && path[start - 1] != b'/' {
        start -= 1;
    }
    &path[start..end]
}

/// echo: print the arguments separated by single spaces. A leading
/// -n suppresses the trailing newline, as in GNU echo.
fn coreutil_echo(args: &[&[u8]]) -> i64 {
    let mut start = 0;
    let mut newline = true;
    while start < args.len() && args[start] == b"-n" {
        newline = false;
        start += 1;
    }
    let mut ok = true;
    for (i, arg) in args[start..].iter().enumerate() {
        if i > 0 {
            ok &= cu_out(b" ");
        }
        ok &= cu_out(arg);
    }
    if newline {
        ok &= cu_out(b"\n");
    }
    if ok { 0 } else { 1 }
}

/// Copy a descriptor to stdout in chunks.
fn cu_cat_fd(fd: u64) -> bool {
    loop {
        let mut buf = [0u8; 256];
        let n = sys(SYS_READ, fd, buf.as_mut_ptr() as u64, 256);
        if n < 0 {
            return false;
        }
        if n == 0 {
            return true;
        }
        if !cu_out(&buf[..n as usize]) {
            return false;
        }
    }
}

/// cat: concatenate files to stdout. With no operand, read stdin.
/// A failing operand is reported and the rest still print; the
/// exit code is 1 if any operand failed.
fn coreutil_cat(args: &[&[u8]]) -> i64 {
    let mut operands: [&[u8]; 8] = [b""; 8];
    let (_, count) = match cu_parse(args, 0, &mut operands) {
        Ok(parsed) => parsed,
        Err(flag) => {
            cu_parse_error(b"cat", flag);
            return 1;
        }
    };
    if count == 0 {
        return if cu_cat_fd(0) { 0 } else { 1 };
    }
    let mut status = 0;
    for &path in &operands[..count] {
        match cu_open(path, O_RDONLY, 0) {
            Err(errno) => {
                cu_error_plain(b"cat", path, errno);
                status = 1;
            }
            Ok(fd) => {
                let is_dir = matches!(cu_fstat(fd), Ok(st) if st.is_dir());
                if is_dir {
                    cu_error_plain(b"cat", path, EISDIR);
                    status = 1;
                } else if !cu_cat_fd(fd) {
                    status = 1;
                }
                sys(SYS_CLOSE, fd, 0, 0);
            }
        }
    }
    status
}

/// Print one directory's entries, sorted, one per line. Dotfiles
/// are hidden unless `show_all` (-a), as in GNU ls.
fn cu_list_dir(path: &[u8], show_all: bool) -> Result<(), i64> {
    let mut names = [[0u8; 64]; 18];
    let mut lens = [0usize; 18];
    let count = cu_read_dir(path, &mut names, &mut lens)?;
    // Insertion sort by name bytes (the reference sort order).
    for i in 1..count {
        let mut j = i;
        while j > 0 && names[j][..lens[j]] < names[j - 1][..lens[j - 1]] {
            names.swap(j, j - 1);
            lens.swap(j, j - 1);
            j -= 1;
        }
    }
    for i in 0..count {
        let name = &names[i][..lens[i]];
        if !show_all && name.first() == Some(&b'.') {
            continue;
        }
        cu_out(name);
        cu_out(b"\n");
    }
    Ok(())
}

/// ls: list directory contents (default ".") or name file
/// operands. With several operands, files print first, then each
/// directory under a "<path>:" header separated by a blank line.
/// Access trouble exits 2, as in GNU ls.
fn coreutil_ls(args: &[&[u8]]) -> i64 {
    let mut operands: [&[u8]; 8] = [b""; 8];
    let (flags, count) = match cu_parse(args, CU_FLAG_A, &mut operands) {
        Ok(parsed) => parsed,
        Err(flag) => {
            cu_parse_error(b"ls", flag);
            return 2;
        }
    };
    let default_operand: [&[u8]; 1] = [b"."];
    let operands: &[&[u8]] = if count == 0 { &default_operand } else { &operands[..count] };
    let show_all = flags & CU_FLAG_A != 0;

    let mut status = 0;
    let mut files: [&[u8]; 8] = [b""; 8];
    let mut file_count = 0;
    let mut dirs: [&[u8]; 8] = [b""; 8];
    let mut dir_count = 0;
    for &path in operands {
        match cu_stat(path) {
            Err(errno) => {
                cu_error_path(b"ls", b"cannot access", path, errno);
                status = 2;
            }
            Ok(st) if st.is_dir() => {
                dirs[dir_count] = path;
                dir_count += 1;
            }
            Ok(_) => {
                files[file_count] = path;
                file_count += 1;
            }
        }
    }
    // GNU ls sorts the file operands.
    for i in 1..file_count {
        let mut j = i;
        while j > 0 && files[j] < files[j - 1] {
            files.swap(j, j - 1);
            j -= 1;
        }
    }
    for &path in &files[..file_count] {
        cu_out(path);
        cu_out(b"\n");
    }
    let multiple = operands.len() > 1;
    let mut first_group = file_count == 0;
    for &path in &dirs[..dir_count] {
        if multiple {
            if !first_group {
                cu_out(b"\n");
            }
            cu_out(path);
            cu_out(b":\n");
        }
        first_group = false;
        if let Err(errno) = cu_list_dir(path, show_all) {
            cu_error_path(b"ls", b"cannot open directory", path, errno);
            status = 2;
        }
    }
    status
}

/// Copy one regular file's content. Err((is_dst, errno)) says which
/// side failed so the caller can word the diagnostic.
fn cu_copy_file(src: &[u8], dst: &[u8], perm: u32) -> Result<(), (bool, i64)> {
    let src_fd = cu_open(src, O_RDONLY, 0).map_err(|errno| (false, errno))?;
    let dst_fd = match cu_open(dst, O_WRONLY | O_CREAT | O_TRUNC, perm) {
        Ok(fd) => fd,
        Err(errno) => {
            sys(SYS_CLOSE, src_fd, 0, 0);
            return Err((true, errno));
        }
    };
    let mut result = Ok(());
    loop {
        let mut buf = [0u8; 256];
        let n = sys(SYS_READ, src_fd, buf.as_mut_ptr() as u64, 256);
        if n < 0 {
            result = Err((false, -n));
            break;
        }
        if n == 0 {
            break;
        }
        if !cu_write(dst_fd, &buf[..n as usize]) {
            result = Err((true, ENOSPC));
            break;
        }
    }
    sys(SYS_CLOSE, src_fd, 0, 0);
    sys(SYS_CLOSE, dst_fd, 0, 0);
    result
}

/// Copy a file or, recursively, a whole directory tree.
fn cu_copy_tree(src: &[u8], dst: &[u8]) -> i64 {
    let st = match cu_stat(src) {
        Ok(st) => st,
        Err(errno) => {
            cu_error_path(b"cp", b"cannot stat", src, errno);
            return 1;
        }
    };
    if !st.is_dir() {
        return match cu_copy_file(src, dst, st.perm()) {
            Ok(()) => 0,
            Err((true, errno)) => {
                cu_error_path(b"cp", b"cannot create regular file", dst, errno);
                1
            }
            Err((false, errno)) => {
                cu_err(b"cp: cannot open '");
                cu_err(src);
                cu_err(b"' for reading: ");
                cu_err(cu_strerror(errno));
                cu_err(b"\n");
                1
            }
        };
    }
    let mut cpath = [0u8; CU_PATH_MAX];
    let mkdir_rc = match cu_cstr(dst, &mut cpath) {
        Some(ptr) => sys(SYS_MKDIR, ptr, st.perm() as u64, 0),
        None => -ENAMETOOLONG,
    };
    if mkdir_rc < 0 && mkdir_rc != -EEXIST {
        cu_error_path(b"cp", b"cannot create directory", dst, -mkdir_rc);
        return 1;
    }
    let mut names = [[0u8; 64]; 18];
    let mut lens = [0usize; 18];
    let count = match cu_read_dir(src, &mut names, &mut lens) {
        Ok(count) => count,
        Err(errno) => {
            cu_error_path(b"cp", b"cannot open directory", src, errno);
            return 1;
        }
    };
    let mut status = 0;
    for i in 0..count {
        let name = &names[i][..lens[i]];
        if name == b"." || name == b".." {
            continue;
        }
        let mut src_child = [0u8; CU_PATH_MAX];
        let mut dst_child = [0u8; CU_PATH_MAX];
        match (cu_join(src, name, &mut src_child), cu_join(dst, name, &mut dst_child)) {
            (Some(src_len), Some(dst_len)) => {
                status |= cu_copy_tree(&src_child[..src_len], &dst_child[..dst_len]);
            }
            _ => {
                cu_error_path(b"cp", b"cannot copy", src, ENAMETOOLONG);
                status = 1;
            }
        }
    }
    status
}

/// cp: copy files, or directory trees with -r. When the
/// destination is an existing directory, sources land inside it
/// under their base names; several sources require that.
fn coreutil_cp(args: &[&[u8]]) -> i64 {
    let mut operands: [&[u8]; 8] = [b""; 8];
    let (flags, count) = match cu_parse(args, CU_FLAG_R, &mut operands) {
        Ok(parsed) => parsed,
        Err(flag) => {
            cu_parse_error(b"cp", flag);
            return 1;
        }
    };
    if count == 0 {
        cu_err(b"cp: missing file operand\nTry 'cp --help' for more information.\n");
        return 1;
    }
    if count == 1 {
        cu_err(b"cp: missing destination file operand after '");
        cu_err(operands[0]);
        cu_err(b"'\nTry 'cp --help' for more information.\n");
        return 1;
    }
    let recursive = flags & CU_FLAG_R != 0;
    let dst = operands[count - 1];
    let dst_stat = cu_stat(dst);
    let dst_is_dir = matches!(dst_stat, Ok(ref st) if st.is_dir());
    if count > 2 && !dst_is_dir {
        match dst_stat {
            Err(errno) => cu_error_path(b"cp", b"target", dst, errno),
            Ok(_) => {
                cu_err(b"cp: target '");
                cu_err(dst);
                cu_err(b"' is not a directory\n");
            }
        }
        return 1;
    }
    let mut status = 0;
    for &src in &operands[..count - 1] {
        let st = match cu_stat(src) {
            Ok(st) => st,
            Err(errno) => {
                cu_error_path(b"cp", b"cannot stat", src, errno);
                status = 1;
                continue;
            }
        };
        if st.is_dir() && !recursive {
            cu_err(b"cp: -r not specified; omitting directory '");
            cu_err(src);
            cu_err(b"'\n");
            status = 1;
            continue;
        }
        let mut target_buf = [0u8; CU_PATH_MAX];
        let target: &[u8] = if dst_is_dir {
            match cu_join(dst, cu_basename(src), &mut target_buf) {
                Some(len) => &target_buf[..len],
                None => {
                    cu_error_path(b"cp", b"cannot copy", src, ENAMETOOLONG);
                    status = 1;
                    continue;
                }
            }
        } else {
            dst
        };
        if let Ok(target_stat) = cu_stat(target) {
            if target_stat.ino == st.ino && !st.is_dir() {
                cu_err(b"cp: '");
                cu_err(src);
                cu_err(b"' and '");
                cu_err(target);
                cu_err(b"' are the same file\n");
                status = 1;
                continue;
            }
            if st.is_dir() && !target_stat.is_dir() {
                cu_err(b"cp: cannot overwrite non-directory '");
                cu_err(target);
                cu_err(b"' with directory '");
                cu_err(src);
                cu_err(b"'\n");
                status = 1;
                continue;
            }
        }
        status |= cu_copy_tree(src, target);
    }
    status
}

/// Remove a file, or a whole directory tree (children first).
fn cu_remove_tree(path: &[u8]) -> i64 {
    let st = match cu_stat(path) {
        Ok(st) => st,
        Err(errno) => {
            cu_error_path(b"rm", b"cannot remove", path, errno);
            return 1;
        }
    };
    let mut cpath = [0u8; CU_PATH_MAX];
    let ptr = match cu_cstr(path, &mut cpath) {
        Some(ptr) => ptr,
        None => {
            cu_error_path(b"rm", b"cannot remove", path, ENAMETOOLONG);
            return 1;
        }
    };
    if !st.is_dir() {
        let rc = sys(SYS_UNLINK, ptr, 0, 0);
        if rc < 0 {
            cu_error_path(b"rm", b"cannot remove", path, -rc);
            return 1;
        }
        return 0;
    }
    let mut names = [[0u8; 64]; 18];
    let mut lens = [0usize; 18];
    let count = match cu_read_dir(path, &mut names, &mut lens) {
        Ok(count) => count,
        Err(errno) => {
            cu_error_path(b"rm", b"cannot remove", path, errno);
            return 1;
        }
    };
    let mut status = 0;
    for i in 0..count {
        let name = &names[i][..lens[i]];
        if name == b"." || name == b".." {
            continue;
        }
        let mut child = [0u8; CU_PATH_MAX];
        match cu_join(path, name, &mut child) {
            Some(len) => status |= cu_remove_tree(&child[..len]),
            None => {
                cu_error_path(b"rm", b"cannot remove", path, ENAMETOOLONG);
                status = 1;
            }
        }
    }
    let rc = sys(SYS_RMDIR, ptr, 0, 0);
    if rc < 0 {
        cu_error_path(b"rm", b"cannot remove", path, -rc);
        status = 1;
    }
    status
}

/// rm: remove files; directories need -r. -f ignores missing
/// operands (and a missing operand list). Removing "/" recursively
/// is refused, as in GNU rm.
fn coreutil_rm(args: &[&[u8]]) -> i64 {
    let mut operands: [&[u8]; 8] = [b""; 8];
    let (flags, count) = match cu_parse(args, CU_FLAG_R | CU_FLAG_F, &mut operands) {
        Ok(parsed) => parsed,
        Err(flag) => {
            cu_parse_error(b"rm", flag);
            return 1;
        }
    };
    let recursive = flags & CU_FLAG_R != 0;
    let force = flags & CU_FLAG_F != 0;
    if count == 0 {
        if force {
            return 0;
        }
        cu_err(b"rm: missing operand\nTry 'rm --help' for more information.\n");
        return 1;
    }
    let mut status = 0;
    for &path in &operands[..count] {
        if recursive && path == b"/" {
            cu_err(b"rm: it is dangerous to operate recursively on '/'\n");
            cu_err(b"rm: use --no-preserve-root to override this failsafe\n");
            status = 1;
            continue;
        }
        match cu_stat(path) {
            Err(ENOENT) if force => {}
            Err(errno) => {
                cu_error_path(b"rm", b"cannot remove", path, errno);
                status = 1;
            }
            Ok(st) if st.is_dir() && !recursive => {
                cu_error_path(b"rm", b"cannot remove", path, EISDIR);
                status = 1;
            }
            Ok(_) => status |= cu_remove_tree(path),
        }
    }
    status
}

/// Redirect stdout and stderr into /capture.txt so the check can
/// compare a coreutil's exact output bytes. Returns the saved
/// descriptors and the capture descriptor.
fn cu_capture_begin() -> Option<(u64, u64, u64)> {
    let cap = cu_open(b"/capture.txt", O_RDWR | O_CREAT | O_TRUNC, 0o644).ok()?;
    let saved_out = sys(SYS_DUP, 1, 0, 0);
    let saved_err = sys(SYS_DUP, 2, 0, 0);
    if saved_out < 0 || saved_err < 0 {
        return None;
    }
    sys(SYS_DUP2, cap, 1, 0);
    sys(SYS_DUP2, cap, 2, 0);
    Some((saved_out as u64, saved_err as u64, cap))
}

/// Restore stdout/stderr and read the captured bytes into `buf`.
fn cu_capture_end(saved_out: u64, saved_err: u64, cap: u64, buf: &mut [u8; 1024]) -> usize {
    sys(SYS_DUP2, saved_out, 1, 0);
    sys(SYS_DUP2, saved_err, 2, 0);
    sys(SYS_CLOSE, saved_out, 0, 0);
    sys(SYS_CLOSE, saved_err, 0, 0);
    sys(SYS_LSEEK, cap, 0, 0);
    let mut len = 0;
    loop {
        let n = sys(SYS_READ, cap, buf[len..].as_mut_ptr() as u64, (buf.len() - len) as u64);
        if n <= 0 {
            break;
        }
        len += n as usize;
        if len >= buf.len() {
            break;
        }
    }
    sys(SYS_CLOSE, cap, 0, 0);
    len
}

/// Create a file with exact content for the coreutils check.
fn cu_check_write(path: u64, content: &[u8]) -> bool {
    let fd = sys(SYS_OPEN, path, O_WRONLY | O_CREAT | O_TRUNC, 0o644);
    if fd < 0 {
        return false;
    }
    let written = cu_write(fd as u64, content);
    let closed = sys(SYS_CLOSE, fd as u64, 0, 0) == 0;
    written && closed
}

/// Unit-021 check: the five coreutils over the syscall interface,
/// with stdout/stderr captured through dup2 so output bytes, error
/// messages and exit codes are compared exactly against the GNU
/// reference behaviour, and filesystem effects verified by raw
/// syscalls afterwards.
fn coreutils_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    macro_rules! capture_check {
        ($buf:ident, $call:expr, $want_rc:expr, $want_out:expr, $msg:expr) => {{
            let (saved_out, saved_err, cap) = match cu_capture_begin() {
                Some(saved) => saved,
                None => {
                    serial_write("FerrumOS: coreutils capture failed\n");
                    return false;
                }
            };
            let rc = $call;
            let len = cu_capture_end(saved_out, saved_err, cap, &mut $buf);
            check!(rc == $want_rc && &$buf[..len] == $want_out, $msg);
        }};
    }

    // Fixture: /cu with two files, a dotfile and a subdirectory.
    check!(sys(SYS_MKDIR, c"/cu".as_ptr() as u64, 0o755, 0) == 0,
        "FerrumOS: coreutils mkdir fixture failed\n");
    check!(sys(SYS_CHDIR, c"/cu".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: coreutils chdir fixture failed\n");
    check!(cu_check_write(c"a.txt".as_ptr() as u64, b"alpha\n"),
        "FerrumOS: coreutils fixture a.txt failed\n");
    check!(cu_check_write(c"b.txt".as_ptr() as u64, b"beta\n"),
        "FerrumOS: coreutils fixture b.txt failed\n");
    check!(cu_check_write(c".hidden".as_ptr() as u64, b"secret\n"),
        "FerrumOS: coreutils fixture .hidden failed\n");
    check!(sys(SYS_MKDIR, c"sub".as_ptr() as u64, 0o755, 0) == 0,
        "FerrumOS: coreutils fixture sub failed\n");
    check!(cu_check_write(c"sub/c.txt".as_ptr() as u64, b"gamma\n"),
        "FerrumOS: coreutils fixture sub/c.txt failed\n");

    let mut buf = [0u8; 1024];

    // echo: spacing, -n, and the bare newline.
    capture_check!(buf, coreutil_echo(&[b"hello", b"world"]), 0, b"hello world\n",
        "FerrumOS: coreutils echo output mismatch\n");
    capture_check!(buf, coreutil_echo(&[b"-n", b"hi"]), 0, b"hi",
        "FerrumOS: coreutils echo -n mismatch\n");
    capture_check!(buf, coreutil_echo(&[]), 0, b"\n",
        "FerrumOS: coreutils echo empty mismatch\n");
    serial_write("FerrumOS: coreutils echo OK\n");

    // ls: sorted, dotfiles hidden, -a shows them, file operand,
    // exact error message and exit 2, invalid option exit 2.
    capture_check!(buf, coreutil_ls(&[]), 0, b"a.txt\nb.txt\nsub\n",
        "FerrumOS: coreutils ls output mismatch\n");
    capture_check!(buf, coreutil_ls(&[b"-a"]), 0, b".\n..\n.hidden\na.txt\nb.txt\nsub\n",
        "FerrumOS: coreutils ls -a mismatch\n");
    capture_check!(buf, coreutil_ls(&[b"a.txt"]), 0, b"a.txt\n",
        "FerrumOS: coreutils ls file operand mismatch\n");
    capture_check!(buf, coreutil_ls(&[b"nope"]), 2,
        b"ls: cannot access 'nope': No such file or directory\n",
        "FerrumOS: coreutils ls missing mismatch\n");
    capture_check!(buf, coreutil_ls(&[b"-z"]), 2,
        b"ls: invalid option -- 'z'\nTry 'ls --help' for more information.\n",
        "FerrumOS: coreutils ls invalid option mismatch\n");
    serial_write("FerrumOS: coreutils ls OK\n");

    // cat: concatenation, error-then-continue, directory error.
    capture_check!(buf, coreutil_cat(&[b"a.txt", b"b.txt"]), 0, b"alpha\nbeta\n",
        "FerrumOS: coreutils cat output mismatch\n");
    capture_check!(buf, coreutil_cat(&[b"nope", b"a.txt"]), 1,
        b"cat: nope: No such file or directory\nalpha\n",
        "FerrumOS: coreutils cat missing mismatch\n");
    capture_check!(buf, coreutil_cat(&[b"sub"]), 1, b"cat: sub: Is a directory\n",
        "FerrumOS: coreutils cat directory mismatch\n");
    serial_write("FerrumOS: coreutils cat OK\n");

    // cp: plain copy, copy into a directory, -r tree copy, and the
    // exact GNU diagnostics for the failure shapes.
    check!(coreutil_cp(&[b"a.txt", b"copy.txt"]) == 0,
        "FerrumOS: coreutils cp failed\n");
    capture_check!(buf, coreutil_cat(&[b"copy.txt"]), 0, b"alpha\n",
        "FerrumOS: coreutils cp content mismatch\n");
    check!(coreutil_cp(&[b"a.txt", b"sub"]) == 0,
        "FerrumOS: coreutils cp into dir failed\n");
    let mut stat_buf = [0u8; 144];
    check!(sys(SYS_STAT, c"sub/a.txt".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: coreutils cp into dir missing\n");
    capture_check!(buf, coreutil_cp(&[b"sub", b"dest"]), 1,
        b"cp: -r not specified; omitting directory 'sub'\n",
        "FerrumOS: coreutils cp omitting mismatch\n");
    check!(coreutil_cp(&[b"-r", b"sub", b"subcopy"]) == 0,
        "FerrumOS: coreutils cp -r failed\n");
    capture_check!(buf, coreutil_cat(&[b"subcopy/c.txt"]), 0, b"gamma\n",
        "FerrumOS: coreutils cp -r content mismatch\n");
    capture_check!(buf, coreutil_cp(&[b"nope", b"x"]), 1,
        b"cp: cannot stat 'nope': No such file or directory\n",
        "FerrumOS: coreutils cp missing mismatch\n");
    capture_check!(buf, coreutil_cp(&[b"a.txt", b"a.txt"]), 1,
        b"cp: 'a.txt' and 'a.txt' are the same file\n",
        "FerrumOS: coreutils cp same file mismatch\n");
    capture_check!(buf, coreutil_cp(&[b"a.txt"]), 1,
        b"cp: missing destination file operand after 'a.txt'\nTry 'cp --help' for more information.\n",
        "FerrumOS: coreutils cp missing operand mismatch\n");
    serial_write("FerrumOS: coreutils cp OK\n");

    // rm: plain remove, directory refusal, -r tree remove, missing
    // operand shapes, -f silence, and the root failsafe.
    check!(coreutil_rm(&[b"copy.txt"]) == 0, "FerrumOS: coreutils rm failed\n");
    check!(sys(SYS_STAT, c"copy.txt".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == -ENOENT,
        "FerrumOS: coreutils rm still exists\n");
    capture_check!(buf, coreutil_rm(&[b"subcopy"]), 1,
        b"rm: cannot remove 'subcopy': Is a directory\n",
        "FerrumOS: coreutils rm directory mismatch\n");
    check!(coreutil_rm(&[b"-r", b"subcopy"]) == 0,
        "FerrumOS: coreutils rm -r failed\n");
    check!(sys(SYS_STAT, c"subcopy/c.txt".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == -ENOENT,
        "FerrumOS: coreutils rm -r child remains\n");
    check!(sys(SYS_STAT, c"subcopy".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == -ENOENT,
        "FerrumOS: coreutils rm -r remains\n");
    capture_check!(buf, coreutil_rm(&[b"nope"]), 1,
        b"rm: cannot remove 'nope': No such file or directory\n",
        "FerrumOS: coreutils rm missing mismatch\n");
    check!(coreutil_rm(&[b"-f", b"nope"]) == 0,
        "FerrumOS: coreutils rm -f mismatch\n");
    capture_check!(buf, coreutil_rm(&[b"-r", b"/"]), 1,
        b"rm: it is dangerous to operate recursively on '/'\nrm: use --no-preserve-root to override this failsafe\n",
        "FerrumOS: coreutils rm root failsafe mismatch\n");
    serial_write("FerrumOS: coreutils rm OK\n");

    // Clean the fixture away with the tools themselves.
    check!(sys(SYS_CHDIR, c"/".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: coreutils chdir root failed\n");
    check!(coreutil_rm(&[b"-r", b"/cu"]) == 0,
        "FerrumOS: coreutils cleanup rm -r failed\n");
    check!(sys(SYS_STAT, c"/cu".as_ptr() as u64, stat_buf.as_mut_ptr() as u64, 0) == -ENOENT,
        "FerrumOS: coreutils cleanup remains\n");
    check!(sys(SYS_UNLINK, c"/capture.txt".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: coreutils capture unlink failed\n");
    serial_write("FerrumOS: unit-021 verified\n");
    true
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
/// The coreutils (unit-021) run as user programs over the syscall
/// interface; help, version, uname and exit stay shell built-ins.
fn shell_command(line: &[u8]) -> bool {
    // Split the line into words for the coreutils dispatch.
    let mut args: [&[u8]; 8] = [b""; 8];
    let mut arg_count = 0;
    for word in line.split(|&byte| byte == b' ') {
        if !word.is_empty() && arg_count < args.len() {
            args[arg_count] = word;
            arg_count += 1;
        }
    }
    if arg_count > 0 {
        let rest = &args[1..arg_count];
        match args[0] {
            b"ls" => {
                coreutil_ls(rest);
                return true;
            }
            b"cat" => {
                coreutil_cat(rest);
                return true;
            }
            b"echo" => {
                coreutil_echo(rest);
                return true;
            }
            b"cp" => {
                coreutil_cp(rest);
                return true;
            }
            b"rm" => {
                coreutil_rm(rest);
                return true;
            }
            _ => {}
        }
    }
    if line == b"help" {
        serial_write("FerrumOS shell commands: help, ls, cat, echo, cp, rm, version, uname, exit\n");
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

/// Framebuffer captured from GOP before ExitBootServices, so the
/// unit-019 window manager can keep drawing after firmware is gone.
static mut FB_BASE: u64 = 0;
static mut FB_WIDTH: usize = 0;
static mut FB_HEIGHT: usize = 0;
static mut FB_STRIDE: usize = 0;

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
        // SAFETY: single-threaded boot code; these statics are only
        // read later by the window manager after ExitBootServices.
        core::ptr::addr_of_mut!(FB_BASE).write_volatile((*mode).frame_buffer_base);
        core::ptr::addr_of_mut!(FB_WIDTH).write_volatile(width);
        core::ptr::addr_of_mut!(FB_HEIGHT).write_volatile(height);
        core::ptr::addr_of_mut!(FB_STRIDE).write_volatile(stride);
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
    // Unit-022: a fault while a ring 3 program is active kills
    // the program (Linux SIGSEGV) and unwinds to the kernel
    // context that launched it; the unit-013 recovery redirect
    // below is only for the kernel's own deliberate probe.
    "cmp byte ptr [rip + ferrum_user_active], 0",
    "je ferrum_pf_kernel",
    // Unit-024: save the full interrupted user context so a
    // SIGSEGV handler can be delivered on it. Stack here:
    // [rsp] saved rax, +8 error code, +16 RIP, +24 CS,
    // +32 RFLAGS, +40 user RSP, +48 SS.
    "mov rax, qword ptr [rsp + 16]",
    "mov qword ptr [rip + ferrum_saved_context + 0], rax",
    "mov qword ptr [rip + ferrum_saved_context + 40], rax",
    "mov rax, qword ptr [rsp + 40]",
    "mov qword ptr [rip + ferrum_saved_context + 8], rax",
    "mov rax, qword ptr [rsp + 32]",
    "mov qword ptr [rip + ferrum_saved_context + 16], rax",
    "mov qword ptr [rip + ferrum_saved_context + 104], rax",
    "mov rax, qword ptr [rsp]",
    "mov qword ptr [rip + ferrum_saved_context + 24], rax",
    "mov qword ptr [rip + ferrum_saved_context + 32], rbx",
    "mov qword ptr [rip + ferrum_saved_context + 48], rdx",
    "mov qword ptr [rip + ferrum_saved_context + 56], rsi",
    "mov qword ptr [rip + ferrum_saved_context + 64], rdi",
    "mov qword ptr [rip + ferrum_saved_context + 72], rbp",
    "mov qword ptr [rip + ferrum_saved_context + 80], r8",
    "mov qword ptr [rip + ferrum_saved_context + 88], r9",
    "mov qword ptr [rip + ferrum_saved_context + 96], r10",
    "mov qword ptr [rip + ferrum_saved_context + 112], r12",
    "mov qword ptr [rip + ferrum_saved_context + 120], r13",
    "mov qword ptr [rip + ferrum_saved_context + 128], r14",
    "mov qword ptr [rip + ferrum_saved_context + 136], r15",
    "mov rax, qword ptr [rsp + 8]",
    "mov qword ptr [rip + ferrum_user_fault_error], rax",
    "mov qword ptr [rip + ferrum_user_result_kind], 2",
    "jmp ferrum_user_abort",
    "ferrum_pf_kernel:",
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

/// Unit-015: virtio-blk disk driver — read and write disk sectors.
///
/// FerrumOS finds the virtio block device on the PCI bus (vendor
/// 0x1AF4, device 0x1042 modern or 0x1001 transitional), walks its
/// virtio PCI capabilities to the common/notify/device config
/// regions, negotiates VIRTIO_F_VERSION_1, sets up split virtqueue 0
/// and submits read/write requests by polling the used ring (no IRQ
/// needed yet). Reference behaviour, as in the Linux virtio-blk
/// driver and the virtio specification: capacity is reported in
/// 512-byte sectors, a request chain is header + data + status, the
/// device writes status 0 on success, and data written to one sector
/// reads back byte-for-byte from that sector and no other.
const VQ_SIZE: usize = 8;
const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;
const BLK_SECTOR_SIZE: usize = 512;

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C, align(16))]
struct BlkDescTable([VirtqDesc; VQ_SIZE]);

#[repr(C, align(16))]
struct BlkAvailRing {
    flags: u16,
    idx: u16,
    ring: [u16; VQ_SIZE],
    used_event: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C, align(16))]
struct BlkUsedRing {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; VQ_SIZE],
    avail_event: u16,
}

#[repr(C, align(16))]
struct BlkRequest {
    req_type: u32,
    reserved: u32,
    sector: u64,
}

#[repr(align(16))]
struct BlkData([u8; BLK_SECTOR_SIZE]);

static mut BLK_DESC: BlkDescTable = BlkDescTable(
    [VirtqDesc { addr: 0, len: 0, flags: 0, next: 0 }; VQ_SIZE],
);
static mut BLK_AVAIL: BlkAvailRing = BlkAvailRing {
    flags: 0,
    idx: 0,
    ring: [0; VQ_SIZE],
    used_event: 0,
};
static mut BLK_USED: BlkUsedRing = BlkUsedRing {
    flags: 0,
    idx: 0,
    ring: [VirtqUsedElem { id: 0, len: 0 }; VQ_SIZE],
    avail_event: 0,
};
static mut BLK_REQ: BlkRequest = BlkRequest { req_type: 0, reserved: 0, sector: 0 };
static mut BLK_DATA: BlkData = BlkData([0; BLK_SECTOR_SIZE]);
static mut BLK_STATUS: u8 = 0xFF;

/// Write a 32-bit value to an x86 I/O port.
///
/// # Safety
/// The caller must ensure `port` is a valid I/O port for the value written.
unsafe fn outl(port: u16, value: u32) {
    // SAFETY: caller guarantees the port; asm only touches dx/eax.
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read a 32-bit value from an x86 I/O port.
///
/// # Safety
/// The caller must ensure `port` is a valid I/O port to read from.
unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: caller guarantees the port; asm only touches dx/eax.
    unsafe {
        asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Read one 32-bit PCI configuration register (mechanism #1).
///
/// # Safety
/// Bus/device/function must name a PCI function; the read itself has
/// no side effects beyond the config-address latch.
unsafe fn pci_config_read(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);
    // SAFETY: 0xCF8/0xCFC are the standard PCI config ports.
    unsafe {
        outl(0xCF8, address);
        inl(0xCFC)
    }
}

/// Write one 32-bit PCI configuration register (mechanism #1).
///
/// # Safety
/// Bus/device/function/offset must name a writable config register
/// of a real device, and `value` must be valid for that register.
unsafe fn pci_config_write(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);
    // SAFETY: 0xCF8/0xCFC are the standard PCI config ports; the
    // caller guarantees the target register and value.
    unsafe {
        outl(0xCF8, address);
        outl(0xCFC, value);
    }
}

/// Base address of a memory BAR, or None for an I/O or empty BAR.
///
/// # Safety
/// Bus/device/function must name a real PCI function.
unsafe fn pci_bar_base(bus: u8, device: u8, function: u8, bar: u8) -> Option<u64> {
    // SAFETY: BAR registers live at config offsets 0x10..0x28.
    unsafe {
        let low = pci_config_read(bus, device, function, 0x10 + bar * 4);
        if low & 1 != 0 || low == 0 {
            return None; // I/O BAR or unassigned.
        }
        let mut base = (low & !0xF) as u64;
        if (low >> 1) & 0x3 == 0x2 {
            // 64-bit BAR: high half is the next register.
            if bar >= 5 {
                return None;
            }
            let high = pci_config_read(bus, device, function, 0x10 + (bar + 1) * 4);
            base |= (high as u64) << 32;
        }
        if base == 0 {
            None
        } else {
            Some(base)
        }
    }
}

/// A located virtio-blk device with queue 0 ready for requests.
struct VirtioBlk {
    common: u64,
    notify: u64,
    capacity_sectors: u64,
    avail_idx: u16,
    used_idx: u16,
}

/// Read a volatile MMIO register.
///
/// # Safety
/// `address` must be a mapped device register of type `T`.
unsafe fn mmio_read<T: Copy>(address: u64) -> T {
    // SAFETY: caller guarantees the register address and type.
    unsafe { (address as *const T).read_volatile() }
}

/// Write a volatile MMIO register.
///
/// # Safety
/// `address` must be a mapped device register of type `T` and
/// `value` must be valid for it.
unsafe fn mmio_write<T>(address: u64, value: T) {
    // SAFETY: caller guarantees the register address and value.
    unsafe { (address as *mut T).write_volatile(value) }
}

// Common-configuration register offsets (virtio 1.x, PCI transport).
const VIRTIO_COMMON_DEVICE_FEATURE_SELECT: u64 = 0;
const VIRTIO_COMMON_DEVICE_FEATURE: u64 = 4;
const VIRTIO_COMMON_DRIVER_FEATURE_SELECT: u64 = 8;
const VIRTIO_COMMON_DRIVER_FEATURE: u64 = 12;
const VIRTIO_COMMON_NUM_QUEUES: u64 = 18;
const VIRTIO_COMMON_DEVICE_STATUS: u64 = 20;
const VIRTIO_COMMON_QUEUE_SELECT: u64 = 22;
const VIRTIO_COMMON_QUEUE_SIZE: u64 = 24;
const VIRTIO_COMMON_QUEUE_MSIX_VECTOR: u64 = 26;
const VIRTIO_COMMON_QUEUE_ENABLE: u64 = 28;
const VIRTIO_COMMON_QUEUE_NOTIFY_OFF: u64 = 30;
const VIRTIO_COMMON_QUEUE_DESC: u64 = 32;
const VIRTIO_COMMON_QUEUE_AVAIL: u64 = 40;
const VIRTIO_COMMON_QUEUE_USED: u64 = 48;

// Device status bits.
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_STATUS_FAILED: u8 = 128;

static mut MMIO_PDPT: PageTable = PageTable::EMPTY;
static mut MMIO_PD: PageTable = PageTable::EMPTY;
static mut MMIO_MAPPED_BASE: u64 = 0;

/// Identity-map the 1 GiB chunk containing a device MMIO address.
///
/// Unit-013 identity-maps the first 4 GiB; firmware may place a
/// 64-bit PCI BAR far above that (OVMF on q35 uses 768 GiB), so the
/// disk driver maps its own MMIO chunk into FerrumOS's page tables
/// with 2 MiB huge pages and the cache-disable bit set, the same
/// way Linux ioremaps a BAR. One extra chunk is supported; all
/// virtio config regions of one device share a BAR, hence a chunk.
///
/// # Safety
/// `address` must be a device MMIO address, not RAM: mapping RAM
/// this way would alias it. Interrupts must be off.
unsafe fn identity_map_mmio(address: u64) -> bool {
    const GIB: u64 = 1 << 30;
    const PAGE_CACHE_DISABLE: u64 = 1 << 4;
    if address < 4 * GIB {
        return true; // Already covered by the unit-013 identity map.
    }
    let chunk_base = address & !(GIB - 1);
    // SAFETY: caller guarantees a device MMIO address and interrupts
    // off; the tables written are FerrumOS statics, existing entries
    // are never overwritten with a different target, and CR3 is
    // reloaded so no stale translation survives.
    unsafe {
        let mapped_base = core::ptr::addr_of!(MMIO_MAPPED_BASE).read_volatile();
        if mapped_base == chunk_base {
            return true;
        }
        if mapped_base != 0 {
            return false; // The one extra chunk is already used.
        }
        let pml4 = core::ptr::addr_of_mut!(PML4.entries) as *mut u64;
        let pml4_index = ((address >> 39) & 0x1FF) as usize;
        let pdpt_index = ((address >> 30) & 0x1FF) as usize;
        let mmio_pdpt = core::ptr::addr_of_mut!(MMIO_PDPT.entries) as *mut u64;
        let mmio_pd = core::ptr::addr_of_mut!(MMIO_PD.entries) as *mut u64;
        let existing_pml4 = pml4.add(pml4_index).read_volatile();
        if existing_pml4 != 0 && existing_pml4 & !0xFFF != mmio_pdpt as u64 {
            return false; // Slot owned by another mapping (alias/test).
        }
        let existing_pdpt = mmio_pdpt.add(pdpt_index).read_volatile();
        if existing_pdpt != 0 && existing_pdpt & !0xFFF != mmio_pd as u64 {
            return false;
        }
        for i in 0..512usize {
            let phys = chunk_base + (i as u64) * 2 * 1024 * 1024;
            mmio_pd.add(i).write_volatile(
                phys | PAGE_PRESENT | PAGE_WRITABLE | PAGE_HUGE | PAGE_CACHE_DISABLE,
            );
        }
        mmio_pdpt
            .add(pdpt_index)
            .write_volatile(mmio_pd as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        pml4.add(pml4_index)
            .write_volatile(mmio_pdpt as u64 | PAGE_PRESENT | PAGE_WRITABLE);
        core::ptr::addr_of_mut!(MMIO_MAPPED_BASE).write_volatile(chunk_base);
        // Flush stale translations, including any cached not-present
        // entry for this chunk, by reloading CR3.
        let cr3: u64;
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
        asm!("mov cr3, {}", in(reg) cr3, options(nostack));
        true
    }
}

/// Find and initialise the virtio-blk device. Returns None (after
/// printing the reason) when no usable device is present.
fn virtio_blk_init() -> Option<VirtioBlk> {
    // SAFETY: PCI config reads are side-effect free; config writes
    // below only set memory-space/bus-master enable on the found
    // virtio-blk function. MMIO accesses go to the BAR regions the
    // device itself advertises in its virtio capabilities, which the
    // identity page tables map (checked to be below 4 GiB). The
    // virtqueue buffers are FerrumOS statics, identity-mapped, so
    // their virtual addresses are the physical addresses the device
    // DMA-reads. Interrupts are off and this runs single-threaded.
    unsafe {
        // Scan the PCI bus for a virtio block device.
        let mut found: Option<(u8, u8, u8)> = None;
        'scan: for bus in 0..=255u16 {
            for device in 0..32u8 {
                for function in 0..8u8 {
                    let id = pci_config_read(bus as u8, device, function, 0);
                    let vendor = (id & 0xFFFF) as u16;
                    let dev_id = (id >> 16) as u16;
                    if vendor == 0x1AF4 && (dev_id == 0x1042 || dev_id == 0x1001) {
                        found = Some((bus as u8, device, function));
                        break 'scan;
                    }
                    if function == 0 && vendor == 0xFFFF {
                        break; // No device in this slot.
                    }
                }
            }
        }
        let (bus, device, function) = match found {
            Some(slot) => slot,
            None => {
                serial_write("FerrumOS: virtio-blk device not found\n");
                return None;
            }
        };
        serial_write("FerrumOS: virtio-blk found at PCI ");
        serial_write_u64(bus as u64);
        serial_write(":");
        serial_write_u64(device as u64);
        serial_write(".");
        serial_write_u64(function as u64);
        serial_write("\n");

        // Enable memory-space decoding and bus mastering (DMA).
        let command_status = pci_config_read(bus, device, function, 0x04);
        pci_config_write(
            bus,
            device,
            function,
            0x04,
            (command_status & 0xFFFF) | 0x0006,
        );

        // Walk the capability list for the virtio config regions.
        let mut common: Option<u64> = None;
        let mut notify: Option<u64> = None;
        let mut notify_multiplier: u32 = 0;
        let mut device_cfg: Option<u64> = None;
        let mut cap_ptr = (pci_config_read(bus, device, function, 0x34) & 0xFF) as u8;
        let mut caps_seen = 0;
        while cap_ptr != 0 && caps_seen < 64 {
            caps_seen += 1;
            let cap = pci_config_read(bus, device, function, cap_ptr);
            let cap_id = (cap & 0xFF) as u8;
            let next = ((cap >> 8) & 0xFF) as u8;
            if cap_id == 0x09 {
                // Vendor-specific: virtio capability structure.
                let cfg_type = ((cap >> 24) & 0xFF) as u8;
                let bar = (pci_config_read(bus, device, function, cap_ptr + 4) & 0xFF) as u8;
                let offset = pci_config_read(bus, device, function, cap_ptr + 8) as u64;
                if let Some(base) = pci_bar_base(bus, device, function, bar) {
                    match cfg_type {
                        1 => common = Some(base + offset),
                        2 => {
                            notify = Some(base + offset);
                            notify_multiplier =
                                pci_config_read(bus, device, function, cap_ptr + 16);
                        }
                        4 => device_cfg = Some(base + offset),
                        _ => {}
                    }
                }
            }
            cap_ptr = next;
        }
        let (common, notify_base, device_cfg) = match (common, notify, device_cfg) {
            (Some(c), Some(n), Some(d)) => (c, n, d),
            _ => {
                serial_write("FerrumOS: virtio-blk config regions missing\n");
                return None;
            }
        };
        serial_write("FerrumOS: virtio-blk MMIO common ");
        serial_write_u64(common);
        serial_write(" notify ");
        serial_write_u64(notify_base);
        serial_write(" device ");
        serial_write_u64(device_cfg);
        serial_write("\n");
        // Map the MMIO chunk(s) before touching any register.
        if !identity_map_mmio(common)
            || !identity_map_mmio(notify_base)
            || !identity_map_mmio(device_cfg)
        {
            serial_write("FerrumOS: virtio-blk MMIO mapping failed\n");
            return None;
        }
        serial_write("FerrumOS: virtio-blk MMIO identity mapped OK\n");

        // Reset, then ACKNOWLEDGE + DRIVER.
        mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, 0);
        let mut spins = 0u64;
        while mmio_read::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS) != 0 {
            spins += 1;
            if spins > 1_000_000 {
                serial_write("FerrumOS: virtio-blk reset timeout\n");
                return None;
            }
            core::hint::spin_loop();
        }
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER,
        );

        // Feature negotiation: require VIRTIO_F_VERSION_1 (bit 32),
        // accept no optional features.
        mmio_write::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE_SELECT, 1);
        let features_high = mmio_read::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE);
        if features_high & 1 == 0 {
            serial_write("FerrumOS: virtio-blk VERSION_1 not offered\n");
            mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, VIRTIO_STATUS_FAILED);
            return None;
        }
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE_SELECT, 0);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE, 0);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE_SELECT, 1);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE, 1);
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
        );
        let status = mmio_read::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS);
        if status & VIRTIO_STATUS_FEATURES_OK == 0 {
            serial_write("FerrumOS: virtio-blk FEATURES_OK rejected\n");
            mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, VIRTIO_STATUS_FAILED);
            return None;
        }

        // Set up virtqueue 0.
        let num_queues = mmio_read::<u16>(common + VIRTIO_COMMON_NUM_QUEUES);
        if num_queues == 0 {
            serial_write("FerrumOS: virtio-blk has no queues\n");
            return None;
        }
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_SELECT, 0);
        let max_queue_size = mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_SIZE);
        if max_queue_size == 0 {
            serial_write("FerrumOS: virtio-blk queue 0 unavailable\n");
            return None;
        }
        let queue_size = core::cmp::min(max_queue_size, VQ_SIZE as u16);
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_SIZE, queue_size);
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_MSIX_VECTOR, 0xFFFF);
        let desc_addr = core::ptr::addr_of_mut!(BLK_DESC) as u64;
        let avail_addr = core::ptr::addr_of_mut!(BLK_AVAIL) as u64;
        let used_addr = core::ptr::addr_of_mut!(BLK_USED) as u64;
        // Zero the rings before the device can see them; NO_INTERRUPT
        // because this driver polls the used ring.
        core::ptr::addr_of_mut!(BLK_AVAIL.flags).write_volatile(1);
        core::ptr::addr_of_mut!(BLK_AVAIL.idx).write_volatile(0);
        core::ptr::addr_of_mut!(BLK_USED.flags).write_volatile(0);
        core::ptr::addr_of_mut!(BLK_USED.idx).write_volatile(0);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_DESC, desc_addr);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_AVAIL, avail_addr);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_USED, used_addr);
        let notify_off = mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_NOTIFY_OFF) as u64;
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_ENABLE, 1);
        if mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_ENABLE) != 1 {
            serial_write("FerrumOS: virtio-blk queue enable failed\n");
            return None;
        }

        // Device is live.
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE
                | VIRTIO_STATUS_DRIVER
                | VIRTIO_STATUS_FEATURES_OK
                | VIRTIO_STATUS_DRIVER_OK,
        );

        // Capacity in 512-byte sectors is the first device-config field.
        let capacity_sectors = mmio_read::<u64>(device_cfg);
        serial_write("FerrumOS: virtio-blk capacity ");
        serial_write_u64(capacity_sectors);
        serial_write(" sectors\n");
        if capacity_sectors < 1024 {
            serial_write("FerrumOS: virtio-blk capacity too small\n");
            return None;
        }

        Some(VirtioBlk {
            common,
            notify: notify_base + notify_off * notify_multiplier as u64,
            capacity_sectors,
            avail_idx: 0,
            used_idx: 0,
        })
    }
}

impl VirtioBlk {
    /// Submit one 512-byte sector request against BLK_DATA and poll
    /// for completion. `write` true writes BLK_DATA to the sector,
    /// false reads the sector into BLK_DATA. True only when the
    /// device reports status 0 (success) in the status byte.
    fn submit(&mut self, write: bool, sector: u64) -> bool {
        if sector >= self.capacity_sectors {
            return false;
        }
        // SAFETY: the descriptor chain points only at FerrumOS
        // statics (request header, data buffer, status byte), the
        // queue was enabled in virtio_blk_init, and requests are
        // submitted one at a time from this single thread, so the
        // device never sees a half-built chain: the avail index is
        // published last, after a fence, then the notify register is
        // written. BLK_DATA is only touched by the caller between
        // submit calls, never while a request is in flight.
        unsafe {
            core::ptr::addr_of_mut!(BLK_REQ.req_type)
                .write_volatile(if write { 1 } else { 0 });
            core::ptr::addr_of_mut!(BLK_REQ.reserved).write_volatile(0);
            core::ptr::addr_of_mut!(BLK_REQ.sector).write_volatile(sector);
            // Sentinel: only the device may change this to 0.
            core::ptr::addr_of_mut!(BLK_STATUS).write_volatile(0xFF);

            let desc = core::ptr::addr_of_mut!(BLK_DESC.0) as *mut VirtqDesc;
            desc.write_volatile(VirtqDesc {
                addr: core::ptr::addr_of_mut!(BLK_REQ) as u64,
                len: 16,
                flags: VIRTQ_DESC_F_NEXT,
                next: 1,
            });
            desc.add(1).write_volatile(VirtqDesc {
                addr: core::ptr::addr_of_mut!(BLK_DATA.0) as u64,
                len: BLK_SECTOR_SIZE as u32,
                // Device-writable only when reading from disk.
                flags: VIRTQ_DESC_F_NEXT | if write { 0 } else { VIRTQ_DESC_F_WRITE },
                next: 2,
            });
            desc.add(2).write_volatile(VirtqDesc {
                addr: core::ptr::addr_of_mut!(BLK_STATUS) as u64,
                len: 1,
                flags: VIRTQ_DESC_F_WRITE,
                next: 0,
            });

            let slot = (self.avail_idx as usize) % VQ_SIZE;
            core::ptr::addr_of_mut!(BLK_AVAIL.ring)
                .cast::<u16>()
                .add(slot)
                .write_volatile(0);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            core::ptr::addr_of_mut!(BLK_AVAIL.idx).write_volatile(self.avail_idx);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            mmio_write::<u16>(self.notify, 0);

            // Poll the used ring for our completion.
            let mut spins = 0u64;
            loop {
                let used_idx = core::ptr::addr_of!(BLK_USED.idx).read_volatile();
                if used_idx != self.used_idx {
                    let elem = core::ptr::addr_of!(BLK_USED.ring)
                        .cast::<VirtqUsedElem>()
                        .add((self.used_idx as usize) % VQ_SIZE)
                        .read_volatile();
                    self.used_idx = used_idx;
                    if elem.id != 0 {
                        serial_write("FerrumOS: virtio-blk used id mismatch\n");
                        return false;
                    }
                    break;
                }
                spins += 1;
                if spins > 50_000_000 {
                    serial_write("FerrumOS: virtio-blk request timeout\n");
                    return false;
                }
                core::hint::spin_loop();
            }
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            let status = core::ptr::addr_of!(BLK_STATUS).read_volatile();
            if status != 0 {
                serial_write("FerrumOS: virtio-blk status error ");
                serial_write_u64(status as u64);
                serial_write("\n");
                return false;
            }
            let _ = self.common;
            true
        }
    }
}

/// Fill BLK_DATA with a deterministic per-sector pattern.
fn blk_fill_pattern(seed: u8) {
    // SAFETY: BLK_DATA is a FerrumOS static; no request is in flight
    // when this is called.
    unsafe {
        let data = core::ptr::addr_of_mut!(BLK_DATA.0) as *mut u8;
        for i in 0..BLK_SECTOR_SIZE {
            data.add(i)
                .write_volatile(((i as u8).wrapping_mul(7)).wrapping_add(seed));
        }
    }
}

/// True when BLK_DATA holds exactly the pattern for `seed`.
fn blk_pattern_matches(seed: u8) -> bool {
    // SAFETY: BLK_DATA is a FerrumOS static; no request is in flight
    // when this is called.
    unsafe {
        let data = core::ptr::addr_of!(BLK_DATA.0) as *const u8;
        for i in 0..BLK_SECTOR_SIZE {
            if data.add(i).read_volatile() != ((i as u8).wrapping_mul(7)).wrapping_add(seed) {
                return false;
            }
        }
        true
    }
}

/// Unit-015 check: write two different patterns to two sectors,
/// read both back, and confirm each sector kept its own data.
/// Returns the initialised disk so unit-016 can build on it.
fn virtio_blk_check() -> Option<VirtioBlk> {
    let mut disk = virtio_blk_init()?;

    // Write pattern A to sector 100.
    blk_fill_pattern(0x3C);
    if !disk.submit(true, 100) {
        serial_write("FerrumOS: virtio-blk write sector 100 failed\n");
        return None;
    }
    serial_write("FerrumOS: virtio-blk write sector 100 OK\n");

    // Write pattern B to sector 101.
    blk_fill_pattern(0xA5);
    if !disk.submit(true, 101) {
        serial_write("FerrumOS: virtio-blk write sector 101 failed\n");
        return None;
    }

    // Read sector 100 back into a cleared buffer: must be pattern A.
    blk_fill_pattern(0x00);
    if !disk.submit(false, 100) || !blk_pattern_matches(0x3C) {
        serial_write("FerrumOS: virtio-blk read sector 100 mismatch\n");
        return None;
    }
    serial_write("FerrumOS: virtio-blk read sector 100 OK\n");

    // Read sector 101: must be pattern B, proving sector addressing
    // (the two sectors did not overwrite each other).
    blk_fill_pattern(0x00);
    if !disk.submit(false, 101) || !blk_pattern_matches(0xA5) {
        serial_write("FerrumOS: virtio-blk read sector 101 mismatch\n");
        return None;
    }
    serial_write("FerrumOS: virtio-blk sector addressing OK\n");
    serial_write("FerrumOS: unit-015 verified\n");
    Some(disk)
}

/// Unit-016: disk filesystem — files persist on disk across reboot.
///
/// A small on-disk filesystem on top of the unit-015 virtio-blk
/// driver, following the same shape as a Linux filesystem: a
/// superblock (sector 200, magic + version + boot count + file
/// count + checksum), a directory sector (201, fixed 32-byte
/// entries: name, size, first data sector, content checksum), and
/// one data sector per file (202, 203). On a blank disk the
/// filesystem is formatted — data and directory first, superblock
/// last, so a crash mid-format never leaves a valid-looking
/// superblock pointing at unwritten files. On later boots the
/// superblock is validated, the files are read back from disk and
/// checked byte for byte and by checksum, and the boot counter in
/// the superblock is incremented and written back, proving the
/// state really survived the reboot.
const DISKFS_SUPER_SECTOR: u64 = 200;
const DISKFS_DIR_SECTOR: u64 = 201;
const DISKFS_MAGIC: &[u8; 8] = b"FERRUMFS";
const DISKFS_VERSION: u32 = 1;
const DISKFS_FILE_COUNT: u32 = 2;
const DISKFS_PERSIST_NAME: &[u8] = b"persist.txt";
const DISKFS_PERSIST_DATA: &[u8] = b"FerrumOS disk file survives reboot\n";
const DISKFS_PERSIST_SECTOR: u64 = 202;
const DISKFS_BOOT_NAME: &[u8] = b"boot.txt";
const DISKFS_BOOT_DATA: &[u8] = b"FerrumOS on disk\n";
const DISKFS_BOOT_SECTOR: u64 = 203;

/// FNV-1a checksum, as used for superblock and file contents.
fn diskfs_checksum(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in data {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Read a little-endian u32 from a sector buffer.
fn diskfs_get_u32(buf: &[u8; BLK_SECTOR_SIZE], offset: usize) -> u32 {
    u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
}

/// Write a little-endian u32 into a sector buffer.
fn diskfs_put_u32(buf: &mut [u8; BLK_SECTOR_SIZE], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Read one sector into `buf` through the shared BLK_DATA buffer.
fn diskfs_read_sector(disk: &mut VirtioBlk, sector: u64, buf: &mut [u8; BLK_SECTOR_SIZE]) -> bool {
    blk_fill_pattern(0x00);
    if !disk.submit(false, sector) {
        return false;
    }
    // SAFETY: BLK_DATA is a FerrumOS static and no request is in
    // flight after submit returns, so copying it out is safe.
    unsafe {
        let data = core::ptr::addr_of!(BLK_DATA.0) as *const u8;
        for (i, slot) in buf.iter_mut().enumerate() {
            *slot = data.add(i).read_volatile();
        }
    }
    true
}

/// Write `buf` to one sector through the shared BLK_DATA buffer.
fn diskfs_write_sector(disk: &mut VirtioBlk, sector: u64, buf: &[u8; BLK_SECTOR_SIZE]) -> bool {
    // SAFETY: BLK_DATA is a FerrumOS static and no request is in
    // flight before submit is called, so filling it is safe.
    unsafe {
        let data = core::ptr::addr_of_mut!(BLK_DATA.0) as *mut u8;
        for (i, &byte) in buf.iter().enumerate() {
            data.add(i).write_volatile(byte);
        }
    }
    disk.submit(true, sector)
}

/// Build a superblock sector for the given boot count.
fn diskfs_superblock(boot_count: u32) -> [u8; BLK_SECTOR_SIZE] {
    let mut buf = [0u8; BLK_SECTOR_SIZE];
    buf[0..8].copy_from_slice(DISKFS_MAGIC);
    diskfs_put_u32(&mut buf, 8, DISKFS_VERSION);
    diskfs_put_u32(&mut buf, 12, boot_count);
    diskfs_put_u32(&mut buf, 16, DISKFS_FILE_COUNT);
    let checksum = diskfs_checksum(&buf[0..20]);
    diskfs_put_u32(&mut buf, 20, checksum);
    buf
}

/// Build one 32-byte directory entry inside `buf` at `offset`.
fn diskfs_dir_entry(
    buf: &mut [u8; BLK_SECTOR_SIZE],
    offset: usize,
    name: &[u8],
    data: &[u8],
    sector: u64,
) {
    buf[offset..offset + name.len()].copy_from_slice(name);
    diskfs_put_u32(buf, offset + 16, data.len() as u32);
    diskfs_put_u32(buf, offset + 20, sector as u32);
    diskfs_put_u32(buf, offset + 24, diskfs_checksum(data));
}

/// True when the directory entry at `offset` names `name` and
/// points at `sector` with the size and checksum of `data`.
fn diskfs_entry_matches(
    buf: &[u8; BLK_SECTOR_SIZE],
    offset: usize,
    name: &[u8],
    data: &[u8],
    sector: u64,
) -> bool {
    if &buf[offset..offset + name.len()] != name || buf[offset + name.len()] != 0 {
        return false;
    }
    diskfs_get_u32(buf, offset + 16) == data.len() as u32
        && diskfs_get_u32(buf, offset + 20) == sector as u32
        && diskfs_get_u32(buf, offset + 24) == diskfs_checksum(data)
}

/// Unit-016 check: format a blank disk, or on a later boot mount
/// the existing filesystem, verify both files byte for byte from
/// disk, and bump the persistent boot counter.
fn diskfs_check(disk: &mut VirtioBlk) -> bool {
    let mut super_buf = [0u8; BLK_SECTOR_SIZE];
    if !diskfs_read_sector(disk, DISKFS_SUPER_SECTOR, &mut super_buf) {
        serial_write("FerrumOS: diskfs superblock read failed\n");
        return false;
    }
    let existing = &super_buf[0..8] == DISKFS_MAGIC;
    let mut boot_count = 1u32;
    if existing {
        // Mount: validate version, file count and superblock checksum.
        if diskfs_get_u32(&super_buf, 8) != DISKFS_VERSION
            || diskfs_get_u32(&super_buf, 16) != DISKFS_FILE_COUNT
            || diskfs_get_u32(&super_buf, 20) != diskfs_checksum(&super_buf[0..20])
        {
            serial_write("FerrumOS: diskfs superblock invalid\n");
            return false;
        }
        boot_count = diskfs_get_u32(&super_buf, 12);
    } else {
        // Format: file data first, then directory, superblock last.
        let mut data_buf = [0u8; BLK_SECTOR_SIZE];
        data_buf[0..DISKFS_PERSIST_DATA.len()].copy_from_slice(DISKFS_PERSIST_DATA);
        if !diskfs_write_sector(disk, DISKFS_PERSIST_SECTOR, &data_buf) {
            serial_write("FerrumOS: diskfs write persist.txt failed\n");
            return false;
        }
        let mut data_buf = [0u8; BLK_SECTOR_SIZE];
        data_buf[0..DISKFS_BOOT_DATA.len()].copy_from_slice(DISKFS_BOOT_DATA);
        if !diskfs_write_sector(disk, DISKFS_BOOT_SECTOR, &data_buf) {
            serial_write("FerrumOS: diskfs write boot.txt failed\n");
            return false;
        }
        let mut dir_buf = [0u8; BLK_SECTOR_SIZE];
        diskfs_dir_entry(
            &mut dir_buf,
            0,
            DISKFS_PERSIST_NAME,
            DISKFS_PERSIST_DATA,
            DISKFS_PERSIST_SECTOR,
        );
        diskfs_dir_entry(
            &mut dir_buf,
            32,
            DISKFS_BOOT_NAME,
            DISKFS_BOOT_DATA,
            DISKFS_BOOT_SECTOR,
        );
        if !diskfs_write_sector(disk, DISKFS_DIR_SECTOR, &dir_buf) {
            serial_write("FerrumOS: diskfs directory write failed\n");
            return false;
        }
        if !diskfs_write_sector(disk, DISKFS_SUPER_SECTOR, &diskfs_superblock(1)) {
            serial_write("FerrumOS: diskfs superblock write failed\n");
            return false;
        }
        serial_write("FerrumOS: diskfs formatted OK\n");
        serial_write("FerrumOS: diskfs write persist.txt OK\n");
    }
    serial_write("FerrumOS: diskfs mounted OK\n");

    // Read the directory back from disk and check both entries.
    let mut dir_buf = [0u8; BLK_SECTOR_SIZE];
    if !diskfs_read_sector(disk, DISKFS_DIR_SECTOR, &mut dir_buf)
        || !diskfs_entry_matches(
            &dir_buf,
            0,
            DISKFS_PERSIST_NAME,
            DISKFS_PERSIST_DATA,
            DISKFS_PERSIST_SECTOR,
        )
        || !diskfs_entry_matches(
            &dir_buf,
            32,
            DISKFS_BOOT_NAME,
            DISKFS_BOOT_DATA,
            DISKFS_BOOT_SECTOR,
        )
    {
        serial_write("FerrumOS: diskfs directory mismatch\n");
        return false;
    }
    serial_write("FerrumOS: diskfs files: persist.txt boot.txt\n");

    // Read both files back from their data sectors: exact bytes
    // and matching checksums, the same check a Linux filesystem
    // read would have to pass after a reboot.
    let mut file_buf = [0u8; BLK_SECTOR_SIZE];
    if !diskfs_read_sector(disk, DISKFS_PERSIST_SECTOR, &mut file_buf)
        || &file_buf[0..DISKFS_PERSIST_DATA.len()] != DISKFS_PERSIST_DATA
    {
        serial_write("FerrumOS: diskfs read persist.txt mismatch\n");
        return false;
    }
    serial_write("FerrumOS: diskfs read persist.txt OK\n");
    if diskfs_checksum(&file_buf[0..DISKFS_PERSIST_DATA.len()])
        != diskfs_get_u32(&dir_buf, 24)
    {
        serial_write("FerrumOS: diskfs checksum mismatch\n");
        return false;
    }
    let mut file_buf = [0u8; BLK_SECTOR_SIZE];
    if !diskfs_read_sector(disk, DISKFS_BOOT_SECTOR, &mut file_buf)
        || &file_buf[0..DISKFS_BOOT_DATA.len()] != DISKFS_BOOT_DATA
        || diskfs_checksum(&file_buf[0..DISKFS_BOOT_DATA.len()])
            != diskfs_get_u32(&dir_buf, 32 + 24)
    {
        serial_write("FerrumOS: diskfs read boot.txt mismatch\n");
        return false;
    }
    serial_write("FerrumOS: diskfs checksum OK\n");

    if existing {
        // The files above were written by a previous boot and read
        // back unchanged: persistence across reboot is proven.
        // Bump the persistent boot counter and read it back.
        boot_count += 1;
        if !diskfs_write_sector(disk, DISKFS_SUPER_SECTOR, &diskfs_superblock(boot_count)) {
            serial_write("FerrumOS: diskfs boot count write failed\n");
            return false;
        }
        let mut verify_buf = [0u8; BLK_SECTOR_SIZE];
        if !diskfs_read_sector(disk, DISKFS_SUPER_SECTOR, &mut verify_buf)
            || diskfs_get_u32(&verify_buf, 12) != boot_count
            || diskfs_get_u32(&verify_buf, 20) != diskfs_checksum(&verify_buf[0..20])
        {
            serial_write("FerrumOS: diskfs boot count mismatch\n");
            return false;
        }
        serial_write("FerrumOS: diskfs persist across reboot OK\n");
        serial_write("FerrumOS: diskfs boot count ");
        serial_write_u64(boot_count as u64);
        serial_write(" OK\n");
    } else {
        serial_write("FerrumOS: diskfs first boot files written OK\n");
    }
    serial_write("FerrumOS: unit-016 verified\n");
    true
}

/// Unit-017: NIC driver (virtio-net) — real packets leave and arrive.
///
/// FerrumOS finds the virtio network device on the PCI bus (vendor
/// 0x1AF4, device 0x1041 modern or 0x1000 transitional), walks its
/// virtio PCI capabilities exactly as the unit-015 disk driver does,
/// negotiates VIRTIO_F_VERSION_1 plus VIRTIO_NET_F_MAC and
/// VIRTIO_NET_F_STATUS when offered, and sets up the two split
/// virtqueues every virtio-net device has: queue 0 receive, queue 1
/// transmit. Receive buffers are posted before DRIVER_OK so no
/// incoming packet can be missed, and both queues are polled (no IRQ
/// needed yet). Reference behaviour, as in the Linux virtio_net
/// driver and the virtio specification: every packet on either queue
/// is preceded by the 12-byte virtio-net header (the merged-receive
/// form VERSION_1 implies), the device MAC lives in device config,
/// and a transmitted Ethernet frame really leaves the machine. The
/// check proves that end to end against the QEMU user-networking
/// stack, which behaves like a small LAN (gateway 10.0.2.2, guest
/// 10.0.2.15): an ARP request (RFC 826) broadcast by FerrumOS gets a
/// real ARP reply back, then an ICMP echo request (RFC 792) to the
/// gateway gets a real echo reply with matching id, sequence and
/// payload. Nothing is looped back inside the kernel.
const NET_VQ_SIZE: usize = 8;
const NET_BUFFER_SIZE: usize = 2048;
const NET_HEADER_SIZE: usize = 12;
const NET_RX_BUFFER_COUNT: usize = 4;
const NET_GUEST_IP: [u8; 4] = [10, 0, 2, 15];
const NET_GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];

#[repr(C, align(16))]
struct NetDescTable([VirtqDesc; NET_VQ_SIZE]);

#[repr(C, align(16))]
struct NetAvailRing {
    flags: u16,
    idx: u16,
    ring: [u16; NET_VQ_SIZE],
    used_event: u16,
}

#[repr(C, align(16))]
struct NetUsedRing {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; NET_VQ_SIZE],
    avail_event: u16,
}

#[repr(align(16))]
struct NetRxBuffers([u8; NET_BUFFER_SIZE * NET_RX_BUFFER_COUNT]);

#[repr(align(16))]
struct NetTxBuffer([u8; NET_BUFFER_SIZE]);

static mut NET_RX_DESC: NetDescTable =
    NetDescTable([VirtqDesc { addr: 0, len: 0, flags: 0, next: 0 }; NET_VQ_SIZE]);
static mut NET_RX_AVAIL: NetAvailRing = NetAvailRing {
    flags: 0,
    idx: 0,
    ring: [0; NET_VQ_SIZE],
    used_event: 0,
};
static mut NET_RX_USED: NetUsedRing = NetUsedRing {
    flags: 0,
    idx: 0,
    ring: [VirtqUsedElem { id: 0, len: 0 }; NET_VQ_SIZE],
    avail_event: 0,
};
static mut NET_TX_DESC: NetDescTable =
    NetDescTable([VirtqDesc { addr: 0, len: 0, flags: 0, next: 0 }; NET_VQ_SIZE]);
static mut NET_TX_AVAIL: NetAvailRing = NetAvailRing {
    flags: 0,
    idx: 0,
    ring: [0; NET_VQ_SIZE],
    used_event: 0,
};
static mut NET_TX_USED: NetUsedRing = NetUsedRing {
    flags: 0,
    idx: 0,
    ring: [VirtqUsedElem { id: 0, len: 0 }; NET_VQ_SIZE],
    avail_event: 0,
};
static mut NET_RX_BUFFERS: NetRxBuffers =
    NetRxBuffers([0; NET_BUFFER_SIZE * NET_RX_BUFFER_COUNT]);
static mut NET_TX_BUFFER: NetTxBuffer = NetTxBuffer([0; NET_BUFFER_SIZE]);

/// A located virtio-net device with receive and transmit queues ready.
struct VirtioNet {
    rx_notify: u64,
    tx_notify: u64,
    mac: [u8; 6],
    rx_avail_idx: u16,
    rx_used_idx: u16,
    tx_avail_idx: u16,
    tx_used_idx: u16,
}

/// Print one byte as two lowercase hex digits on the serial log.
fn serial_write_hex_byte(value: u8) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let text = [
        DIGITS[(value >> 4) as usize],
        DIGITS[(value & 0xF) as usize],
    ];
    if let Ok(text) = core::str::from_utf8(&text) {
        serial_write(text);
    }
}

/// Set up one virtio-net queue and return its notify address.
///
/// # Safety
/// `common` and the notify region must be the mapped config regions
/// of the virtio-net device, and desc/avail/used must point at the
/// queue's FerrumOS statics, which the device will DMA into.
unsafe fn net_setup_queue(
    common: u64,
    queue: u16,
    desc: u64,
    avail: u64,
    used: u64,
    notify_base: u64,
    notify_multiplier: u32,
) -> Option<u64> {
    // SAFETY: caller guarantees the config regions and queue statics.
    // The avail ring starts empty with NO_INTERRUPT set because this
    // driver polls the used ring; the used ring starts empty.
    unsafe {
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_SELECT, queue);
        let max_queue_size = mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_SIZE);
        if max_queue_size == 0 {
            return None;
        }
        let queue_size = core::cmp::min(max_queue_size, NET_VQ_SIZE as u16);
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_SIZE, queue_size);
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_MSIX_VECTOR, 0xFFFF);
        (avail as *mut u16).write_volatile(1); // VIRTQ_AVAIL_F_NO_INTERRUPT
        (avail as *mut u16).add(1).write_volatile(0);
        (used as *mut u16).write_volatile(0);
        (used as *mut u16).add(1).write_volatile(0);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_DESC, desc);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_AVAIL, avail);
        mmio_write::<u64>(common + VIRTIO_COMMON_QUEUE_USED, used);
        let notify_off = mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_NOTIFY_OFF) as u64;
        mmio_write::<u16>(common + VIRTIO_COMMON_QUEUE_ENABLE, 1);
        if mmio_read::<u16>(common + VIRTIO_COMMON_QUEUE_ENABLE) != 1 {
            return None;
        }
        Some(notify_base + notify_off * notify_multiplier as u64)
    }
}

/// Find and initialise the virtio-net device, with receive buffers
/// already posted. Returns None (after printing the reason) when no
/// usable device is present.
fn virtio_net_init() -> Option<VirtioNet> {
    // SAFETY: PCI config reads are side-effect free; config writes
    // below only set memory-space/bus-master enable on the found
    // virtio-net function. MMIO accesses go to the BAR regions the
    // device itself advertises in its virtio capabilities, mapped by
    // identity_map_mmio before first use. The virtqueue buffers are
    // FerrumOS statics, identity-mapped, so their virtual addresses
    // are the physical addresses the device DMAs to and from.
    // Interrupts are off for this single-threaded polling driver.
    unsafe {
        // Scan the PCI bus for a virtio network device.
        let mut found: Option<(u8, u8, u8)> = None;
        'scan: for bus in 0..=255u16 {
            for device in 0..32u8 {
                for function in 0..8u8 {
                    let id = pci_config_read(bus as u8, device, function, 0);
                    let vendor = (id & 0xFFFF) as u16;
                    let dev_id = (id >> 16) as u16;
                    if vendor == 0x1AF4 && (dev_id == 0x1041 || dev_id == 0x1000) {
                        found = Some((bus as u8, device, function));
                        break 'scan;
                    }
                    if function == 0 && vendor == 0xFFFF {
                        break; // No device in this slot.
                    }
                }
            }
        }
        let (bus, device, function) = match found {
            Some(slot) => slot,
            None => {
                serial_write("FerrumOS: virtio-net device not found\n");
                return None;
            }
        };
        serial_write("FerrumOS: virtio-net found at PCI ");
        serial_write_u64(bus as u64);
        serial_write(":");
        serial_write_u64(device as u64);
        serial_write(".");
        serial_write_u64(function as u64);
        serial_write("\n");

        // Enable memory-space decoding and bus mastering (DMA).
        let command_status = pci_config_read(bus, device, function, 0x04);
        pci_config_write(
            bus,
            device,
            function,
            0x04,
            (command_status & 0xFFFF) | 0x0006,
        );

        // Walk the capability list for the virtio config regions.
        let mut common: Option<u64> = None;
        let mut notify: Option<u64> = None;
        let mut notify_multiplier: u32 = 0;
        let mut device_cfg: Option<u64> = None;
        let mut cap_ptr = (pci_config_read(bus, device, function, 0x34) & 0xFF) as u8;
        let mut caps_seen = 0;
        while cap_ptr != 0 && caps_seen < 64 {
            caps_seen += 1;
            let cap = pci_config_read(bus, device, function, cap_ptr);
            let cap_id = (cap & 0xFF) as u8;
            let next = ((cap >> 8) & 0xFF) as u8;
            if cap_id == 0x09 {
                // Vendor-specific: virtio capability structure.
                let cfg_type = ((cap >> 24) & 0xFF) as u8;
                let bar = (pci_config_read(bus, device, function, cap_ptr + 4) & 0xFF) as u8;
                let offset = pci_config_read(bus, device, function, cap_ptr + 8) as u64;
                if let Some(base) = pci_bar_base(bus, device, function, bar) {
                    match cfg_type {
                        1 => common = Some(base + offset),
                        2 => {
                            notify = Some(base + offset);
                            notify_multiplier =
                                pci_config_read(bus, device, function, cap_ptr + 16);
                        }
                        4 => device_cfg = Some(base + offset),
                        _ => {}
                    }
                }
            }
            cap_ptr = next;
        }
        let (common, notify_base, device_cfg) = match (common, notify, device_cfg) {
            (Some(c), Some(n), Some(d)) => (c, n, d),
            _ => {
                serial_write("FerrumOS: virtio-net config regions missing\n");
                return None;
            }
        };
        if !identity_map_mmio(common)
            || !identity_map_mmio(notify_base)
            || !identity_map_mmio(device_cfg)
        {
            serial_write("FerrumOS: virtio-net MMIO mapping failed\n");
            return None;
        }
        serial_write("FerrumOS: virtio-net MMIO identity mapped OK\n");

        // Reset, then ACKNOWLEDGE + DRIVER.
        mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, 0);
        let mut spins = 0u64;
        while mmio_read::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS) != 0 {
            spins += 1;
            if spins > 1_000_000 {
                serial_write("FerrumOS: virtio-net reset timeout\n");
                return None;
            }
            core::hint::spin_loop();
        }
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER,
        );

        // Feature negotiation: require VIRTIO_F_VERSION_1 (bit 32);
        // accept VIRTIO_NET_F_MAC (bit 5) and VIRTIO_NET_F_STATUS
        // (bit 16) when offered, nothing else.
        mmio_write::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE_SELECT, 0);
        let features_low = mmio_read::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE);
        mmio_write::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE_SELECT, 1);
        let features_high = mmio_read::<u32>(common + VIRTIO_COMMON_DEVICE_FEATURE);
        if features_high & 1 == 0 {
            serial_write("FerrumOS: virtio-net VERSION_1 not offered\n");
            mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, VIRTIO_STATUS_FAILED);
            return None;
        }
        let driver_low = features_low & ((1 << 5) | (1 << 16));
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE_SELECT, 0);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE, driver_low);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE_SELECT, 1);
        mmio_write::<u32>(common + VIRTIO_COMMON_DRIVER_FEATURE, 1);
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
        );
        let status = mmio_read::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS);
        if status & VIRTIO_STATUS_FEATURES_OK == 0 {
            serial_write("FerrumOS: virtio-net FEATURES_OK rejected\n");
            mmio_write::<u8>(common + VIRTIO_COMMON_DEVICE_STATUS, VIRTIO_STATUS_FAILED);
            return None;
        }

        // Queue 0 is receive, queue 1 is transmit; both must exist.
        let num_queues = mmio_read::<u16>(common + VIRTIO_COMMON_NUM_QUEUES);
        if num_queues < 2 {
            serial_write("FerrumOS: virtio-net queues missing\n");
            return None;
        }
        let rx_notify = net_setup_queue(
            common,
            0,
            core::ptr::addr_of_mut!(NET_RX_DESC) as u64,
            core::ptr::addr_of_mut!(NET_RX_AVAIL) as u64,
            core::ptr::addr_of_mut!(NET_RX_USED) as u64,
            notify_base,
            notify_multiplier,
        )?;
        let tx_notify = net_setup_queue(
            common,
            1,
            core::ptr::addr_of_mut!(NET_TX_DESC) as u64,
            core::ptr::addr_of_mut!(NET_TX_AVAIL) as u64,
            core::ptr::addr_of_mut!(NET_TX_USED) as u64,
            notify_base,
            notify_multiplier,
        )?;

        // Post every receive buffer before DRIVER_OK, so a packet
        // arriving the moment the link comes up has somewhere to land.
        let rx_desc = core::ptr::addr_of_mut!(NET_RX_DESC.0) as *mut VirtqDesc;
        let rx_buffers = core::ptr::addr_of_mut!(NET_RX_BUFFERS.0) as *mut u8;
        for i in 0..NET_RX_BUFFER_COUNT {
            rx_desc.add(i).write_volatile(VirtqDesc {
                addr: rx_buffers.add(i * NET_BUFFER_SIZE) as u64,
                len: NET_BUFFER_SIZE as u32,
                flags: VIRTQ_DESC_F_WRITE,
                next: 0,
            });
            core::ptr::addr_of_mut!(NET_RX_AVAIL.ring)
                .cast::<u16>()
                .add(i)
                .write_volatile(i as u16);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        core::ptr::addr_of_mut!(NET_RX_AVAIL.idx)
            .write_volatile(NET_RX_BUFFER_COUNT as u16);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);

        // Device is live; tell it the receive buffers are waiting.
        mmio_write::<u8>(
            common + VIRTIO_COMMON_DEVICE_STATUS,
            VIRTIO_STATUS_ACKNOWLEDGE
                | VIRTIO_STATUS_DRIVER
                | VIRTIO_STATUS_FEATURES_OK
                | VIRTIO_STATUS_DRIVER_OK,
        );
        mmio_write::<u16>(rx_notify, 0);

        // The MAC is the first device-config field; link status
        // (bit 0 = up) follows it when VIRTIO_NET_F_STATUS was taken.
        let mut mac = [0u8; 6];
        for (i, byte) in mac.iter_mut().enumerate() {
            *byte = mmio_read::<u8>(device_cfg + i as u64);
        }
        serial_write("FerrumOS: virtio-net MAC ");
        for (i, byte) in mac.iter().enumerate() {
            if i > 0 {
                serial_write(":");
            }
            serial_write_hex_byte(*byte);
        }
        if mac == [0; 6] || mac == [0xFF; 6] {
            serial_write(" invalid\n");
            return None;
        }
        serial_write(" OK\n");
        if driver_low & (1 << 16) != 0 {
            let link_status = mmio_read::<u16>(device_cfg + 6);
            if link_status & 1 == 0 {
                serial_write("FerrumOS: virtio-net link down\n");
                return None;
            }
            serial_write("FerrumOS: virtio-net link up OK\n");
        }

        Some(VirtioNet {
            rx_notify,
            tx_notify,
            mac,
            rx_avail_idx: NET_RX_BUFFER_COUNT as u16,
            rx_used_idx: 0,
            tx_avail_idx: 0,
            tx_used_idx: 0,
        })
    }
}

impl VirtioNet {
    /// Transmit one Ethernet frame and poll for completion. The
    /// 12-byte virtio-net header in front of the frame is all zero:
    /// no checksum or segmentation offload is requested.
    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() + NET_HEADER_SIZE > NET_BUFFER_SIZE {
            return false;
        }
        // SAFETY: the descriptor points only at the NET_TX_BUFFER
        // static, the queue was enabled in virtio_net_init, and
        // frames are sent one at a time from this single thread, so
        // the device never sees a half-built buffer: the avail index
        // is published last, after a fence, then the notify register
        // is written.
        unsafe {
            let buffer = core::ptr::addr_of_mut!(NET_TX_BUFFER.0) as *mut u8;
            for i in 0..NET_HEADER_SIZE {
                buffer.add(i).write_volatile(0);
            }
            for (i, byte) in frame.iter().enumerate() {
                buffer.add(NET_HEADER_SIZE + i).write_volatile(*byte);
            }
            let desc = core::ptr::addr_of_mut!(NET_TX_DESC.0) as *mut VirtqDesc;
            desc.write_volatile(VirtqDesc {
                addr: buffer as u64,
                len: (NET_HEADER_SIZE + frame.len()) as u32,
                flags: 0,
                next: 0,
            });
            let slot = (self.tx_avail_idx as usize) % NET_VQ_SIZE;
            core::ptr::addr_of_mut!(NET_TX_AVAIL.ring)
                .cast::<u16>()
                .add(slot)
                .write_volatile(0);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            self.tx_avail_idx = self.tx_avail_idx.wrapping_add(1);
            core::ptr::addr_of_mut!(NET_TX_AVAIL.idx).write_volatile(self.tx_avail_idx);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            mmio_write::<u16>(self.tx_notify, 1);

            let mut spins = 0u64;
            loop {
                let used_idx = core::ptr::addr_of!(NET_TX_USED.idx).read_volatile();
                if used_idx != self.tx_used_idx {
                    let elem = core::ptr::addr_of!(NET_TX_USED.ring)
                        .cast::<VirtqUsedElem>()
                        .add((self.tx_used_idx as usize) % NET_VQ_SIZE)
                        .read_volatile();
                    self.tx_used_idx = self.tx_used_idx.wrapping_add(1);
                    if elem.id != 0 {
                        serial_write("FerrumOS: virtio-net tx used id mismatch\n");
                        return false;
                    }
                    return true;
                }
                spins += 1;
                if spins > 50_000_000 {
                    serial_write("FerrumOS: virtio-net tx timeout\n");
                    return false;
                }
                core::hint::spin_loop();
            }
        }
    }

    /// Wait for one received Ethernet frame, copy it into `out`
    /// (without the virtio-net header) and return its length. The
    /// consumed receive buffer is posted straight back to the device.
    fn recv(&mut self, out: &mut [u8]) -> Option<usize> {
        // SAFETY: the used ring and receive buffers are FerrumOS
        // statics the device DMAs into; a buffer is only read after
        // the device publishes it in the used ring, and it is handed
        // back through the avail ring only after its contents have
        // been copied out.
        unsafe {
            let mut spins = 0u64;
            loop {
                let used_idx = core::ptr::addr_of!(NET_RX_USED.idx).read_volatile();
                if used_idx != self.rx_used_idx {
                    let elem = core::ptr::addr_of!(NET_RX_USED.ring)
                        .cast::<VirtqUsedElem>()
                        .add((self.rx_used_idx as usize) % NET_VQ_SIZE)
                        .read_volatile();
                    self.rx_used_idx = self.rx_used_idx.wrapping_add(1);
                    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                    let buffer_index = elem.id as usize;
                    let total = elem.len as usize;
                    let mut frame_len = None;
                    if buffer_index < NET_RX_BUFFER_COUNT
                        && total > NET_HEADER_SIZE
                        && total <= NET_BUFFER_SIZE
                    {
                        let buffer = (core::ptr::addr_of!(NET_RX_BUFFERS.0) as *const u8)
                            .add(buffer_index * NET_BUFFER_SIZE + NET_HEADER_SIZE);
                        let len = core::cmp::min(total - NET_HEADER_SIZE, out.len());
                        for (i, byte) in out.iter_mut().take(len).enumerate() {
                            *byte = buffer.add(i).read_volatile();
                        }
                        frame_len = Some(len);
                    }
                    // Repost the buffer, valid packet or not, so the
                    // device always has somewhere to put the next one.
                    if buffer_index < NET_RX_BUFFER_COUNT {
                        let slot = (self.rx_avail_idx as usize) % NET_VQ_SIZE;
                        core::ptr::addr_of_mut!(NET_RX_AVAIL.ring)
                            .cast::<u16>()
                            .add(slot)
                            .write_volatile(buffer_index as u16);
                        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                        self.rx_avail_idx = self.rx_avail_idx.wrapping_add(1);
                        core::ptr::addr_of_mut!(NET_RX_AVAIL.idx)
                            .write_volatile(self.rx_avail_idx);
                        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                        mmio_write::<u16>(self.rx_notify, 0);
                    }
                    return frame_len;
                }
                spins += 1;
                if spins > 200_000_000 {
                    serial_write("FerrumOS: virtio-net rx timeout\n");
                    return None;
                }
                core::hint::spin_loop();
            }
        }
    }
}

/// Unit-017 check: ARP for the gateway, then ICMP echo to it. Both
/// replies come from the real network stack on the other side of the
/// NIC, so a pass means packets genuinely left and arrived.
fn virtio_net_check() -> bool {
    let mut net = match virtio_net_init() {
        Some(net) => net,
        None => return false,
    };

    // ARP request (RFC 826): broadcast "who has 10.0.2.2?".
    let mut arp = [0u8; 42];
    arp[0..6].copy_from_slice(&[0xFF; 6]);
    arp[6..12].copy_from_slice(&net.mac);
    arp[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    arp[14..16].copy_from_slice(&1u16.to_be_bytes()); // Ethernet.
    arp[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // IPv4.
    arp[18] = 6; // MAC length.
    arp[19] = 4; // IPv4 length.
    arp[20..22].copy_from_slice(&1u16.to_be_bytes()); // Request.
    arp[22..28].copy_from_slice(&net.mac);
    arp[28..32].copy_from_slice(&NET_GUEST_IP);
    // Target MAC unknown: zeros. Target IP is the gateway.
    arp[38..42].copy_from_slice(&NET_GATEWAY_IP);
    if !net.send(&arp) {
        serial_write("FerrumOS: virtio-net ARP request send failed\n");
        return false;
    }
    serial_write("FerrumOS: virtio-net ARP request sent OK\n");

    // Wait for the ARP reply; ignore anything else on the wire.
    let mut gateway_mac: Option<[u8; 6]> = None;
    let mut frame = [0u8; 1514];
    for _ in 0..8 {
        let len = match net.recv(&mut frame) {
            Some(len) => len,
            None => return false,
        };
        if len >= 42
            && frame[0..6] == net.mac
            && frame[12..14] == 0x0806u16.to_be_bytes()
            && frame[20..22] == 2u16.to_be_bytes()
            && frame[28..32] == NET_GATEWAY_IP
            && frame[32..38] == net.mac
            && frame[38..42] == NET_GUEST_IP
        {
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&frame[22..28]);
            if mac != [0; 6] {
                gateway_mac = Some(mac);
                break;
            }
        }
    }
    let gateway_mac = match gateway_mac {
        Some(mac) => mac,
        None => {
            serial_write("FerrumOS: virtio-net ARP reply not seen\n");
            return false;
        }
    };
    serial_write("FerrumOS: virtio-net ARP reply 10.0.2.2 OK\n");

    // ICMP echo request (RFC 792) to the gateway, over IPv4.
    let payload = b"FerrumOS ping";
    let icmp_len = 8 + payload.len();
    let ip_len = 20 + icmp_len;
    let mut echo = [0u8; 14 + 20 + 8 + 13];
    echo[0..6].copy_from_slice(&gateway_mac);
    echo[6..12].copy_from_slice(&net.mac);
    echo[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let ip = 14;
    echo[ip] = 0x45;
    echo[ip + 2..ip + 4].copy_from_slice(&(ip_len as u16).to_be_bytes());
    echo[ip + 4..ip + 6].copy_from_slice(&0x4645u16.to_be_bytes());
    echo[ip + 8] = 64; // TTL.
    echo[ip + 9] = 1; // Protocol ICMP.
    echo[ip + 12..ip + 16].copy_from_slice(&NET_GUEST_IP);
    echo[ip + 16..ip + 20].copy_from_slice(&NET_GATEWAY_IP);
    let ip_checksum = internet_checksum(&echo[ip..ip + 20]);
    echo[ip + 10..ip + 12].copy_from_slice(&ip_checksum.to_be_bytes());
    let icmp = ip + 20;
    echo[icmp] = 8; // Echo request.
    echo[icmp + 4..icmp + 6].copy_from_slice(&0x4645u16.to_be_bytes());
    echo[icmp + 6..icmp + 8].copy_from_slice(&1u16.to_be_bytes());
    echo[icmp + 8..icmp + 8 + payload.len()].copy_from_slice(payload);
    let icmp_checksum = internet_checksum(&echo[icmp..icmp + icmp_len]);
    echo[icmp + 2..icmp + 4].copy_from_slice(&icmp_checksum.to_be_bytes());
    if !net.send(&echo) {
        serial_write("FerrumOS: virtio-net ICMP echo send failed\n");
        return false;
    }
    serial_write("FerrumOS: virtio-net ICMP echo request sent OK\n");

    // Wait for the echo reply: same id, sequence and payload, valid
    // IP and ICMP checksums, addressed back to us from the gateway.
    for _ in 0..8 {
        let len = match net.recv(&mut frame) {
            Some(len) => len,
            None => return false,
        };
        if len >= 14 + ip_len
            && frame[0..6] == net.mac
            && frame[12..14] == 0x0800u16.to_be_bytes()
            && frame[ip] == 0x45
            && frame[ip + 9] == 1
            && frame[ip + 12..ip + 16] == NET_GATEWAY_IP
            && frame[ip + 16..ip + 20] == NET_GUEST_IP
            && internet_checksum(&frame[ip..ip + 20]) == 0
            && frame[icmp] == 0
            && frame[icmp + 1] == 0
            && frame[icmp + 4..icmp + 6] == 0x4645u16.to_be_bytes()
            && frame[icmp + 6..icmp + 8] == 1u16.to_be_bytes()
            && &frame[icmp + 8..icmp + 8 + payload.len()] == payload
            && internet_checksum(&frame[icmp..icmp + icmp_len]) == 0
        {
            serial_write("FerrumOS: virtio-net ICMP echo reply OK\n");
            serial_write("FerrumOS: unit-017 verified\n");
            // Unit-018 continues on the same live NIC: a real TCP
            // connection to a server on the host side of the wire.
            return tcp_check(&mut net, gateway_mac);
        }
    }
    serial_write("FerrumOS: virtio-net ICMP echo reply not seen\n");
    false
}

/// Unit-018: TCP stack — connection, data, close (RFC 9293).
///
/// FerrumOS is the TCP client. It opens a connection from
/// 10.0.2.15:49152 to 10.0.2.2:18018, where the QEMU harness runs a
/// real TCP server on the host side of the virtio-net wire, so the
/// peer is the host's own TCP implementation (the differential
/// reference, as in Linux): a three-way handshake (SYN, SYN-ACK,
/// ACK), one data segment each way with cumulative acknowledgements
/// and exact payload checks, then an orderly close (FIN, ACK of the
/// FIN, the peer's FIN, final ACK). Sequence numbers follow the RFC:
/// SYN and FIN each consume one sequence number, data consumes one
/// per byte. Every segment carries a correct checksum over the IPv4
/// pseudo-header plus the segment, and every received segment is
/// checksum-verified before it is believed. Nothing is looped back
/// inside the kernel; if the host server never answers, the unit
/// fails instead of passing.
const TCP_LOCAL_PORT: u16 = 49152;
const TCP_REMOTE_PORT: u16 = 18018;
const TCP_FLAG_FIN: u8 = 0x01;
const TCP_FLAG_SYN: u8 = 0x02;
const TCP_FLAG_PSH: u8 = 0x08;
const TCP_FLAG_ACK: u8 = 0x10;
const TCP_INITIAL_SEQ: u32 = 0x4645_0001;
const TCP_MAX_PAYLOAD: usize = 64;

/// TCP checksum over the IPv4 pseudo-header and the segment
/// (RFC 9293 section 3.1). With the checksum field already filled
/// in, a correct segment checksums to zero.
fn tcp_checksum(src_ip: &[u8; 4], dst_ip: &[u8; 4], segment: &[u8]) -> u16 {
    let mut buffer = [0u8; 12 + 1514];
    buffer[0..4].copy_from_slice(src_ip);
    buffer[4..8].copy_from_slice(dst_ip);
    buffer[9] = 6; // Protocol TCP.
    buffer[10..12].copy_from_slice(&(segment.len() as u16).to_be_bytes());
    buffer[12..12 + segment.len()].copy_from_slice(segment);
    internet_checksum(&buffer[..12 + segment.len()])
}

/// Send one TCP segment to the gateway peer. `with_mss` adds the
/// maximum-segment-size option a SYN carries. Returns false when the
/// NIC refuses the frame.
fn tcp_send(
    net: &mut VirtioNet,
    gateway_mac: [u8; 6],
    seq: u32,
    ack: u32,
    flags: u8,
    payload: &[u8],
    with_mss: bool,
) -> bool {
    if payload.len() > TCP_MAX_PAYLOAD {
        return false;
    }
    let tcp_header_len = if with_mss { 24 } else { 20 };
    let ip_len = 20 + tcp_header_len + payload.len();
    let mut frame = [0u8; 14 + 20 + 24 + TCP_MAX_PAYLOAD];
    frame[0..6].copy_from_slice(&gateway_mac);
    frame[6..12].copy_from_slice(&net.mac);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let ip = 14;
    frame[ip] = 0x45;
    frame[ip + 2..ip + 4].copy_from_slice(&(ip_len as u16).to_be_bytes());
    frame[ip + 4..ip + 6].copy_from_slice(&0x4646u16.to_be_bytes());
    frame[ip + 8] = 64; // TTL.
    frame[ip + 9] = 6; // Protocol TCP.
    frame[ip + 12..ip + 16].copy_from_slice(&NET_GUEST_IP);
    frame[ip + 16..ip + 20].copy_from_slice(&NET_GATEWAY_IP);
    let ip_checksum = internet_checksum(&frame[ip..ip + 20]);
    frame[ip + 10..ip + 12].copy_from_slice(&ip_checksum.to_be_bytes());
    let tcp = ip + 20;
    frame[tcp..tcp + 2].copy_from_slice(&TCP_LOCAL_PORT.to_be_bytes());
    frame[tcp + 2..tcp + 4].copy_from_slice(&TCP_REMOTE_PORT.to_be_bytes());
    frame[tcp + 4..tcp + 8].copy_from_slice(&seq.to_be_bytes());
    frame[tcp + 8..tcp + 12].copy_from_slice(&ack.to_be_bytes());
    frame[tcp + 12] = ((tcp_header_len / 4) as u8) << 4;
    frame[tcp + 13] = flags;
    frame[tcp + 14..tcp + 16].copy_from_slice(&4096u16.to_be_bytes());
    if with_mss {
        frame[tcp + 20] = 2; // Option: maximum segment size.
        frame[tcp + 21] = 4; // Option length.
        frame[tcp + 22..tcp + 24].copy_from_slice(&1460u16.to_be_bytes());
    }
    let payload_at = tcp + tcp_header_len;
    frame[payload_at..payload_at + payload.len()].copy_from_slice(payload);
    let segment_len = tcp_header_len + payload.len();
    let checksum = tcp_checksum(
        &NET_GUEST_IP,
        &NET_GATEWAY_IP,
        &frame[tcp..tcp + segment_len],
    );
    frame[tcp + 16..tcp + 18].copy_from_slice(&checksum.to_be_bytes());
    net.send(&frame[..14 + ip_len])
}

/// One validated TCP segment received from the peer.
struct TcpSegment {
    seq: u32,
    ack: u32,
    flags: u8,
    payload_len: usize,
    payload: [u8; TCP_MAX_PAYLOAD],
}

/// Wait for the next TCP segment of this connection, ignoring other
/// traffic on the wire. A segment is only returned after its
/// Ethernet, IPv4 and TCP fields and both checksums check out.
fn tcp_recv(net: &mut VirtioNet, gateway_mac: [u8; 6]) -> Option<TcpSegment> {
    let mut frame = [0u8; 1514];
    for _ in 0..16 {
        let len = net.recv(&mut frame)?;
        let ip = 14;
        if len < ip + 20
            || frame[0..6] != net.mac
            || frame[6..12] != gateway_mac
            || frame[12..14] != 0x0800u16.to_be_bytes()
            || frame[ip] >> 4 != 4
            || frame[ip + 9] != 6
            || frame[ip + 12..ip + 16] != NET_GATEWAY_IP
            || frame[ip + 16..ip + 20] != NET_GUEST_IP
            || internet_checksum(&frame[ip..ip + 20]) != 0
        {
            continue;
        }
        let ip_header_len = ((frame[ip] & 0x0F) as usize) * 4;
        let ip_total_len = u16::from_be_bytes([frame[ip + 2], frame[ip + 3]]) as usize;
        if ip_header_len < 20 || ip_total_len < ip_header_len + 20 || ip + ip_total_len > len {
            continue;
        }
        let tcp = ip + ip_header_len;
        let tcp_header_len = ((frame[tcp + 12] >> 4) as usize) * 4;
        if tcp_header_len < 20 || ip_header_len + tcp_header_len > ip_total_len {
            continue;
        }
        let segment_len = ip_total_len - ip_header_len;
        if frame[tcp..tcp + 2] != TCP_REMOTE_PORT.to_be_bytes()
            || frame[tcp + 2..tcp + 4] != TCP_LOCAL_PORT.to_be_bytes()
            || tcp_checksum(
                &NET_GATEWAY_IP,
                &NET_GUEST_IP,
                &frame[tcp..tcp + segment_len],
            ) != 0
        {
            continue;
        }
        let payload_len = segment_len - tcp_header_len;
        if payload_len > TCP_MAX_PAYLOAD {
            continue;
        }
        let mut payload = [0u8; TCP_MAX_PAYLOAD];
        payload[..payload_len]
            .copy_from_slice(&frame[tcp + tcp_header_len..tcp + segment_len]);
        return Some(TcpSegment {
            seq: u32::from_be_bytes([frame[tcp + 4], frame[tcp + 5], frame[tcp + 6], frame[tcp + 7]]),
            ack: u32::from_be_bytes([
                frame[tcp + 8],
                frame[tcp + 9],
                frame[tcp + 10],
                frame[tcp + 11],
            ]),
            flags: frame[tcp + 13],
            payload_len,
            payload,
        });
    }
    None
}

/// Unit-018 check: handshake, one data segment each way, orderly
/// close, all against the real TCP server across the NIC.
fn tcp_check(net: &mut VirtioNet, gateway_mac: [u8; 6]) -> bool {
    // SYN: the handshake opens with our initial sequence number.
    if !tcp_send(
        net,
        gateway_mac,
        TCP_INITIAL_SEQ,
        0,
        TCP_FLAG_SYN,
        &[],
        true,
    ) {
        serial_write("FerrumOS: TCP SYN send failed\n");
        return false;
    }
    serial_write("FerrumOS: TCP SYN sent OK\n");

    // SYN-ACK: the peer acknowledges our SYN (initial seq + 1) and
    // offers its own initial sequence number.
    let mut remote_seq: Option<u32> = None;
    for _ in 0..8 {
        let segment = match tcp_recv(net, gateway_mac) {
            Some(segment) => segment,
            None => return false,
        };
        if segment.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK) == TCP_FLAG_SYN | TCP_FLAG_ACK
            && segment.ack == TCP_INITIAL_SEQ.wrapping_add(1)
        {
            remote_seq = Some(segment.seq);
            break;
        }
    }
    let remote_isn = match remote_seq {
        Some(seq) => seq,
        None => {
            serial_write("FerrumOS: TCP SYN-ACK not seen\n");
            return false;
        }
    };
    serial_write("FerrumOS: TCP SYN-ACK received OK\n");

    // ACK completes the handshake; the connection is established.
    let local_seq = TCP_INITIAL_SEQ.wrapping_add(1);
    let mut remote_next = remote_isn.wrapping_add(1);
    if !tcp_send(net, gateway_mac, local_seq, remote_next, TCP_FLAG_ACK, &[], false) {
        serial_write("FerrumOS: TCP handshake ACK send failed\n");
        return false;
    }
    serial_write("FerrumOS: TCP connection established OK\n");

    // One data segment to the server.
    let request = b"FerrumOS TCP hello\n";
    if !tcp_send(
        net,
        gateway_mac,
        local_seq,
        remote_next,
        TCP_FLAG_PSH | TCP_FLAG_ACK,
        request,
        false,
    ) {
        serial_write("FerrumOS: TCP data send failed\n");
        return false;
    }
    serial_write("FerrumOS: TCP data sent OK\n");
    let after_data_seq = local_seq.wrapping_add(request.len() as u32);

    // The server's reply: exact payload, in sequence, acknowledging
    // every byte we sent. A bare ACK of our data may arrive first.
    let reply = b"FerrumOS TCP reply\n";
    let mut got_reply = false;
    for _ in 0..8 {
        let segment = match tcp_recv(net, gateway_mac) {
            Some(segment) => segment,
            None => return false,
        };
        if segment.flags & TCP_FLAG_ACK == 0 || segment.ack != after_data_seq {
            continue;
        }
        if segment.payload_len == 0 {
            continue; // Bare ACK of our data; reply still coming.
        }
        if segment.seq == remote_next && &segment.payload[..segment.payload_len] == reply {
            remote_next = remote_next.wrapping_add(reply.len() as u32);
            got_reply = true;
            break;
        }
    }
    if !got_reply {
        serial_write("FerrumOS: TCP data reply not seen\n");
        return false;
    }
    serial_write("FerrumOS: TCP data reply OK\n");

    // FIN closes our side; it consumes one sequence number and also
    // acknowledges the reply.
    if !tcp_send(
        net,
        gateway_mac,
        after_data_seq,
        remote_next,
        TCP_FLAG_FIN | TCP_FLAG_ACK,
        &[],
        false,
    ) {
        serial_write("FerrumOS: TCP FIN send failed\n");
        return false;
    }
    serial_write("FerrumOS: TCP FIN sent OK\n");
    let after_fin_seq = after_data_seq.wrapping_add(1);

    // The peer acknowledges our FIN and sends its own FIN; our final
    // ACK completes the close.
    for _ in 0..8 {
        let segment = match tcp_recv(net, gateway_mac) {
            Some(segment) => segment,
            None => return false,
        };
        if segment.flags & TCP_FLAG_FIN != 0
            && segment.flags & TCP_FLAG_ACK != 0
            && segment.seq == remote_next
            && segment.ack == after_fin_seq
        {
            let final_ack = remote_next.wrapping_add(1);
            if !tcp_send(
                net,
                gateway_mac,
                after_fin_seq,
                final_ack,
                TCP_FLAG_ACK,
                &[],
                false,
            ) {
                serial_write("FerrumOS: TCP final ACK send failed\n");
                return false;
            }
            serial_write("FerrumOS: TCP close complete OK\n");
            serial_write("FerrumOS: unit-018 verified\n");
            return true;
        }
    }
    serial_write("FerrumOS: TCP peer FIN not seen\n");
    false
}


/// Unit-019: window manager + first apps.
///
/// A small compositor in the spirit of X11/Wayland window managers:
/// three app windows (Terminal, Files, Clock) are stacked in z-order,
/// focusing a window raises it above the others and recolours its
/// title bar, moving a window is clamped so it can never leave the
/// work area (below the top bar, above the dock), closing a window
/// reveals whatever was underneath, and a hit test picks the topmost
/// window at a point. Every operation repaints the whole desktop
/// (damage repair) and is verified by reading pixels back from the
/// real framebuffer captured before ExitBootServices, so a stale or
/// mis-stacked window fails the unit instead of passing silently.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WmApp {
    Terminal,
    Files,
    Clock,
}

#[derive(Clone, Copy)]
struct WmWindow {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    app: WmApp,
    open: bool,
}

struct WindowManager {
    windows: [WmWindow; 3],
    /// Window indices from bottom to top of the stack.
    order: [usize; 3],
    focused: usize,
}

const WM_BG: u32 = 0x0020_4030;
const WM_BAR: u32 = 0x0010_2018;
const WM_TITLE_FOCUSED: u32 = 0x00E0_8020;
const WM_TITLE_UNFOCUSED: u32 = 0x0060_6060;
const WM_CLOSE: u32 = 0x00C0_3030;
const WM_TERMINAL_BODY: u32 = 0x0018_1818;
const WM_FILES_BODY: u32 = 0x00F6_F0E0;
const WM_CLOCK_BODY: u32 = 0x0020_6080;
const WM_TOP_BAR: usize = 32;
const WM_DOCK: usize = 64;
const WM_TITLE_H: usize = 28;

impl WindowManager {
    fn new() -> Self {
        WindowManager {
            windows: [
                WmWindow { x: 80, y: 80, w: 520, h: 320, app: WmApp::Terminal, open: true },
                WmWindow { x: 420, y: 180, w: 520, h: 320, app: WmApp::Files, open: true },
                WmWindow { x: 760, y: 90, w: 360, h: 260, app: WmApp::Clock, open: true },
            ],
            order: [0, 1, 2],
            focused: 2,
        }
    }

    /// Focus a window and raise it to the top of the stack.
    fn focus_raise(&mut self, index: usize) {
        let mut next = [0usize; 3];
        let mut slot = 0;
        for &entry in self.order.iter() {
            if entry != index {
                next[slot] = entry;
                slot += 1;
            }
        }
        next[2] = index;
        self.order = next;
        self.focused = index;
    }

    /// Move a window by a delta, clamped inside the work area.
    fn move_window(&mut self, index: usize, dx: i32, dy: i32, screen_w: usize, screen_h: usize) {
        let win = &mut self.windows[index];
        let max_x = screen_w.saturating_sub(win.w) as i32;
        let max_y = screen_h.saturating_sub(WM_DOCK + win.h) as i32;
        win.x = (win.x as i32 + dx).clamp(0, max_x) as usize;
        win.y = (win.y as i32 + dy).clamp(WM_TOP_BAR as i32, max_y) as usize;
    }

    /// Close a window; focus falls to the topmost remaining window.
    fn close(&mut self, index: usize) {
        self.windows[index].open = false;
        for &entry in self.order.iter().rev() {
            if self.windows[entry].open {
                self.focused = entry;
                break;
            }
        }
    }

    /// Topmost open window containing a point, if any.
    fn hit_test(&self, x: usize, y: usize) -> Option<usize> {
        for &entry in self.order.iter().rev() {
            let win = &self.windows[entry];
            if win.open && x >= win.x && x < win.x + win.w && y >= win.y && y < win.y + win.h {
                return Some(entry);
            }
        }
        None
    }

    /// Repaint the desktop: background, bars, then windows bottom-up.
    ///
    /// # Safety
    /// `fb` must be the framebuffer base with `stride` pixels per
    /// scan line and at least `screen_w` x `screen_h` visible pixels.
    unsafe fn draw(&self, fb: *mut u32, stride: usize, screen_w: usize, screen_h: usize) {
        // SAFETY: every fill is clipped to the screen bounds below,
        // and the caller guarantees the framebuffer geometry.
        unsafe {
            let fill = |x0: usize, y0: usize, w: usize, h: usize, colour: u32| {
                for y in y0..core::cmp::min(y0 + h, screen_h) {
                    for x in x0..core::cmp::min(x0 + w, screen_w) {
                        fb.add(y * stride + x).write_volatile(colour);
                    }
                }
            };
            fill(0, 0, screen_w, screen_h, WM_BG);
            fill(0, 0, screen_w, WM_TOP_BAR, WM_BAR);
            fill(screen_w / 3, screen_h - 56, screen_w / 3, 40, WM_BAR);
            for &entry in self.order.iter() {
                let win = &self.windows[entry];
                if !win.open {
                    continue;
                }
                let body = match win.app {
                    WmApp::Terminal => WM_TERMINAL_BODY,
                    WmApp::Files => WM_FILES_BODY,
                    WmApp::Clock => WM_CLOCK_BODY,
                };
                fill(win.x, win.y, win.w, win.h, body);
                let title = if entry == self.focused {
                    WM_TITLE_FOCUSED
                } else {
                    WM_TITLE_UNFOCUSED
                };
                fill(win.x, win.y, win.w, WM_TITLE_H, title);
                // Close box at the right end of the title bar.
                fill(win.x + win.w - 24, win.y + 6, 16, 16, WM_CLOSE);
                // First app content, distinct per app.
                match win.app {
                    WmApp::Terminal => {
                        // Prompt lines.
                        for row in 0..4 {
                            fill(win.x + 20, win.y + 52 + row * 28, 220 - row * 30, 10, 0x0040_C060);
                        }
                    }
                    WmApp::Files => {
                        // File rows with an accent icon block.
                        for row in 0..4 {
                            fill(win.x + 20, win.y + 52 + row * 36, 28, 24, WM_TITLE_FOCUSED);
                            fill(win.x + 64, win.y + 58 + row * 36, 260, 12, 0x0090_9088);
                        }
                    }
                    WmApp::Clock => {
                        // Clock face and hands.
                        fill(win.x + 110, win.y + 60, 140, 140, 0x00F6_F0E0);
                        fill(win.x + 176, win.y + 80, 8, 52, WM_BAR);
                        fill(win.x + 180, win.y + 126, 44, 8, WM_BAR);
                    }
                }
            }
        }
    }
}

/// Unit-019 check: create, focus/raise, move, close and reopen app
/// windows on the real framebuffer, verifying pixels after each step.
fn window_manager_check() -> bool {
    // SAFETY: FB_* were written by desktop_check before
    // ExitBootServices; interrupts are off and this runs
    // single-threaded. The framebuffer lies in the identity-mapped
    // first 4 GiB (checked below), so its address is directly usable
    // under FerrumOS's own page tables.
    unsafe {
        let base = core::ptr::addr_of!(FB_BASE).read_volatile();
        let width = core::ptr::addr_of!(FB_WIDTH).read_volatile();
        let height = core::ptr::addr_of!(FB_HEIGHT).read_volatile();
        let stride = core::ptr::addr_of!(FB_STRIDE).read_volatile();
        if base == 0 || base >= 4 * 1024 * 1024 * 1024 || width < 1200 || height < 700 || stride < width {
            serial_write("FerrumOS: wm framebuffer unavailable\n");
            return false;
        }
        let fb = base as *mut u32;
        let pixel = |x: usize, y: usize| fb.add(y * stride + x).read_volatile();

        let mut wm = WindowManager::new();
        wm.draw(fb, stride, width, height);
        // Each app body is visible where nothing overlaps it, and the
        // overlap of Terminal/Files shows Files (it starts on top).
        if pixel(100, 150) != WM_TERMINAL_BODY
            || pixel(700, 300) != WM_FILES_BODY
            || pixel(900, 300) != WM_CLOCK_BODY
            || pixel(500, 300) != WM_FILES_BODY
            || wm.hit_test(500, 300) != Some(1)
            || pixel(780, 100) != WM_TITLE_FOCUSED
        {
            serial_write("FerrumOS: wm initial windows mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm windows terminal files clock OK\n");

        // Focus Terminal: it raises above Files, its title turns
        // focused-orange, the overlap now shows Terminal, and the
        // hit test agrees with the new stacking order.
        wm.focus_raise(0);
        wm.draw(fb, stride, width, height);
        if wm.order != [1, 2, 0]
            || wm.focused != 0
            || pixel(100, 90) != WM_TITLE_FOCUSED
            || pixel(500, 300) != WM_TERMINAL_BODY
            || wm.hit_test(500, 300) != Some(0)
            || pixel(780, 100) != WM_TITLE_UNFOCUSED
        {
            serial_write("FerrumOS: wm focus and raise mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm focus and raise OK\n");

        // A huge drag is clamped to the work area, never off-screen.
        wm.move_window(0, 100_000, 100_000, width, height);
        if wm.windows[0].x != width - 520 || wm.windows[0].y != height - WM_DOCK - 320 {
            serial_write("FerrumOS: wm move clamp mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm move clamped OK\n");

        // Move to a normal place: repaint must restore the desktop
        // where the window used to be and draw it at the new place.
        let dx = 140 - wm.windows[0].x as i32;
        let dy = 120 - wm.windows[0].y as i32;
        wm.move_window(0, dx, dy, width, height);
        wm.draw(fb, stride, width, height);
        if wm.windows[0].x != 140
            || wm.windows[0].y != 120
            || pixel(90, 90) != WM_BG
            || pixel(160, 130) != WM_TITLE_FOCUSED
            || pixel(600, 200) != WM_TERMINAL_BODY
        {
            serial_write("FerrumOS: wm repaint after move mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm repaint after move OK\n");

        // Closing Clock reveals the desktop underneath it.
        wm.close(2);
        wm.draw(fb, stride, width, height);
        if pixel(1000, 200) != WM_BG || wm.hit_test(1000, 200).is_some() {
            serial_write("FerrumOS: wm close reveal mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm close and reveal OK\n");

        // Reopen Clock focused on top for the final desktop.
        wm.windows[2].open = true;
        wm.focus_raise(2);
        wm.draw(fb, stride, width, height);
        if pixel(900, 300) != WM_CLOCK_BODY
            || pixel(780, 100) != WM_TITLE_FOCUSED
            || pixel(160, 130) != WM_TITLE_UNFOCUSED
            || pixel(900, 450) != WM_FILES_BODY
        {
            serial_write("FerrumOS: wm reopen mismatch\n");
            return false;
        }
        serial_write("FerrumOS: wm reopen OK\n");
        serial_write("FerrumOS: wm desktop drawn\n");

        // Hold the final desktop for the harness screenshot: 100 PIT
        // ticks at 100 Hz is about one second.
        let start = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
        asm!("sti", options(nomem, nostack));
        let mut spins: u64 = 0;
        loop {
            let ticks = core::ptr::addr_of!(ferrum_timer_ticks).read_volatile();
            if ticks.wrapping_sub(start) >= 100 {
                break;
            }
            asm!("hlt", options(nomem, nostack));
            spins += 1;
            if spins > 1_000_000 {
                break;
            }
        }
        asm!("cli", options(nomem, nostack));

        serial_write("FerrumOS: unit-019 verified\n");
        true
    }
}

/// Unit-022: ELF loader + ring 3 user programs.
///
/// FerrumOS now runs a real ELF64 program in ring 3, the way Linux
/// does: the loader validates the ELF header and program headers,
/// maps each PT_LOAD segment into a fresh user address space with
/// the segment's permissions (W^X: a segment is never both writable
/// and executable), zeroes the BSS tail, builds the Linux initial
/// stack (argc, argv, envp, auxv) under a guard page, and enters
/// user mode with `iretq`. The program reaches the kernel only
/// through the `syscall` instruction: STAR/LSTAR/SFMASK are set up
/// with FerrumOS's own GDT and TSS, the entry stub swaps GS to the
/// per-CPU kernel stack, and the Linux x86-64 register convention
/// (number in rax, arguments rdi/rsi/rdx/r10/r8/r9, result in rax,
/// rcx/r11 clobbered) is honoured. User pointers are validated
/// against the user page tables before the kernel touches them, so
/// a program that passes a kernel address gets -EFAULT. A program
/// that touches its read-only text or a supervisor page takes a
/// page fault with the user bit set and is killed, as Linux kills
/// it with SIGSEGV; a privileged instruction raises #GP and is
/// killed the same way. The embedded ELF images below are built
/// byte for byte in the source (like an initramfs /init); loading
/// from the disk filesystem and a fork/execve process model are
/// later units.
const PAGE_USER: u64 = 1 << 2;
const PAGE_NX: u64 = 1 << 63;
const USER_STACK_TOP: u64 = 0x0000_7FFF_FFFF_F000;
const USER_LOAD_BIAS: u64 = 0x40_0000;
const KERNEL_CODE_SELECTOR: u16 = 0x08;
const KERNEL_DATA_SELECTOR: u16 = 0x10;
const USER_DATA_SELECTOR: u16 = 0x23; // GDT 0x20 | RPL 3.
const USER_CODE_SELECTOR: u16 = 0x2B; // GDT 0x28 | RPL 3.

static mut USER_PML4: PageTable = PageTable::EMPTY;
static mut USER_PDPT: PageTable = PageTable::EMPTY;
static mut USER_PDS: [PageTable; 4] = [PageTable::EMPTY; 4];
static mut USER_TABLE_POOL: [PageTable; 24] = [PageTable::EMPTY; 24];
static mut USER_TABLE_NEXT: usize = 0;
static mut USER_FRAMES: [TestFrame; 24] = [const { TestFrame([0; 4096]) }; 24];
static mut USER_FRAME_NEXT: usize = 0;
static mut USER_NX_ENABLED: bool = false;

/// FerrumOS's own GDT. Layout is dictated by syscall/sysret: the
/// kernel CS in STAR must be followed by the kernel SS, and the
/// sysret base must be followed by user SS then user CS.
///   0x00 null, 0x08 kernel code, 0x10 kernel data,
///   0x18 sysret base placeholder, 0x20 user data, 0x28 user code,
///   0x30 TSS (16 bytes, entries 6 and 7).
static mut GDT: [u64; 8] = [0; 8];

#[repr(C, align(16))]
struct TaskStateSegment {
    bytes: [u8; 104],
}

static mut TSS: TaskStateSegment = TaskStateSegment { bytes: [0; 104] };
static mut USER_KERNEL_STACK: PreemptStack = PreemptStack([0; 16_384]);

/// Per-CPU data reached through GS after `swapgs` in the syscall
/// entry stub, exactly the role Linux's per-CPU area plays.
#[repr(C)]
struct PerCpu {
    kernel_rsp: u64,
    user_rsp: u64,
}

static mut PER_CPU: PerCpu = PerCpu { kernel_rsp: 0, user_rsp: 0 };

core::arch::global_asm!(
    ".global ferrum_syscall_entry",
    "ferrum_syscall_entry:",
    // Swap to the kernel GS (per-CPU area), save the user stack
    // pointer and switch to the kernel stack. Interrupts are
    // masked by SFMASK, so this runs to completion.
    "swapgs",
    "mov byte ptr [rip + ferrum_in_syscall], 1",
    "mov qword ptr gs:[8], rsp",
    "mov rsp, qword ptr gs:[0]",
    // exit / exit_group never return to user mode: record the
    // code and unwind to the kernel context that launched the
    // program, the way Linux's do_exit leaves the process.
    "cmp rax, 60",
    "je ferrum_syscall_exit",
    "cmp rax, 231",
    "je ferrum_syscall_exit",
    // Unit-023 process calls (fork, execve, wait4) cannot be
    // answered inside the call: fork must snapshot the caller,
    // a blocking wait must switch to the child, and a successful
    // execve never returns. When the process scheduler is active
    // they save the full user context and unwind to it, the way
    // Linux's do_fork/do_execve/do_wait run in process context.
    // Outside the scheduler they fall through to the dispatch,
    // which answers -ENOSYS.
    "mov qword ptr [rip + ferrum_proc_event], rax",
    "cmp rax, 57",
    "je ferrum_syscall_process",
    "cmp rax, 59",
    "je ferrum_syscall_process",
    "cmp rax, 61",
    "je ferrum_syscall_process",
    // Unit-024 signal calls likewise run in process context:
    // kill must wake and mark other processes, sigreturn must
    // restore the interrupted context, and delivery happens on
    // the way back to user mode.
    "cmp rax, 13",
    "je ferrum_syscall_process",
    "cmp rax, 14",
    "je ferrum_syscall_process",
    "cmp rax, 15",
    "je ferrum_syscall_process",
    "cmp rax, 34",
    "je ferrum_syscall_process",
    "cmp rax, 62",
    "je ferrum_syscall_process",
    "cmp rax, 200",
    "je ferrum_syscall_process",
    "cmp rax, 234",
    "je ferrum_syscall_process",
    // sched_yield must reach the scheduler to switch (unit-024).
    "cmp rax, 24",
    "je ferrum_syscall_process",
    // Unit-025 pipe calls run in process context too: a
    // blocking read or write must park the caller and switch
    // to its peer, close/dup can give a peer EOF or SIGPIPE,
    // and SIGPIPE delivery happens on the way back to user
    // mode. Outside the scheduler they fall through to the
    // dispatch, which answers without blocking.
    "cmp rax, 0",
    "je ferrum_syscall_process",
    "cmp rax, 1",
    "je ferrum_syscall_process",
    "cmp rax, 3",
    "je ferrum_syscall_process",
    "cmp rax, 22",
    "je ferrum_syscall_process",
    "cmp rax, 32",
    "je ferrum_syscall_process",
    "cmp rax, 33",
    "je ferrum_syscall_process",
    "cmp rax, 72",
    "je ferrum_syscall_process",
    "cmp rax, 293",
    "je ferrum_syscall_process",
    // Unit-026 readiness calls run in process context too:
    // poll/select may park the caller until a peer writes,
    // closes or the timeout expires, and ppoll/pselect6 swap
    // the signal mask atomically for the wait. Outside the
    // scheduler they fall through to the dispatch, which
    // answers against the tick clock without a peer.
    "cmp rax, 7",
    "je ferrum_syscall_process",
    "cmp rax, 23",
    "je ferrum_syscall_process",
    "cmp rax, 270",
    "je ferrum_syscall_process",
    "cmp rax, 271",
    "je ferrum_syscall_process",
    // Unit-027 epoll calls run in process context too:
    // epoll_wait/epoll_pwait may park the caller until a peer
    // writes, closes or the timeout expires (pwait swapping
    // the signal mask atomically), and epoll_ctl can wake a
    // peer's wait. Outside the scheduler they fall through to
    // the dispatch, which answers against the tick clock.
    "cmp rax, 213",
    "je ferrum_syscall_process",
    "cmp rax, 232",
    "je ferrum_syscall_process",
    "cmp rax, 233",
    "je ferrum_syscall_process",
    "cmp rax, 281",
    "je ferrum_syscall_process",
    "cmp rax, 291",
    "je ferrum_syscall_process",
    // Unit-029 eventfd creation runs in process context too,
    // with the descriptor table the scheduler owns; its
    // blocking read/write already route above (0 and 1).
    "cmp rax, 284",
    "je ferrum_syscall_process",
    "cmp rax, 290",
    "je ferrum_syscall_process",
    // Unit-030 timerfd calls run in process context too:
    // creation lands in the caller's descriptor table, and
    // settime can wake a peer's blocked read or readiness
    // wait. Outside the scheduler they fall through to the
    // dispatch, which answers against the tick clock.
    "cmp rax, 283",
    "je ferrum_syscall_process",
    "cmp rax, 286",
    "je ferrum_syscall_process",
    "cmp rax, 287",
    "je ferrum_syscall_process",
    // Unit-031 signalfd calls run in process context too:
    // creation and mask updates land in the caller's
    // descriptor table, readiness and reads consult the
    // caller's pending pool, and a mask update can wake a
    // peer's blocked read. Outside the scheduler they fall
    // through to the dispatch, with no pending pool.
    "cmp rax, 282",
    "je ferrum_syscall_process",
    "cmp rax, 289",
    "je ferrum_syscall_process",
    "jmp ferrum_syscall_dispatch_path",
    "ferrum_syscall_process:",
    "cmp byte ptr [rip + ferrum_proc_mode], 0",
    "je ferrum_syscall_dispatch_path",
    // Save the user context (UserContext layout) for the
    // scheduler: return RIP is rcx, RFLAGS is r11, the user
    // stack pointer was saved in the per-CPU area at entry.
    "mov qword ptr [rip + ferrum_saved_context + 0], rcx",
    "mov rax, qword ptr gs:[8]",
    "mov qword ptr [rip + ferrum_saved_context + 8], rax",
    "mov qword ptr [rip + ferrum_saved_context + 16], r11",
    "mov rax, qword ptr [rip + ferrum_proc_event]",
    "mov qword ptr [rip + ferrum_saved_context + 24], rax",
    "mov qword ptr [rip + ferrum_saved_context + 32], rbx",
    "mov qword ptr [rip + ferrum_saved_context + 40], rcx",
    "mov qword ptr [rip + ferrum_saved_context + 48], rdx",
    "mov qword ptr [rip + ferrum_saved_context + 56], rsi",
    "mov qword ptr [rip + ferrum_saved_context + 64], rdi",
    "mov qword ptr [rip + ferrum_saved_context + 72], rbp",
    "mov qword ptr [rip + ferrum_saved_context + 80], r8",
    "mov qword ptr [rip + ferrum_saved_context + 88], r9",
    "mov qword ptr [rip + ferrum_saved_context + 96], r10",
    "mov qword ptr [rip + ferrum_saved_context + 104], r11",
    "mov qword ptr [rip + ferrum_saved_context + 112], r12",
    "mov qword ptr [rip + ferrum_saved_context + 120], r13",
    "mov qword ptr [rip + ferrum_saved_context + 128], r14",
    "mov qword ptr [rip + ferrum_saved_context + 136], r15",
    "mov qword ptr [rip + ferrum_user_result_kind], 4",
    "jmp ferrum_user_abort",
    "ferrum_syscall_dispatch_path:",
    // Preserve every register the Linux syscall ABI preserves.
    // rax is the result, rcx (return RIP) and r11 (RFLAGS) are
    // the documented clobbers of the syscall instruction itself.
    "push rcx",
    "push r11",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdi",
    "push rsi",
    "push rdx",
    "push r10",
    "push r8",
    "push r9",
    // Allow supervisor access to user pages for the duration of
    // the call when SMAP is active (Linux's stac/clac pair).
    "cmp byte ptr [rip + ferrum_smap], 0",
    "je ferrum_syscall_no_stac",
    "stac",
    "ferrum_syscall_no_stac:",
    // Shuffle Linux syscall registers (rax, rdi, rsi, rdx, r10,
    // r8, r9) into the System V call to the Rust dispatch
    // (rdi, rsi, rdx, rcx, r8, r9, stack).
    "mov r11, rax",
    "sub rsp, 8",
    "push r9",
    "mov r9, r8",
    "mov r8, r10",
    "mov rcx, rdx",
    "mov rdx, rsi",
    "mov rsi, rdi",
    "mov rdi, r11",
    "call ferrum_syscall_dispatch",
    "add rsp, 16",
    "cmp byte ptr [rip + ferrum_smap], 0",
    "je ferrum_syscall_no_clac",
    "clac",
    "ferrum_syscall_no_clac:",
    "pop r9",
    "pop r8",
    "pop r10",
    "pop rdx",
    "pop rsi",
    "pop rdi",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "pop r11",
    "pop rcx",
    "mov byte ptr [rip + ferrum_in_syscall], 0",
    "mov rsp, qword ptr gs:[8]",
    "swapgs",
    "sysretq",
    "ferrum_syscall_exit:",
    "mov qword ptr [rip + ferrum_user_exit_code], rdi",
    "mov qword ptr [rip + ferrum_user_result_kind], 1",
    "jmp ferrum_user_abort",
    // Shared unwind for exit, page fault and #GP in user mode:
    // restore kernel segments and the launching kernel context.
    // GS is swapped back only when the abort came through the
    // syscall entry; interrupt entry never swapped it.
    ".global ferrum_user_abort",
    "ferrum_user_abort:",
    "cli",
    "cmp byte ptr [rip + ferrum_in_syscall], 0",
    "je ferrum_abort_no_swap",
    "mov byte ptr [rip + ferrum_in_syscall], 0",
    "swapgs",
    "ferrum_abort_no_swap:",
    "mov byte ptr [rip + ferrum_user_active], 0",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov fs, ax",
    "mov ss, ax",
    "mov rax, qword ptr [rip + ferrum_user_result_kind]",
    "mov rsp, qword ptr [rip + ferrum_user_kernel_rsp]",
    "jmp qword ptr [rip + ferrum_user_return_rip]",
    ".global ferrum_gp_handler",
    "ferrum_gp_handler:",
    "push rax",
    "inc dword ptr [rip + ferrum_gp_count]",
    "cmp byte ptr [rip + ferrum_user_active], 0",
    "je ferrum_gp_kernel",
    // Same context capture as the page-fault handler (unit-024):
    // a #GP in user mode is SIGSEGV on Linux.
    "mov rax, qword ptr [rsp + 16]",
    "mov qword ptr [rip + ferrum_saved_context + 0], rax",
    "mov qword ptr [rip + ferrum_saved_context + 40], rax",
    "mov rax, qword ptr [rsp + 40]",
    "mov qword ptr [rip + ferrum_saved_context + 8], rax",
    "mov rax, qword ptr [rsp + 32]",
    "mov qword ptr [rip + ferrum_saved_context + 16], rax",
    "mov qword ptr [rip + ferrum_saved_context + 104], rax",
    "mov rax, qword ptr [rsp]",
    "mov qword ptr [rip + ferrum_saved_context + 24], rax",
    "mov qword ptr [rip + ferrum_saved_context + 32], rbx",
    "mov qword ptr [rip + ferrum_saved_context + 48], rdx",
    "mov qword ptr [rip + ferrum_saved_context + 56], rsi",
    "mov qword ptr [rip + ferrum_saved_context + 64], rdi",
    "mov qword ptr [rip + ferrum_saved_context + 72], rbp",
    "mov qword ptr [rip + ferrum_saved_context + 80], r8",
    "mov qword ptr [rip + ferrum_saved_context + 88], r9",
    "mov qword ptr [rip + ferrum_saved_context + 96], r10",
    "mov qword ptr [rip + ferrum_saved_context + 112], r12",
    "mov qword ptr [rip + ferrum_saved_context + 120], r13",
    "mov qword ptr [rip + ferrum_saved_context + 128], r14",
    "mov qword ptr [rip + ferrum_saved_context + 136], r15",
    "mov rax, qword ptr [rsp + 8]",
    "mov qword ptr [rip + ferrum_user_fault_error], rax",
    "mov qword ptr [rip + ferrum_user_result_kind], 3",
    "jmp ferrum_user_abort",
    "ferrum_gp_kernel:",
    // A #GP in the kernel itself is a FerrumOS bug: mark the
    // serial log and stop rather than return to broken state.
    "mov al, 0x47",
    "mov dx, 0x3f8",
    "out dx, al",
    "ferrum_gp_halt:",
    "hlt",
    "jmp ferrum_gp_halt",
    ".global ferrum_user_active",
    "ferrum_user_active: .byte 0",
    ".global ferrum_in_syscall",
    "ferrum_in_syscall: .byte 0",
    ".global ferrum_smap",
    "ferrum_smap: .byte 0",
    ".balign 8",
    ".global ferrum_user_kernel_rsp",
    "ferrum_user_kernel_rsp: .quad 0",
    ".global ferrum_user_return_rip",
    "ferrum_user_return_rip: .quad 0",
    ".global ferrum_user_exit_code",
    "ferrum_user_exit_code: .quad 0",
    ".global ferrum_user_result_kind",
    "ferrum_user_result_kind: .quad 0",
    ".global ferrum_user_fault_error",
    "ferrum_user_fault_error: .quad 0",
    ".global ferrum_gp_count",
    "ferrum_gp_count: .long 0",
    ".global ferrum_proc_mode",
    "ferrum_proc_mode: .byte 0",
    ".balign 8",
    ".global ferrum_proc_event",
    "ferrum_proc_event: .quad 0",
    ".global ferrum_saved_context",
    "ferrum_saved_context: .skip 144",
);

extern "C" {
    fn ferrum_syscall_entry();
    fn ferrum_gp_handler();
    static ferrum_user_active: u8;
    static ferrum_smap: u8;
    static ferrum_user_exit_code: u64;
    static ferrum_user_result_kind: u64;
    static ferrum_user_fault_error: u64;
    static ferrum_proc_mode: u8;
    static ferrum_proc_event: u64;
    static ferrum_saved_context: UserContext;
}

/// Read a model-specific register.
///
/// # Safety
/// `msr` must be a valid MSR for this CPU at ring 0.
unsafe fn rdmsr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: the caller guarantees a valid ring-0 MSR.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    }
    ((high as u64) << 32) | low as u64
}

/// Write a model-specific register.
///
/// # Safety
/// `msr` must be a valid MSR for this CPU at ring 0 and `value`
/// must be a value that register accepts.
unsafe fn wrmsr(msr: u32, value: u64) {
    // SAFETY: the caller guarantees a valid ring-0 MSR and value.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags));
    }
}

/// Install FerrumOS's GDT and TSS and program the syscall MSRs.
/// Returns false if the CPU lacks the syscall instruction.
fn setup_ring3() -> bool {
    // SAFETY: single-threaded with interrupts off. The GDT and TSS
    // are FerrumOS statics fully built before lgdt/ltr, the CS
    // reload lands on the next instruction, every present IDT gate
    // is repointed at the new kernel code selector, and the MSRs
    // written (EFER, STAR, LSTAR, SFMASK, GS bases) are the
    // documented syscall-entry registers.
    unsafe {
        // CPUID 8000_0001h EDX: bit 11 syscall/sysret, bit 20 NX.
        let ext = core::arch::x86_64::__cpuid(0x8000_0001);
        if ext.edx & (1 << 11) == 0 {
            serial_write("FerrumOS: CPU has no syscall instruction\n");
            return false;
        }
        let nx_supported = ext.edx & (1 << 20) != 0;

        let gdt = core::ptr::addr_of_mut!(GDT) as *mut u64;
        let kernel_stack_top =
            core::ptr::addr_of_mut!(USER_KERNEL_STACK.0) as u64 + 16_384;
        let tss_base = core::ptr::addr_of_mut!(TSS.bytes) as u64;
        // TSS: rsp0 at offset 4, I/O map base (offset 102) past
        // the end of the TSS, so user port I/O always faults.
        let tss = tss_base as *mut u8;
        core::ptr::write_bytes(tss, 0, 104);
        (tss.add(4) as *mut u64).write_unaligned(kernel_stack_top);
        (tss.add(102) as *mut u16).write_unaligned(104);

        gdt.add(1).write_volatile(0x00AF_9A00_0000_FFFF); // Kernel code.
        gdt.add(2).write_volatile(0x00CF_9200_0000_FFFF); // Kernel data.
        gdt.add(3).write_volatile(0x00AF_FA00_0000_FFFF); // Sysret base.
        gdt.add(4).write_volatile(0x00CF_F200_0000_FFFF); // User data.
        gdt.add(5).write_volatile(0x00AF_FA00_0000_FFFF); // User code.
        let tss_limit = 103u64;
        gdt.add(6).write_volatile(
            tss_limit
                | ((tss_base & 0xFF_FFFF) << 16)
                | (0x89 << 40)
                | (((tss_base >> 24) & 0xFF) << 56),
        );
        gdt.add(7).write_volatile(tss_base >> 32);

        #[repr(C, packed)]
        struct DescriptorPointer {
            limit: u16,
            base: u64,
        }
        let gdt_pointer = DescriptorPointer {
            limit: (core::mem::size_of::<[u64; 8]>() - 1) as u16,
            base: gdt as u64,
        };
        asm!(
            "lgdt [{ptr}]",
            "push 0x08",
            "lea rax, [rip + 2f]",
            "push rax",
            "retfq",
            "2:",
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov fs, ax",
            "mov ss, ax",
            "mov ax, 0x30",
            "ltr ax",
            ptr = in(reg) &gdt_pointer,
            out("rax") _,
            options(nostack)
        );

        // Repoint every present IDT gate at the new kernel code
        // selector and install the #GP handler (vector 13). The
        // page-fault gate keeps its unit-013 handler.
        let idt = core::ptr::addr_of_mut!(IDT) as *mut IdtEntry;
        for i in 0..256usize {
            let entry = &mut *idt.add(i);
            if entry.type_attr & 0x80 != 0 {
                entry.selector = KERNEL_CODE_SELECTOR;
            }
        }
        IDT[13].set(
            ferrum_gp_handler as *const () as usize as u64,
            KERNEL_CODE_SELECTOR,
        );

        // Per-CPU area and GS bases: user GS is 0, kernel GS (after
        // swapgs) is the per-CPU struct with the kernel stack.
        core::ptr::addr_of_mut!(PER_CPU.kernel_rsp)
            .write_volatile(kernel_stack_top);
        core::ptr::addr_of_mut!(PER_CPU.user_rsp).write_volatile(0);
        wrmsr(0xC000_0101, 0); // IA32_GS_BASE (user).
        wrmsr(0xC000_0102, core::ptr::addr_of!(PER_CPU) as u64); // KERNEL_GS_BASE.

        // EFER: enable syscall (SCE) and, when the CPU has it, NX
        // page protection so data and stack pages are not executable.
        let mut efer = rdmsr(0xC000_0080);
        efer |= 1; // SCE.
        if nx_supported {
            efer |= 1 << 11; // NXE.
        }
        wrmsr(0xC000_0080, efer);
        core::ptr::addr_of_mut!(USER_NX_ENABLED).write_volatile(nx_supported);

        // STAR: kernel CS 0x08 (SS 0x10 follows), sysret base 0x18
        // (user SS 0x20 and user CS 0x28 follow).
        let star = ((0x18u64) << 48) | ((KERNEL_CODE_SELECTOR as u64) << 32);
        wrmsr(0xC000_0081, star);
        wrmsr(
            0xC000_0082,
            ferrum_syscall_entry as *const () as usize as u64,
        ); // LSTAR.
        // SFMASK: mask TF, IF, DF, IOPL, NT and AC on syscall entry.
        wrmsr(0xC000_0084, 0x4_7700);

        // SMAP: if CR4.SMAP is active the entry stub must stac
        // before the kernel touches user buffers.
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        (core::ptr::addr_of!(ferrum_smap) as *mut u8)
            .write_volatile(u8::from(cr4 & (1 << 21) != 0));

        // Read everything back: selectors, MSRs, TSS stack.
        let cs: u16;
        let ss: u16;
        let tr: u16;
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        asm!("mov {0:x}, ss", out(reg) ss, options(nomem, nostack, preserves_flags));
        asm!("str {0:x}", out(reg) tr, options(nomem, nostack, preserves_flags));
        let ok = cs == KERNEL_CODE_SELECTOR
            && ss == KERNEL_DATA_SELECTOR
            && tr == 0x30
            && rdmsr(0xC000_0081) == star
            && rdmsr(0xC000_0082)
                == ferrum_syscall_entry as *const () as usize as u64
            && rdmsr(0xC000_0084) == 0x4_7700
            && rdmsr(0xC000_0080) & 1 == 1
            && (tss.add(4) as *const u64).read_unaligned() == kernel_stack_top;
        if !ok {
            serial_write("FerrumOS: GDT TSS syscall MSR readback mismatch\n");
            return false;
        }
        serial_write("FerrumOS: GDT TSS syscall MSRs OK\n");
        true
    }
}

/// One validated PT_LOAD segment of an ELF image.
#[derive(Clone, Copy)]
struct ElfSegment {
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    flags: u32,
}

/// A loaded user program: entry point and initial stack pointer.
struct LoadedElf {
    entry: u64,
    stack_pointer: u64,
    text_va: u64,
    data_va: u64,
}

fn elf_u16(image: &[u8], at: usize) -> Option<u16> {
    let bytes = image.get(at..at + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn elf_u32(image: &[u8], at: usize) -> Option<u32> {
    let bytes = image.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn elf_u64(image: &[u8], at: usize) -> Option<u64> {
    let bytes = image.get(at..at + 8)?;
    let mut value = [0u8; 8];
    value.copy_from_slice(bytes);
    Some(u64::from_le_bytes(value))
}

/// Allocate a zeroed user frame. Frames are FerrumOS statics, so
/// the identity address is the physical address.
fn alloc_user_frame() -> Option<*mut u8> {
    // SAFETY: single-threaded loader; the frame pool is only
    // touched here and the returned frame is exclusively owned by
    // the address space being built.
    unsafe {
        let next = core::ptr::addr_of!(USER_FRAME_NEXT).read_volatile();
        if next >= 24 {
            return None;
        }
        core::ptr::addr_of_mut!(USER_FRAME_NEXT).write_volatile(next + 1);
        let frame = core::ptr::addr_of_mut!(USER_FRAMES[next].0) as *mut u8;
        core::ptr::write_bytes(frame, 0, 4096);
        Some(frame)
    }
}

/// Allocate a zeroed page table from the user table pool.
fn alloc_user_table() -> Option<*mut u64> {
    // SAFETY: single-threaded loader; pool tables are exclusively
    // owned by the address space being built.
    unsafe {
        let next = core::ptr::addr_of!(USER_TABLE_NEXT).read_volatile();
        if next >= 24 {
            return None;
        }
        core::ptr::addr_of_mut!(USER_TABLE_NEXT).write_volatile(next + 1);
        let table = core::ptr::addr_of_mut!(USER_TABLE_POOL[next].entries)
            as *mut u64;
        core::ptr::write_bytes(table as *mut u8, 0, 4096);
        Some(table)
    }
}

/// Walk the user page tables to the leaf entry for `va`, if any.
/// Huge leaves are returned as their 2 MiB / 1 GiB entries.
fn user_leaf(va: u64) -> Option<u64> {
    // SAFETY: the tables walked are FerrumOS statics built by the
    // loader; entries are read volatile and never followed unless
    // present, and physical addresses are identity-mapped.
    unsafe {
        let mut table = core::ptr::addr_of!(USER_PML4.entries) as *const u64;
        for level in (1..=4).rev() {
            let index = ((va >> (12 + 9 * (level - 1))) & 0x1FF) as usize;
            let entry = table.add(index).read_volatile();
            if entry & PAGE_PRESENT == 0 {
                return None;
            }
            if level == 1 || (level <= 3 && entry & PAGE_HUGE != 0) {
                return Some(entry);
            }
            table = (entry & 0x000F_FFFF_FFFF_F000) as *const u64;
        }
        None
    }
}

/// Map one 4 KiB user page, splitting a 2 MiB identity huge page
/// into 4 KiB supervisor entries first when the user page lands
/// inside the kernel's identity region. Intermediate entries get
/// the user bit; protection comes from the leaf, so supervisor
/// leaves stay supervisor-only.
///
/// # Safety
/// Interrupts must be off and no user program may be running: the
/// tables are rewritten in place.
unsafe fn map_user_page(va: u64, phys: u64, flags: u64) -> Result<(), i64> {
    // SAFETY: the caller guarantees interrupts off and no running
    // user program; every table touched is a FerrumOS static and
    // new tables come from the loader's own pool.
    unsafe {
        let mut table = core::ptr::addr_of_mut!(USER_PML4.entries) as *mut u64;
        for level in (2..=4).rev() {
            let index = ((va >> (12 + 9 * (level - 1))) & 0x1FF) as usize;
            let slot = table.add(index);
            let entry = slot.read_volatile();
            if entry & PAGE_PRESENT == 0 {
                let new_table = alloc_user_table().ok_or(-ENOSPC)?;
                slot.write_volatile(
                    new_table as u64 | PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER,
                );
                table = new_table;
            } else if level == 2 && entry & PAGE_HUGE != 0 {
                // Split the 2 MiB identity page: every 4 KiB entry
                // keeps naming its identity frame as supervisor,
                // then the one user page replaces its entry below.
                let pt = alloc_user_table().ok_or(-ENOSPC)?;
                let base = entry & !0x1F_FFFF;
                for i in 0..512u64 {
                    pt.add(i as usize).write_volatile(
                        (base + i * 4096) | PAGE_PRESENT | PAGE_WRITABLE,
                    );
                }
                slot.write_volatile(
                    pt as u64 | PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER,
                );
                table = pt;
            } else if entry & PAGE_HUGE != 0 {
                return Err(-EINVAL);
            } else {
                // The intermediate entry must allow user access or
                // the leaf's user bit would never be reached.
                slot.write_volatile(entry | PAGE_USER);
                table = (entry & 0x000F_FFFF_FFFF_F000) as *mut u64;
            }
        }
        let index = ((va >> 12) & 0x1FF) as usize;
        table
            .add(index)
            .write_volatile(phys | PAGE_PRESENT | PAGE_USER | flags);
        Ok(())
    }
}

/// Reset the user address space: kernel identity and device
/// mappings stay supervisor-only, user pages are added on top.
///
/// # Safety
/// Interrupts must be off and no user program may be running.
unsafe fn reset_user_address_space() {
    // SAFETY: the caller guarantees interrupts off and no running
    // user program; the tables rewritten are FerrumOS statics and
    // the kernel mappings copied are the unit-013 identity tables
    // plus the alias/MMIO entries already in the kernel PML4.
    unsafe {
        core::ptr::addr_of_mut!(USER_TABLE_NEXT).write_volatile(0);
        core::ptr::addr_of_mut!(USER_FRAME_NEXT).write_volatile(0);
        let pml4 = core::ptr::addr_of_mut!(USER_PML4.entries) as *mut u64;
        let kernel_pml4 = core::ptr::addr_of!(PML4.entries) as *const u64;
        for i in 0..512usize {
            // Entries above the identity region (alias, MMIO) are
            // shared supervisor-only; entry 0 is rebuilt below.
            let shared = if i == 0 {
                0
            } else {
                kernel_pml4.add(i).read_volatile() & !PAGE_USER
            };
            pml4.add(i).write_volatile(shared);
        }
        let pdpt = core::ptr::addr_of_mut!(USER_PDPT.entries) as *mut u64;
        core::ptr::write_bytes(pdpt as *mut u8, 0, 4096);
        for i in 0..4usize {
            let pd = core::ptr::addr_of_mut!(USER_PDS[i].entries) as *mut u64;
            let identity =
                core::ptr::addr_of!(IDENTITY_PDS[i].entries) as *const u64;
            for j in 0..512usize {
                pd.add(j).write_volatile(identity.add(j).read_volatile());
            }
            pdpt.add(i)
                .write_volatile(pd as u64 | PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER);
        }
        pml4.write_volatile(pdpt as u64 | PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER);
    }
}

/// Validate and load an ELF64 executable into a fresh user address
/// space, Linux `load_elf_binary` style. Supports ET_EXEC and
/// ET_DYN (loaded at USER_LOAD_BIAS), PT_LOAD segments with W^X
/// permissions and BSS zeroing, and the Linux initial stack.
/// Anything malformed is -ENOEXEC, as on Linux; a PT_INTERP image
/// is rejected because there is no dynamic linker yet.
///
/// # Safety
/// Interrupts must be off and no user program may be running.
unsafe fn load_elf(image: &[u8]) -> Result<LoadedElf, i64> {
    // SAFETY: same contract as load_elf_args.
    unsafe { load_elf_args(image, &[b"hello-elf"], &[]) }
}

/// Load an ELF image with a caller-supplied argv and envp, the
/// execve path (unit-023). The strings are copied onto the new
/// initial stack; the caller keeps nothing of the old image.
///
/// # Safety
/// Interrupts must be off and no user program may be running.
unsafe fn load_elf_args(
    image: &[u8],
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<LoadedElf, i64> {
    // Header validation, mirroring the checks Linux makes before
    // it trusts a single field of the image.
    if image.len() < 64
        || &image[0..4] != b"\x7fELF"
        || image[4] != 2 // ELFCLASS64.
        || image[5] != 1 // Little-endian.
        || image[6] != 1 // EV_CURRENT.
        || (image[7] != 0 && image[7] != 3) // System V or GNU ABI.
    {
        return Err(-ENOEXEC);
    }
    let elf_type = elf_u16(image, 16).ok_or(-ENOEXEC)?;
    let machine = elf_u16(image, 18).ok_or(-ENOEXEC)?;
    let version = elf_u32(image, 20).ok_or(-ENOEXEC)?;
    let entry_raw = elf_u64(image, 24).ok_or(-ENOEXEC)?;
    let phoff = elf_u64(image, 32).ok_or(-ENOEXEC)?;
    let ehsize = elf_u16(image, 52).ok_or(-ENOEXEC)?;
    let phentsize = elf_u16(image, 54).ok_or(-ENOEXEC)?;
    let phnum = elf_u16(image, 56).ok_or(-ENOEXEC)?;
    if (elf_type != 2 && elf_type != 3) // ET_EXEC or ET_DYN.
        || machine != 62 // EM_X86_64.
        || version != 1
        || ehsize != 64
        || phentsize != 56
        || phnum == 0
        || phnum > 16
    {
        return Err(-ENOEXEC);
    }
    let ph_end = phoff
        .checked_add(u64::from(phnum) * 56)
        .ok_or(-ENOEXEC)?;
    if phoff < 64 || ph_end > image.len() as u64 {
        return Err(-ENOEXEC);
    }
    let bias = if elf_type == 3 { USER_LOAD_BIAS } else { 0 };
    let entry = bias.checked_add(entry_raw).ok_or(-ENOEXEC)?;

    let mut segments = [ElfSegment {
        offset: 0,
        vaddr: 0,
        filesz: 0,
        memsz: 0,
        flags: 0,
    }; 16];
    let mut segment_count = 0usize;
    let mut entry_executable = false;
    for i in 0..phnum as usize {
        let at = phoff as usize + i * 56;
        let kind = elf_u32(image, at).ok_or(-ENOEXEC)?;
        if kind == 3 {
            return Err(-ENOEXEC); // PT_INTERP: no dynamic linker yet.
        }
        if kind != 1 {
            continue; // Only PT_LOAD is mapped.
        }
        let flags = elf_u32(image, at + 4).ok_or(-ENOEXEC)?;
        let offset = elf_u64(image, at + 8).ok_or(-ENOEXEC)?;
        let vaddr_raw = elf_u64(image, at + 16).ok_or(-ENOEXEC)?;
        let filesz = elf_u64(image, at + 32).ok_or(-ENOEXEC)?;
        let memsz = elf_u64(image, at + 40).ok_or(-ENOEXEC)?;
        let align = elf_u64(image, at + 48).ok_or(-ENOEXEC)?;
        let vaddr = bias.checked_add(vaddr_raw).ok_or(-ENOEXEC)?;
        if flags & !7 != 0
            || flags & 3 == 3 // W^X: never writable and executable.
            || filesz > memsz
            || memsz == 0
            || memsz > 16 * 4096
            || offset.checked_add(filesz).ok_or(-ENOEXEC)? > image.len() as u64
            || vaddr >= 0x0000_8000_0000_0000
            || vaddr.checked_add(memsz).ok_or(-ENOEXEC)?
                >= 0x0000_8000_0000_0000
            || (align > 1 && (!align.is_power_of_two() || vaddr % align != offset % align))
        {
            return Err(-ENOEXEC);
        }
        if flags & 1 != 0 && entry >= vaddr && entry < vaddr + memsz {
            entry_executable = true;
        }
        segments[segment_count] = ElfSegment {
            offset,
            vaddr,
            filesz,
            memsz,
            flags,
        };
        segment_count += 1;
    }
    if segment_count == 0 || !entry_executable {
        return Err(-ENOEXEC);
    }

    // SAFETY: the caller guarantees interrupts off and no running
    // user program; frames and tables come from the loader pools
    // and are written through their identity addresses.
    unsafe {
        reset_user_address_space();
        let nx = core::ptr::addr_of!(USER_NX_ENABLED).read_volatile();
        let mut text_va = 0u64;
        let mut data_va = 0u64;
        for segment in &segments[..segment_count] {
            if segment.flags & 1 != 0 && text_va == 0 {
                text_va = segment.vaddr;
            }
            if segment.flags & 2 != 0 && data_va == 0 {
                data_va = segment.vaddr;
            }
            let first_page = segment.vaddr & !0xFFF;
            let last_page = (segment.vaddr + segment.memsz - 1) & !0xFFF;
            let mut page = first_page;
            while page <= last_page {
                // Reuse the frame when an earlier segment already
                // mapped this page as a user page (shared page),
                // merging permissions under the same W^X rule.
                let existing = user_leaf(page).filter(|leaf| leaf & PAGE_USER != 0);
                let frame = match existing {
                    Some(leaf) => {
                        let merged_writable =
                            leaf & PAGE_WRITABLE != 0 || segment.flags & 2 != 0;
                        let merged_executable =
                            leaf & PAGE_NX == 0 || segment.flags & 1 != 0;
                        if merged_writable && merged_executable && nx {
                            return Err(-ENOEXEC);
                        }
                        (leaf & 0x000F_FFFF_FFFF_F000) as *mut u8
                    }
                    None => alloc_user_frame().ok_or(-ENOSPC)?,
                };
                // Copy the file bytes that fall on this page; the
                // rest of the frame is already zero, which is the
                // BSS tail Linux guarantees.
                let page_start = core::cmp::max(page, segment.vaddr);
                let file_end = segment.vaddr + segment.filesz;
                if page_start < file_end {
                    let copy_end = core::cmp::min(page + 4096, file_end);
                    let src = segment.offset + (page_start - segment.vaddr);
                    core::ptr::copy_nonoverlapping(
                        image.as_ptr().add(src as usize),
                        frame.add((page_start - page) as usize),
                        (copy_end - page_start) as usize,
                    );
                }
                let mut flags = 0u64;
                if segment.flags & 2 != 0
                    || existing.is_some_and(|leaf| leaf & PAGE_WRITABLE != 0)
                {
                    flags |= PAGE_WRITABLE;
                }
                if nx
                    && segment.flags & 1 == 0
                    && !existing.is_some_and(|leaf| leaf & PAGE_NX == 0)
                {
                    flags |= PAGE_NX;
                }
                map_user_page(page, frame as u64, flags)?;
                page += 4096;
            }
        }
        // Initial stack: one writable, non-executable page with an
        // unmapped guard page below it, holding the Linux layout
        // argc, argv[], NULL, envp[], NULL, auxv pairs, AT_NULL,
        // with the argument and environment strings at the top.
        let stack_frame = alloc_user_frame().ok_or(-ENOSPC)?;
        let mut stack_flags = PAGE_WRITABLE;
        if nx {
            stack_flags |= PAGE_NX;
        }
        map_user_page(USER_STACK_TOP - 4096, stack_frame as u64, stack_flags)?;
        // Copy the strings down from the top of the stack page.
        let mut cursor = USER_STACK_TOP;
        let mut env_addrs = [0u64; 8];
        let mut arg_addrs = [0u64; 8];
        if argv.len() > 8 || envp.len() > 8 {
            return Err(-E2BIG);
        }
        for (i, value) in envp.iter().enumerate().rev() {
            cursor = (cursor - (value.len() + 1) as u64) & !0xF;
            let at = stack_frame
                .add((cursor - (USER_STACK_TOP - 4096)) as usize);
            core::ptr::copy_nonoverlapping(value.as_ptr(), at, value.len());
            at.add(value.len()).write(0);
            env_addrs[i] = cursor;
        }
        for (i, value) in argv.iter().enumerate().rev() {
            cursor = (cursor - (value.len() + 1) as u64) & !0xF;
            let at = stack_frame
                .add((cursor - (USER_STACK_TOP - 4096)) as usize);
            core::ptr::copy_nonoverlapping(value.as_ptr(), at, value.len());
            at.add(value.len()).write(0);
            arg_addrs[i] = cursor;
        }
        // AT_PAGESZ, AT_ENTRY, AT_UID, AT_EUID, AT_GID, AT_EGID.
        let auxv: [u64; 14] = [
            6, 4096, 9, entry, 11, 0, 12, 0, 13, 0, 14, 0, 0, 0,
        ];
        let word_count = 1 + (argv.len() + 1) + (envp.len() + 1) + auxv.len();
        let stack_pointer = (cursor - (word_count as u64) * 8) & !0xF;
        let words = stack_frame
            .add((stack_pointer - (USER_STACK_TOP - 4096)) as usize)
            as *mut u64;
        let mut at = 0usize;
        words.add(at).write_unaligned(argv.len() as u64); // argc.
        at += 1;
        for addr in &arg_addrs[..argv.len()] {
            words.add(at).write_unaligned(*addr);
            at += 1;
        }
        words.add(at).write_unaligned(0); // argv NULL.
        at += 1;
        for addr in &env_addrs[..envp.len()] {
            words.add(at).write_unaligned(*addr);
            at += 1;
        }
        words.add(at).write_unaligned(0); // envp NULL.
        at += 1;
        for value in auxv.iter() {
            words.add(at).write_unaligned(*value);
            at += 1;
        }

        Ok(LoadedElf {
            entry,
            stack_pointer,
            text_va,
            data_va,
        })
    }
}

/// True when every page of `[ptr, ptr + len)` is a present user
/// page, writable too when the kernel is about to write there.
/// This is the check that turns a kernel pointer from user mode
/// into -EFAULT instead of a kernel memory access.
fn user_range_ok(ptr: u64, len: u64, writable: bool) -> bool {
    if len == 0 {
        return true;
    }
    if ptr >= 0x0000_8000_0000_0000 {
        return false;
    }
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    if end > 0x0000_8000_0000_0000 {
        return false;
    }
    let mut page = ptr & !0xFFF;
    while page < end {
        match user_leaf(page) {
            Some(leaf)
                if leaf & PAGE_USER != 0
                    && (!writable || leaf & PAGE_WRITABLE != 0) => {}
            _ => return false,
        }
        page += 4096;
    }
    true
}

/// Rust side of the syscall entry stub. Validates user pointers
/// against the user page tables, then runs the unit-020 dispatch.
/// The calling convention is System V explicitly: on the UEFI
/// target a plain extern "C" function would use the Microsoft
/// x64 convention and read its arguments from the wrong registers.
#[no_mangle]
extern "sysv64" fn ferrum_syscall_dispatch(
    number: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
) -> i64 {
    let args = [arg1, arg2, arg3, arg4, arg5, arg6];
    // Eventfd, timerfd and signalfd (unit-029, unit-030,
    // unit-031): a bad buffer is the core's -EFAULT to give
    // in Linux's order (after -EINVAL for a short count and
    // -EAGAIN for an empty counter, no expirations or no
    // pending signal, with the counter, expirations or
    // signal taken on a faulting read), so it is not
    // range-checked here.
    // SAFETY: single-threaded kernel; interrupt handlers
    // never touch the syscall state.
    let counter_io = (number == SYS_READ || number == SYS_WRITE)
        && {
            let state =
                unsafe { &*core::ptr::addr_of!(SYSCALL_STATE) };
            fd_is_eventfd(state, arg1) || fd_is_timerfd(state, arg1) || fd_is_signalfd(state, arg1)
        };
    let pointers_ok = match number {
        SYS_READ => counter_io || user_range_ok(arg2, arg3, true),
        SYS_WRITE => counter_io || user_range_ok(arg2, arg3, false),
        // Timerfd (unit-030): the new value is copied in
        // before anything else is checked, so only it is
        // range-checked here; the old value is copied out
        // after the timer is set and gettime checks its
        // descriptor before its buffer, as on Linux.
        SYS_TIMERFD_SETTIME => user_range_ok(arg3, 32, false),
        // Signalfd (unit-031): a wrong sigset size is the
        // dispatch's -EINVAL to give before the mask copy,
        // so only a correct size has its mask validated.
        SYS_SIGNALFD | SYS_SIGNALFD4 => {
            arg3 != 8 || user_range_ok(arg2, 8, false)
        }
        SYS_OPEN | SYS_CHDIR | SYS_MKDIR | SYS_RMDIR | SYS_UNLINK => {
            user_range_ok(arg1, 1, false)
        }
        SYS_STAT => user_range_ok(arg1, 1, false) && user_range_ok(arg2, 144, true),
        SYS_FSTAT => user_range_ok(arg2, 144, true),
        SYS_UNAME => user_range_ok(arg1, 6 * 65, true),
        SYS_GETCWD => user_range_ok(arg1, arg2.min(4096), true),
        SYS_GETDENTS64 => user_range_ok(arg2, arg3, true),
        SYS_CLOCK_GETTIME => user_range_ok(arg2, 16, true),
        SYS_PIPE | SYS_PIPE2 => user_range_ok(arg1, 8, true),
        // Readiness (unit-026): an over-large count is the
        // dispatch's -EINVAL to give, so only a count it would
        // accept has its array validated here.
        SYS_POLL => arg2 > MAX_POLL_FDS as u64 || user_range_ok(arg1, arg2 * 8, true),
        SYS_PPOLL => {
            (arg2 > MAX_POLL_FDS as u64 || user_range_ok(arg1, arg2 * 8, true))
                && (arg3 == 0 || user_range_ok(arg3, 16, true))
                && (arg4 == 0 || user_range_ok(arg4, 8, false))
        }
        SYS_SELECT | SYS_PSELECT6 => {
            if (arg1 as i64) < 0 || arg1 > FD_SETSIZE {
                true
            } else {
                let bytes = arg1.div_ceil(64) * 8;
                (arg2 == 0 || user_range_ok(arg2, bytes, true))
                    && (arg3 == 0 || user_range_ok(arg3, bytes, true))
                    && (arg4 == 0 || user_range_ok(arg4, bytes, true))
                    && (arg5 == 0 || user_range_ok(arg5, 16, true))
                    && (number == SYS_SELECT
                        || arg6 == 0
                        || user_range_ok(arg6, 16, false))
            }
        }
        // Epoll (unit-027): a null event is the dispatch's
        // -EFAULT to give in Linux's order, and a null result
        // array faults only when events are ready, so only a
        // non-null pointer is range-checked here.
        SYS_EPOLL_CTL => {
            (arg2 != EPOLL_CTL_ADD && arg2 != EPOLL_CTL_MOD)
                || arg4 == 0
                || user_range_ok(arg4, 12, false)
        }
        SYS_EPOLL_WAIT => {
            arg2 == 0
                || (arg3 as i32) <= 0
                || user_range_ok(
                    arg2,
                    arg3.min(MAX_EPOLL_ENTRIES as u64) * 12,
                    true,
                )
        }
        SYS_EPOLL_PWAIT => {
            (arg2 == 0
                || (arg3 as i32) <= 0
                || user_range_ok(
                    arg2,
                    arg3.min(MAX_EPOLL_ENTRIES as u64) * 12,
                    true,
                ))
                && (arg5 == 0 || user_range_ok(arg5, 8, false))
        }
        _ => true,
    };
    if !pointers_ok {
        return -EFAULT;
    }
    syscall(number, args)
}

/// Run a loaded program in ring 3 and report how it ended:
/// 1 = exit (code in ferrum_user_exit_code), 2 = page fault,
/// 3 = general protection fault, 4 = process syscall event
/// (unit-023, context in ferrum_saved_context).
///
/// # Safety
/// `loaded` must come from `load_elf`, interrupts off, and the
/// GDT/TSS/syscall setup from `setup_ring3` must be in place.
unsafe fn run_user_program(loaded: &LoadedElf) -> u64 {
    // A fresh process starts with a clean register file, as on
    // Linux; only RIP, RSP and RFLAGS (IF set) are set.
    let mut context = UserContext::empty();
    context.rip = loaded.entry;
    context.rsp = loaded.stack_pointer;
    context.rflags = 0x202;
    // SAFETY: the caller guarantees a loaded image and ring-3 setup.
    unsafe { run_user_context(&context) }
}

/// Enter ring 3 with a full saved context: a fresh program, a
/// fork child resuming at the fork return point, or a parent
/// resuming from a blocking wait (unit-023). RFLAGS is sanitised
/// the way Linux sanitises it on return to user mode: IF set,
/// IOPL and NT clear, reserved bit set.
///
/// # Safety
/// The context must name a mapped user RIP/RSP in the current
/// user address space, interrupts off, ring-3 setup in place.
unsafe fn run_user_context(context: &UserContext) -> u64 {
    // SAFETY: the caller guarantees a valid user context and
    // ring-3 setup. The user PML4 identity-maps the kernel
    // supervisor-only, so kernel code, stack and IDT keep working
    // across the CR3 switch; the launching context is saved for
    // the abort path, and CR3 is restored before returning.
    unsafe {
        let mut context = *context;
        context.rflags = (context.rflags & 0xCD5) | 0x202;
        (core::ptr::addr_of!(ferrum_user_result_kind) as *mut u64)
            .write_volatile(0);
        (core::ptr::addr_of!(ferrum_user_exit_code) as *mut u64)
            .write_volatile(0);
        (core::ptr::addr_of!(ferrum_user_fault_error) as *mut u64)
            .write_volatile(0);
        (core::ptr::addr_of!(ferrum_user_active) as *mut u8).write_volatile(1);
        let user_pml4 = core::ptr::addr_of!(USER_PML4.entries) as u64;
        asm!("mov cr3, {}", in(reg) user_pml4, options(nostack));
        let kind: u64;
        asm!(
            "push rbx",
            "push rbp",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "mov qword ptr [rip + ferrum_user_kernel_rsp], rsp",
            "lea rax, [rip + 2f]",
            "mov qword ptr [rip + ferrum_user_return_rip], rax",
            // User segment registers first, while rcx is scratch.
            "mov cx, {user_ss}",
            "mov ds, cx",
            "mov es, cx",
            "mov fs, cx",
            // iret frame: SS, RSP, RFLAGS, CS, RIP, read from the
            // context (UserContext layout, pointer in rdi).
            "push {user_ss}",
            "push qword ptr [rdi + 8]",
            "push qword ptr [rdi + 16]",
            "push {user_cs}",
            "push qword ptr [rdi + 0]",
            // Restore the general-purpose registers; rax and rdi
            // last, since rdi holds the context pointer.
            "mov rbx, qword ptr [rdi + 32]",
            "mov rcx, qword ptr [rdi + 40]",
            "mov rdx, qword ptr [rdi + 48]",
            "mov rsi, qword ptr [rdi + 56]",
            "mov rbp, qword ptr [rdi + 72]",
            "mov r8, qword ptr [rdi + 80]",
            "mov r9, qword ptr [rdi + 88]",
            "mov r10, qword ptr [rdi + 96]",
            "mov r11, qword ptr [rdi + 104]",
            "mov r12, qword ptr [rdi + 112]",
            "mov r13, qword ptr [rdi + 120]",
            "mov r14, qword ptr [rdi + 128]",
            "mov r15, qword ptr [rdi + 136]",
            "mov rax, qword ptr [rdi + 24]",
            "mov rdi, qword ptr [rdi + 64]",
            "iretq",
            // The abort path lands here with rax = result kind
            // and rsp restored to the pushes above.
            "2:",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop rbp",
            "pop rbx",
            inout("rdi") &context => _,
            user_ss = const USER_DATA_SELECTOR,
            user_cs = const USER_CODE_SELECTOR,
            out("rax") kind,
            out("rcx") _,
            out("rdx") _,
            out("rsi") _,
            out("r8") _,
            out("r9") _,
            out("r10") _,
            out("r11") _,
        );
        let kernel_pml4 = core::ptr::addr_of!(PML4.entries) as u64;
        asm!("mov cr3, {}", in(reg) kernel_pml4, options(nostack));
        kind
    }
}

/// Read one qword of user memory through its frame, for checks.
fn read_user_u64(va: u64) -> Option<u64> {
    let leaf = user_leaf(va)?;
    if leaf & PAGE_USER == 0 {
        return None;
    }
    let frame = (leaf & 0x000F_FFFF_FFFF_F000) as *const u8;
    // SAFETY: the leaf names a loader-owned frame, identity-mapped,
    // and the offset is inside that frame.
    unsafe {
        Some(
            frame
                .add((va & 0xFFF) as usize)
                .cast::<u64>()
                .read_unaligned(),
        )
    }
}

/// The hello program's machine code. Source, assembled and
/// verified on the host; it runs at 0x401000 with its data segment
/// at 0x402000 (message, counter at +0x40, BSS qword at +0x48):
/// check CPL is 3, argc is 1, argv[0] starts "he", the counter
/// starts at 41 and BSS at 0; increment the counter; write the
/// message; getpid must be 1; an unknown syscall must return
/// -ENOSYS; writing from a kernel address must return -EFAULT;
/// the counter must now be 42; exit(7). Each mismatch exits
/// with its own code (91 CPL, 92 argc, 93 argv, 94 counter,
/// 95 BSS, 96 write, 97 getpid, 98 ENOSYS, 99 EFAULT, 100 final
/// counter) so a failure names the broken check.
const HELLO_CODE: &[u8] = &[
    0x66, 0x8c, 0xc8, 0x83, 0xe0, 0x03, 0x83, 0xf8, 0x03, 0x0f, 0x85, 0xb4, 0x00, 0x00,
    0x00, 0x48, 0x83, 0x3c, 0x24, 0x01, 0x0f, 0x85, 0xb0, 0x00, 0x00, 0x00, 0x48, 0x8b,
    0x44, 0x24, 0x08, 0x80, 0x38, 0x68, 0x0f, 0x85, 0xa9, 0x00, 0x00, 0x00, 0x80, 0x78,
    0x01, 0x65, 0x0f, 0x85, 0x9f, 0x00, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x40, 0x20,
    0x40, 0x00, 0x29, 0x0f, 0x85, 0x97, 0x00, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x48,
    0x20, 0x40, 0x00, 0x00, 0x0f, 0x85, 0x8f, 0x00, 0x00, 0x00, 0x48, 0xff, 0x04, 0x25,
    0x40, 0x20, 0x40, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00,
    0xbe, 0x00, 0x20, 0x40, 0x00, 0xba, 0x22, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x22, 0x75, 0x72, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x01, 0x75, 0x6c, 0xb8, 0x0f, 0x27, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xda,
    0x75, 0x66, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x00,
    0x00, 0x10, 0x00, 0xba, 0x04, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf2,
    0x75, 0x51, 0x48, 0x83, 0x3c, 0x25, 0x40, 0x20, 0x40, 0x00, 0x2a, 0x75, 0x4d, 0xb8,
    0x3c, 0x00, 0x00, 0x00, 0xbf, 0x07, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0xbf,
    0x5b, 0x00, 0x00, 0x00, 0xeb, 0x3d, 0xbf, 0x5c, 0x00, 0x00, 0x00, 0xeb, 0x36, 0xbf,
    0x5d, 0x00, 0x00, 0x00, 0xeb, 0x2f, 0xbf, 0x5e, 0x00, 0x00, 0x00, 0xeb, 0x28, 0xbf,
    0x5f, 0x00, 0x00, 0x00, 0xeb, 0x21, 0xbf, 0x60, 0x00, 0x00, 0x00, 0xeb, 0x1a, 0xbf,
    0x61, 0x00, 0x00, 0x00, 0xeb, 0x13, 0xbf, 0x62, 0x00, 0x00, 0x00, 0xeb, 0x0c, 0xbf,
    0x63, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x64, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
];

/// Fault probe: write to its own read-only text page, then
/// exit(55) if the write somehow succeeds. It must not.
const FAULT_TEXT_CODE: &[u8] = &[
    0xc6, 0x04, 0x25, 0x00, 0x10, 0x40, 0x00, 0x90, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf,
    0x37, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
];

/// Fault probe: read a supervisor identity page, then exit(55).
const FAULT_KERNEL_CODE: &[u8] = &[
    0x48, 0x8b, 0x04, 0x25, 0x00, 0x00, 0x10, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf,
    0x37, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
];

/// Fault probe: a privileged instruction (cli) in ring 3, then
/// exit(55). It must raise #GP instead.
const FAULT_CLI_CODE: &[u8] = &[
    0xfa, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf, 0x37, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f,
    0x0b,
];

/// Build one embedded ELF64 image around `code`: an RX PT_LOAD at
/// base+0x1000 and an RW PT_LOAD at base+0x2000 holding the
/// message, the counter (41) and an 8-byte BSS tail. ET_EXEC uses
/// base 0x400000 in the headers; ET_DYN uses base 0 and relies on
/// the loader's load bias, landing at the same addresses.
fn build_elf_image(code: &[u8], dynamic: bool, image: &mut [u8]) {
    build_elf_image_layout(code, dynamic, image, 0x2000, 80);
}

/// The same image with the RW segment at `data_at` (file offset
/// and virtual offset) and `memsz` bytes: the unit-025 pipe
/// program is over one text page and needs a multi-page BSS
/// buffer, so its data segment sits a page later.
fn build_elf_image_layout(
    code: &[u8],
    dynamic: bool,
    image: &mut [u8],
    data_at: usize,
    memsz: u64,
) {
    for byte in image.iter_mut() {
        *byte = 0;
    }
    let base: u64 = if dynamic { 0 } else { USER_LOAD_BIAS };
    let put16 = |image: &mut [u8], at: usize, value: u16| {
        image[at..at + 2].copy_from_slice(&value.to_le_bytes());
    };
    let put32 = |image: &mut [u8], at: usize, value: u32| {
        image[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put64 = |image: &mut [u8], at: usize, value: u64| {
        image[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    image[0..4].copy_from_slice(b"\x7fELF");
    image[4] = 2; // ELFCLASS64.
    image[5] = 1; // Little-endian.
    image[6] = 1; // EV_CURRENT.
    put16(image, 16, if dynamic { 3 } else { 2 }); // ET_DYN / ET_EXEC.
    put16(image, 18, 62); // EM_X86_64.
    put32(image, 20, 1);
    put64(image, 24, base + 0x1000); // Entry.
    put64(image, 32, 64); // Program header offset.
    put16(image, 52, 64); // ELF header size.
    put16(image, 54, 56); // Program header size.
    put16(image, 56, 2); // Program header count.
    // PT_LOAD RX: the code.
    put32(image, 64, 1);
    put32(image, 68, 5); // PF_R | PF_X.
    put64(image, 72, 0x1000);
    put64(image, 80, base + 0x1000);
    put64(image, 88, base + 0x1000);
    put64(image, 96, code.len() as u64);
    put64(image, 104, code.len() as u64);
    put64(image, 112, 0x1000);
    // PT_LOAD RW: message, counter, BSS tail.
    put32(image, 120, 1);
    put32(image, 124, 6); // PF_R | PF_W.
    put64(image, 128, data_at as u64);
    put64(image, 136, base + data_at as u64);
    put64(image, 144, base + data_at as u64);
    put64(image, 152, 72); // filesz.
    put64(image, 160, memsz);
    put64(image, 168, 0x1000);
    image[0x1000..0x1000 + code.len()].copy_from_slice(code);
    let message = b"Hello from ring 3 ELF via syscall\n";
    image[data_at..data_at + message.len()].copy_from_slice(message);
    put64(image, data_at + 0x40, 41);
}

/// Unit-022 check: GDT/TSS/syscall setup, loader rejection of
/// malformed images, a ring-3 ELF hello with exact exit code,
/// page-permission and stack-layout verification, an ET_DYN load
/// at the bias, and the three isolation faults (write to RX text,
/// read a supervisor page, privileged instruction), each killing
/// the program while the kernel carries on.
fn elf_ring3_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    // SAFETY: interrupts are off and stay off in the kernel for
    // this check; the loader and runner contracts above hold, and
    // every image loaded is built by build_elf_image or a mutation
    // of one.
    unsafe {
        check!(setup_ring3(), "FerrumOS: ring3 setup failed\n");

        let mut image = alloc::vec![0u8; 0x3000];
        build_elf_image(HELLO_CODE, false, &mut image);

        // Malformed images are -ENOEXEC, exactly as on Linux.
        let mut mutated = image.clone();
        mutated[0] = 0;
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF bad magic accepted\n");
        mutated.clone_from(&image);
        mutated[18] = 0xB7; // EM_AARCH64.
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF wrong machine accepted\n");
        check!(load_elf(&image[..100]).err() == Some(-ENOEXEC),
            "FerrumOS: ELF truncated image accepted\n");
        mutated.clone_from(&image);
        mutated[24..32].copy_from_slice(&0x402000u64.to_le_bytes());
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF entry in data segment accepted\n");
        mutated.clone_from(&image);
        mutated[152..160].copy_from_slice(&0x1000u64.to_le_bytes());
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF filesz over memsz accepted\n");
        mutated.clone_from(&image);
        mutated[68..72].copy_from_slice(&7u32.to_le_bytes());
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF writable executable segment accepted\n");
        mutated.clone_from(&image);
        mutated[120..124].copy_from_slice(&3u32.to_le_bytes());
        check!(load_elf(&mutated).err() == Some(-ENOEXEC),
            "FerrumOS: ELF PT_INTERP accepted\n");
        serial_write("FerrumOS: ELF loader rejects invalid images OK\n");

        // Load the hello program and verify the address space and
        // initial stack before it runs.
        let loaded = match load_elf(&image) {
            Ok(loaded) => loaded,
            Err(_) => {
                serial_write("FerrumOS: ELF hello load failed\n");
                return false;
            }
        };
        check!(loaded.entry == 0x401000 && loaded.text_va == 0x401000
            && loaded.data_va == 0x402000,
            "FerrumOS: ELF loaded addresses mismatch\n");
        check!(read_user_u64(loaded.stack_pointer) == Some(1),
            "FerrumOS: ELF stack argc mismatch\n");
        check!(read_user_u64(loaded.stack_pointer + 8)
                == Some(USER_STACK_TOP - 16),
            "FerrumOS: ELF stack argv mismatch\n");
        check!(read_user_u64(loaded.stack_pointer + 16) == Some(0)
            && read_user_u64(loaded.stack_pointer + 24) == Some(0),
            "FerrumOS: ELF stack argv envp terminators mismatch\n");
        let nx = core::ptr::addr_of!(USER_NX_ENABLED).read_volatile();
        let text_leaf = user_leaf(0x401000).unwrap_or(0);
        let data_leaf = user_leaf(0x402000).unwrap_or(0);
        let stack_leaf = user_leaf(USER_STACK_TOP - 4096).unwrap_or(0);
        let kernel_leaf = user_leaf(0x10_0000).unwrap_or(0);
        check!(text_leaf & PAGE_USER != 0 && text_leaf & PAGE_WRITABLE == 0,
            "FerrumOS: ELF text page not user read-only\n");
        check!(data_leaf & PAGE_USER != 0 && data_leaf & PAGE_WRITABLE != 0,
            "FerrumOS: ELF data page not user writable\n");
        check!(stack_leaf & PAGE_USER != 0 && stack_leaf & PAGE_WRITABLE != 0,
            "FerrumOS: ELF stack page not user writable\n");
        check!(!nx || (text_leaf & PAGE_NX == 0
                && data_leaf & PAGE_NX != 0 && stack_leaf & PAGE_NX != 0),
            "FerrumOS: ELF NX permissions mismatch\n");
        check!(kernel_leaf & PAGE_PRESENT != 0 && kernel_leaf & PAGE_USER == 0,
            "FerrumOS: kernel page not supervisor-only\n");
        check!(user_leaf(USER_STACK_TOP - 8192).is_none(),
            "FerrumOS: ELF stack guard page mapped\n");
        serial_write("FerrumOS: ELF page permissions W^X OK\n");

        // Run it in ring 3. Its own checks (CPL, argc, argv, BSS,
        // write, getpid, -ENOSYS, -EFAULT) all gate exit code 7.
        let kind = run_user_program(&loaded);
        let exit_code =
            core::ptr::addr_of!(ferrum_user_exit_code).read_volatile();
        serial_write("FerrumOS: ELF ring3 hello kind ");
        serial_write_u64(kind);
        serial_write(" exit ");
        serial_write_u64(exit_code);
        serial_write(" error ");
        serial_write_u64(
            core::ptr::addr_of!(ferrum_user_fault_error).read_volatile());
        serial_write(" cr2 ");
        serial_write_u64(core::ptr::addr_of!(ferrum_fault_cr2).read_volatile());
        serial_write("\n");
        check!(kind == 1 && exit_code == 7,
            "FerrumOS: ELF ring3 hello exit mismatch\n");
        check!(read_user_u64(0x402040) == Some(42),
            "FerrumOS: ELF data counter mismatch after run\n");
        check!(read_user_u64(0x402048) == Some(0),
            "FerrumOS: ELF BSS not zero after run\n");
        serial_write("FerrumOS: ELF ring3 hello exit 7 OK\n");

        // The same program as ET_DYN loads at the bias and runs.
        build_elf_image(HELLO_CODE, true, &mut image);
        let loaded = match load_elf(&image) {
            Ok(loaded) => loaded,
            Err(_) => {
                serial_write("FerrumOS: ELF ET_DYN load failed\n");
                return false;
            }
        };
        check!(loaded.entry == 0x401000,
            "FerrumOS: ELF ET_DYN entry mismatch\n");
        let kind = run_user_program(&loaded);
        let exit_code =
            core::ptr::addr_of!(ferrum_user_exit_code).read_volatile();
        check!(kind == 1 && exit_code == 7,
            "FerrumOS: ELF ET_DYN run mismatch\n");
        serial_write("FerrumOS: ELF ET_DYN load bias OK\n");

        // Isolation: writing the RX text page faults with
        // present + write + user error bits, CR2 at the text page.
        build_elf_image(FAULT_TEXT_CODE, false, &mut image);
        let loaded = match load_elf(&image) {
            Ok(loaded) => loaded,
            Err(_) => return false,
        };
        let kind = run_user_program(&loaded);
        let error =
            core::ptr::addr_of!(ferrum_user_fault_error).read_volatile();
        let cr2 = core::ptr::addr_of!(ferrum_fault_cr2).read_volatile();
        check!(kind == 2 && cr2 == 0x401000 && error & 0x7 == 0x7,
            "FerrumOS: ring3 text write fault mismatch\n");
        serial_write("FerrumOS: ring3 write to RX text SIGSEGV OK\n");

        // Isolation: reading a supervisor page faults present +
        // user, no write bit.
        build_elf_image(FAULT_KERNEL_CODE, false, &mut image);
        let loaded = match load_elf(&image) {
            Ok(loaded) => loaded,
            Err(_) => return false,
        };
        let kind = run_user_program(&loaded);
        let error =
            core::ptr::addr_of!(ferrum_user_fault_error).read_volatile();
        let cr2 = core::ptr::addr_of!(ferrum_fault_cr2).read_volatile();
        check!(kind == 2 && cr2 == 0x10_0000 && error & 0x7 == 0x5,
            "FerrumOS: ring3 kernel read fault mismatch\n");
        serial_write("FerrumOS: ring3 read kernel page SIGSEGV OK\n");

        // Isolation: cli in ring 3 raises #GP, program killed.
        build_elf_image(FAULT_CLI_CODE, false, &mut image);
        let loaded = match load_elf(&image) {
            Ok(loaded) => loaded,
            Err(_) => return false,
        };
        let kind = run_user_program(&loaded);
        check!(kind == 3,
            "FerrumOS: ring3 privileged instruction not #GP\n");
        serial_write("FerrumOS: ring3 privileged instruction #GP OK\n");

        // The kernel is unharmed after killing three programs.
        let boxed = alloc::boxed::Box::new(0x0220_0220_0220_0220u64);
        check!(*boxed == 0x0220_0220_0220_0220
            && sys(SYS_GETPID, 0, 0, 0) == 1,
            "FerrumOS: kernel damaged after ring3 faults\n");
        drop(boxed);
        serial_write("FerrumOS: unit-022 verified\n");
        true
    }
}

/// The parent program's machine code (unit-023). Source assembled
/// and verified on the host; it runs at 0x401000 with the counter
/// at 0x402040: getpid must be 1; increment the counter to 42 and
/// fork - the child (pid 2, ppid 1) sees 42, increments its copy
/// to 43 and execve's /bin/child with argv {"child", "arg1"} and
/// envp {"FERRUM=1"}; the parent wait4's exit status 42<<8, its
/// counter still 42, then checks -ECHILD, failed execve of a
/// missing program (-ENOENT), a non-ELF (-ENOEXEC) and a kernel
/// pointer (-EFAULT) all returning to the intact caller; forks a
/// child that writes its RX text and wait4's signal status
/// SIGSEGV for pid 3; forks a child that exits 5 and checks
/// WNOHANG returning 0, a bad status pointer returning -EFAULT
/// without reaping, and the blocking wait reaping pid 4 with a
/// zeroed rusage. Each mismatch exits with its own code
/// (91-114), so a failure names the broken check.
const PARENT_CODE: &[u8] = &[
    0x48, 0x81, 0xec, 0x00, 0x01, 0x00, 0x00, 0x48, 0x89, 0xe3, 0x48, 0x8d, 0x05, 0x03,
    0x04, 0x00, 0x00, 0x48, 0x89, 0x83, 0xb0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x05, 0xfb,
    0x03, 0x00, 0x00, 0x48, 0x89, 0x83, 0xb8, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x83, 0xc0,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x05, 0xe7, 0x03, 0x00, 0x00,
    0x48, 0x89, 0x83, 0xd0, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x83, 0xd8, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x01, 0x0f, 0x85, 0xdf, 0x02, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x40, 0x20, 0x40,
    0x00, 0x29, 0x0f, 0x85, 0xda, 0x02, 0x00, 0x00, 0x48, 0xff, 0x04, 0x25, 0x40, 0x20,
    0x40, 0x00, 0x49, 0xc7, 0xc4, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x2c, 0x02, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x02, 0x0f, 0x85, 0xd5, 0x02, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x40, 0x20,
    0x40, 0x00, 0x2a, 0x0f, 0x85, 0xcd, 0x02, 0x00, 0x00, 0x48, 0xc7, 0xc7, 0xff, 0xff,
    0xff, 0xff, 0x48, 0x8d, 0x33, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x85, 0xb4, 0x02, 0x00, 0x00, 0x81,
    0x3b, 0x00, 0x2a, 0x00, 0x00, 0x0f, 0x85, 0xaf, 0x02, 0x00, 0x00, 0x48, 0x83, 0x3c,
    0x25, 0x40, 0x20, 0x40, 0x00, 0x2a, 0x0f, 0x85, 0xa7, 0x02, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0x43, 0x03, 0x00, 0x00, 0xba, 0x26, 0x00, 0x00, 0x00, 0xe8, 0x3e, 0x02, 0x00,
    0x00, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x33, 0x31, 0xd2, 0x45,
    0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf6, 0x0f,
    0x85, 0x7d, 0x02, 0x00, 0x00, 0x48, 0x8d, 0x3d, 0xe5, 0x02, 0x00, 0x00, 0x48, 0x8d,
    0xb3, 0xb0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x93, 0xd0, 0x00, 0x00, 0x00, 0xb8, 0x3b,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfe, 0x0f, 0x85, 0x5e, 0x02, 0x00,
    0x00, 0x48, 0x8d, 0x3d, 0xcc, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xb3, 0xb0, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x93, 0xd0, 0x00, 0x00, 0x00, 0xb8, 0x3b, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf8, 0x0f, 0x85, 0x3f, 0x02, 0x00, 0x00, 0x48, 0xc7, 0xc7,
    0x00, 0x10, 0x00, 0x00, 0x48, 0x8d, 0xb3, 0xb0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x93,
    0xd0, 0x00, 0x00, 0x00, 0xb8, 0x3b, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xf2, 0x0f, 0x85, 0x20, 0x02, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xc6, 0x02, 0x00, 0x00,
    0xba, 0x2d, 0x00, 0x00, 0x00, 0xe8, 0x9b, 0x01, 0x00, 0x00, 0x49, 0xc7, 0xc4, 0x02,
    0x00, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00,
    0x0f, 0x84, 0x67, 0x01, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x03, 0x0f, 0x85, 0xf4, 0x01,
    0x00, 0x00, 0x48, 0xc7, 0xc7, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x33, 0x31, 0xd2,
    0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x03,
    0x0f, 0x85, 0xdb, 0x01, 0x00, 0x00, 0x83, 0x3b, 0x0b, 0x0f, 0x85, 0xd9, 0x01, 0x00,
    0x00, 0x48, 0x8d, 0x35, 0x97, 0x02, 0x00, 0x00, 0xba, 0x28, 0x00, 0x00, 0x00, 0xe8,
    0x3f, 0x01, 0x00, 0x00, 0x49, 0xc7, 0xc4, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x1d, 0x01, 0x00, 0x00,
    0x48, 0x83, 0xf8, 0x04, 0x0f, 0x85, 0xad, 0x01, 0x00, 0x00, 0x48, 0xc7, 0xc7, 0xff,
    0xff, 0xff, 0xff, 0x48, 0x8d, 0x33, 0xba, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x91,
    0x01, 0x00, 0x00, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0xc7, 0xc6, 0x00,
    0x10, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf2, 0x0f, 0x85, 0x86, 0x01, 0x00, 0x00,
    0x48, 0xc7, 0x43, 0x10, 0xff, 0xff, 0xff, 0xff, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff,
    0xff, 0x48, 0x8d, 0x33, 0x31, 0xd2, 0x4c, 0x8d, 0x53, 0x10, 0xb8, 0x3d, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x04, 0x0f, 0x85, 0x48, 0x01, 0x00, 0x00, 0x81,
    0x3b, 0x00, 0x05, 0x00, 0x00, 0x0f, 0x85, 0x43, 0x01, 0x00, 0x00, 0x48, 0x83, 0x7b,
    0x10, 0x00, 0x0f, 0x85, 0x3f, 0x01, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x02, 0x02, 0x00,
    0x00, 0xba, 0x28, 0x00, 0x00, 0x00, 0xe8, 0x82, 0x00, 0x00, 0x00, 0x31, 0xff, 0xb8,
    0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x85, 0x87, 0x00, 0x00, 0x00, 0xb8, 0x6e, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x80, 0x00, 0x00, 0x00,
    0x48, 0x83, 0x3c, 0x25, 0x40, 0x20, 0x40, 0x00, 0x2a, 0x75, 0x7f, 0x48, 0xff, 0x04,
    0x25, 0x40, 0x20, 0x40, 0x00, 0x48, 0x8d, 0x3d, 0xfe, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0xb3, 0xb0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x93, 0xd0, 0x00, 0x00, 0x00, 0xb8, 0x3b,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x60, 0x00, 0x00, 0x00, 0xe9, 0xd6, 0x00, 0x00,
    0x00, 0xc6, 0x04, 0x25, 0x00, 0x10, 0x40, 0x00, 0x90, 0xbf, 0x37, 0x00, 0x00, 0x00,
    0xe9, 0xc4, 0x00, 0x00, 0x00, 0xbf, 0x05, 0x00, 0x00, 0x00, 0xe9, 0xba, 0x00, 0x00,
    0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3,
    0xbf, 0x5b, 0x00, 0x00, 0x00, 0xe9, 0xa3, 0x00, 0x00, 0x00, 0xbf, 0x5c, 0x00, 0x00,
    0x00, 0xe9, 0x99, 0x00, 0x00, 0x00, 0xbf, 0x5d, 0x00, 0x00, 0x00, 0xe9, 0x8f, 0x00,
    0x00, 0x00, 0xbf, 0x5e, 0x00, 0x00, 0x00, 0xe9, 0x85, 0x00, 0x00, 0x00, 0xbf, 0x5f,
    0x00, 0x00, 0x00, 0xeb, 0x7e, 0xbf, 0x61, 0x00, 0x00, 0x00, 0xeb, 0x77, 0xbf, 0x62,
    0x00, 0x00, 0x00, 0xeb, 0x70, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xeb, 0x69, 0xbf, 0x64,
    0x00, 0x00, 0x00, 0xeb, 0x62, 0xbf, 0x65, 0x00, 0x00, 0x00, 0xeb, 0x5b, 0xbf, 0x66,
    0x00, 0x00, 0x00, 0xeb, 0x54, 0xbf, 0x67, 0x00, 0x00, 0x00, 0xeb, 0x4d, 0xbf, 0x68,
    0x00, 0x00, 0x00, 0xeb, 0x46, 0xbf, 0x69, 0x00, 0x00, 0x00, 0xeb, 0x3f, 0xbf, 0x6a,
    0x00, 0x00, 0x00, 0xeb, 0x38, 0xbf, 0x6b, 0x00, 0x00, 0x00, 0xeb, 0x31, 0xbf, 0x6c,
    0x00, 0x00, 0x00, 0xeb, 0x2a, 0xbf, 0x6d, 0x00, 0x00, 0x00, 0xeb, 0x23, 0xbf, 0x6e,
    0x00, 0x00, 0x00, 0xeb, 0x1c, 0xbf, 0x6f, 0x00, 0x00, 0x00, 0xeb, 0x15, 0xbf, 0x70,
    0x00, 0x00, 0x00, 0xeb, 0x0e, 0xbf, 0x71, 0x00, 0x00, 0x00, 0xeb, 0x07, 0xbf, 0x72,
    0x00, 0x00, 0x00, 0xeb, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
    0x2f, 0x62, 0x69, 0x6e, 0x2f, 0x63, 0x68, 0x69, 0x6c, 0x64, 0x00, 0x2f, 0x62, 0x69,
    0x6e, 0x2f, 0x6d, 0x69, 0x73, 0x73, 0x69, 0x6e, 0x67, 0x00, 0x2f, 0x62, 0x69, 0x6e,
    0x2f, 0x62, 0x61, 0x64, 0x65, 0x6c, 0x66, 0x00, 0x63, 0x68, 0x69, 0x6c, 0x64, 0x00,
    0x61, 0x72, 0x67, 0x31, 0x00, 0x46, 0x45, 0x52, 0x52, 0x55, 0x4d, 0x3d, 0x31, 0x00,
    0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x66, 0x6f, 0x72, 0x6b,
    0x20, 0x65, 0x78, 0x65, 0x63, 0x76, 0x65, 0x20, 0x77, 0x61, 0x69, 0x74, 0x20, 0x65,
    0x78, 0x69, 0x74, 0x20, 0x34, 0x32, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72, 0x72,
    0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x65, 0x78, 0x65, 0x63, 0x76, 0x65, 0x20, 0x66,
    0x61, 0x69, 0x6c, 0x75, 0x72, 0x65, 0x20, 0x70, 0x72, 0x65, 0x73, 0x65, 0x72, 0x76,
    0x65, 0x73, 0x20, 0x63, 0x61, 0x6c, 0x6c, 0x65, 0x72, 0x20, 0x4f, 0x4b, 0x0a, 0x46,
    0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x77, 0x61, 0x69, 0x74, 0x20,
    0x73, 0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20, 0x73, 0x74, 0x61, 0x74, 0x75, 0x73, 0x20,
    0x53, 0x49, 0x47, 0x53, 0x45, 0x47, 0x56, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72,
    0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x77, 0x61, 0x69, 0x74, 0x20, 0x57, 0x4e,
    0x4f, 0x48, 0x41, 0x4e, 0x47, 0x20, 0x45, 0x43, 0x48, 0x49, 0x4c, 0x44, 0x20, 0x72,
    0x75, 0x73, 0x61, 0x67, 0x65, 0x20, 0x4f, 0x4b, 0x0a,
];

/// The /bin/child program's machine code (unit-023), the execve
/// target: argc 2, argv {"child", "arg1"}, envp {"FERRUM=1"},
/// pid still 2 and ppid 1 across execve, the fresh image's
/// counter back at 41; writes its hello and exits 42. Mismatches
/// exit 80-89.
const CHILD_CODE: &[u8] = &[
    0x48, 0x83, 0x3c, 0x24, 0x02, 0x0f, 0x85, 0xf2, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x44,
    0x24, 0x08, 0x80, 0x38, 0x63, 0x0f, 0x85, 0xeb, 0x00, 0x00, 0x00, 0x80, 0x78, 0x01,
    0x68, 0x0f, 0x85, 0xe1, 0x00, 0x00, 0x00, 0x80, 0x78, 0x02, 0x69, 0x0f, 0x85, 0xd7,
    0x00, 0x00, 0x00, 0x80, 0x78, 0x03, 0x6c, 0x0f, 0x85, 0xcd, 0x00, 0x00, 0x00, 0x80,
    0x78, 0x04, 0x64, 0x0f, 0x85, 0xc3, 0x00, 0x00, 0x00, 0x80, 0x78, 0x05, 0x00, 0x0f,
    0x85, 0xb9, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x10, 0x80, 0x38, 0x61, 0x0f,
    0x85, 0xb2, 0x00, 0x00, 0x00, 0x80, 0x78, 0x01, 0x72, 0x0f, 0x85, 0xa8, 0x00, 0x00,
    0x00, 0x80, 0x78, 0x02, 0x67, 0x0f, 0x85, 0x9e, 0x00, 0x00, 0x00, 0x80, 0x78, 0x03,
    0x31, 0x0f, 0x85, 0x94, 0x00, 0x00, 0x00, 0x80, 0x78, 0x04, 0x00, 0x0f, 0x85, 0x8a,
    0x00, 0x00, 0x00, 0x48, 0x83, 0x7c, 0x24, 0x18, 0x00, 0x0f, 0x85, 0xaf, 0x00, 0x00,
    0x00, 0x48, 0x8b, 0x44, 0x24, 0x20, 0x80, 0x38, 0x46, 0x75, 0x7b, 0x80, 0x78, 0x06,
    0x3d, 0x75, 0x75, 0x80, 0x78, 0x07, 0x31, 0x75, 0x6f, 0x80, 0x78, 0x08, 0x00, 0x75,
    0x69, 0x48, 0x83, 0x7c, 0x24, 0x28, 0x00, 0x75, 0x68, 0xb8, 0x27, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x02, 0x75, 0x62, 0xb8, 0x6e, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x01, 0x75, 0x5c, 0x48, 0x83, 0x3c, 0x25, 0x40, 0x20, 0x40,
    0x00, 0x29, 0x75, 0x58, 0x48, 0x8d, 0x35, 0x6f, 0x00, 0x00, 0x00, 0xba, 0x18, 0x00,
    0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x3d, 0x18, 0x00, 0x00, 0x00, 0x75, 0x3f, 0xbf, 0x2a, 0x00, 0x00, 0x00, 0xeb,
    0x46, 0xbf, 0x50, 0x00, 0x00, 0x00, 0xeb, 0x3f, 0xbf, 0x51, 0x00, 0x00, 0x00, 0xeb,
    0x38, 0xbf, 0x52, 0x00, 0x00, 0x00, 0xeb, 0x31, 0xbf, 0x53, 0x00, 0x00, 0x00, 0xeb,
    0x2a, 0xbf, 0x54, 0x00, 0x00, 0x00, 0xeb, 0x23, 0xbf, 0x55, 0x00, 0x00, 0x00, 0xeb,
    0x1c, 0xbf, 0x56, 0x00, 0x00, 0x00, 0xeb, 0x15, 0xbf, 0x57, 0x00, 0x00, 0x00, 0xeb,
    0x0e, 0xbf, 0x58, 0x00, 0x00, 0x00, 0xeb, 0x07, 0xbf, 0x59, 0x00, 0x00, 0x00, 0xeb,
    0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x48, 0x65, 0x6c, 0x6c,
    0x6f, 0x20, 0x66, 0x72, 0x6f, 0x6d, 0x20, 0x65, 0x78, 0x65, 0x63, 0x76, 0x65, 0x20,
    0x63, 0x68, 0x69, 0x6c, 0x64, 0x0a,
];

/// The signal program's machine code (unit-024). Source
/// assembled and verified on the host; it runs as pid 1 with
/// counters at 0x402100: installs SIGUSR1/SIGCHLD/SIGSEGV
/// handlers with a restorer, checks SIGKILL/SIGSTOP cannot be
/// caught or blocked, a blocked SIGUSR1 stays pending until
/// unblocked and then runs the handler before rt_sigprocmask
/// returns, kill existence and -ESRCH/-EINVAL, SIG_IGN; forks
/// a pausing child killed by SIGUSR1 (pause -EINTR, SIGCHLD
/// handler after the reap), a child that signals the parent
/// (wait4 -EINTR) and stops itself (WUNTRACED status), is
/// continued (WCONTINUED status) and terminated (SIGTERM
/// status); forks a child that execve's /bin/sigchild; a child
/// whose RX-text write is delivered to the SIGSEGV handler
/// (exit 77); a child that SIGKILLs itself; tkill/tgkill; and
/// a pausing child reached by a process-group kill. Each
/// mismatch exits with its own code (120-163).
const SIGNAL_CODE: &[u8] = &[
    0x48, 0x81, 0xec, 0x00, 0x01, 0x00, 0x00, 0x48, 0x89, 0xe3, 0xbf, 0x0a, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x35, 0xcb, 0x06, 0x00, 0x00, 0xe8, 0xff, 0x06, 0x00, 0x00, 0x48,
    0x83, 0xf8, 0x00, 0x0f, 0x85, 0x79, 0x07, 0x00, 0x00, 0xbf, 0x11, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x35, 0xc1, 0x06, 0x00, 0x00, 0xe8, 0xe4, 0x06, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x00, 0x0f, 0x85, 0x68, 0x07, 0x00, 0x00, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0x48,
    0x8d, 0x35, 0xaf, 0x06, 0x00, 0x00, 0xe8, 0xc9, 0x06, 0x00, 0x00, 0x48, 0x83, 0xf8,
    0x00, 0x0f, 0x85, 0x57, 0x07, 0x00, 0x00, 0xbf, 0x09, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0x7a, 0x06, 0x00, 0x00, 0xe8, 0xae, 0x06, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xea,
    0x0f, 0x85, 0x46, 0x07, 0x00, 0x00, 0xbf, 0x13, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35,
    0x5f, 0x06, 0x00, 0x00, 0xe8, 0x93, 0x06, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xea, 0x0f,
    0x85, 0x35, 0x07, 0x00, 0x00, 0xbf, 0x20, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x44,
    0x06, 0x00, 0x00, 0xe8, 0x78, 0x06, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85,
    0x24, 0x07, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x31, 0xf6, 0x31, 0xd2, 0x49,
    0xc7, 0xc2, 0x07, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0xea, 0x0f, 0x85, 0x0d, 0x07, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00,
    0x31, 0xf6, 0x48, 0x8d, 0x53, 0x60, 0x49, 0xc7, 0xc2, 0x08, 0x00, 0x00, 0x00, 0xb8,
    0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0xf4, 0x06,
    0x00, 0x00, 0x48, 0x8d, 0x05, 0xea, 0x05, 0x00, 0x00, 0x48, 0x39, 0x43, 0x60, 0x0f,
    0x85, 0xe3, 0x06, 0x00, 0x00, 0x48, 0xf7, 0x43, 0x68, 0x00, 0x00, 0x00, 0x04, 0x0f,
    0x84, 0xdf, 0x06, 0x00, 0x00, 0x48, 0xc7, 0x83, 0x80, 0x00, 0x00, 0x00, 0x00, 0x02,
    0x00, 0x00, 0xbf, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb3, 0x80, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x93, 0x88, 0x00, 0x00, 0x00, 0xe8, 0x1c, 0x06, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x00, 0x0f, 0x85, 0xbc, 0x06, 0x00, 0x00, 0x48, 0x83, 0xbb, 0x88, 0x00, 0x00,
    0x00, 0x00, 0x0f, 0x85, 0xb8, 0x06, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe,
    0x0a, 0x00, 0x00, 0x00, 0xe8, 0x04, 0x06, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f,
    0x85, 0xa9, 0x06, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x00, 0x21, 0x40, 0x00, 0x00,
    0x0f, 0x85, 0x9a, 0x06, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb3,
    0x80, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0xc9, 0x05, 0x00, 0x00, 0x48, 0x83, 0xf8,
    0x00, 0x0f, 0x85, 0x87, 0x06, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x00, 0x21, 0x40,
    0x00, 0x01, 0x0f, 0x85, 0x78, 0x06, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x20, 0x21,
    0x40, 0x00, 0x0a, 0x0f, 0x85, 0x73, 0x06, 0x00, 0x00, 0x48, 0xc7, 0x83, 0x80, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x04, 0x00, 0xbf, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb3,
    0x80, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0x83, 0x05, 0x00, 0x00, 0x48, 0x83, 0xf8,
    0x00, 0x0f, 0x85, 0x55, 0x06, 0x00, 0x00, 0xbf, 0x00, 0x00, 0x00, 0x00, 0x31, 0xf6,
    0x48, 0x8d, 0x93, 0x88, 0x00, 0x00, 0x00, 0xe8, 0x66, 0x05, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x00, 0x0f, 0x85, 0x38, 0x06, 0x00, 0x00, 0x48, 0xf7, 0x83, 0x88, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x04, 0x00, 0x0f, 0x85, 0x27, 0x06, 0x00, 0x00, 0xbf, 0x0f, 0x27,
    0x00, 0x00, 0x31, 0xf6, 0xe8, 0x4e, 0x05, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xfd, 0x0f,
    0x85, 0x1b, 0x06, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x38,
    0x05, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x0f, 0x06, 0x00, 0x00, 0xbf,
    0x01, 0x00, 0x00, 0x00, 0xbe, 0x63, 0x00, 0x00, 0x00, 0xe8, 0x1f, 0x05, 0x00, 0x00,
    0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85, 0x00, 0x06, 0x00, 0x00, 0xbf, 0x0c, 0x00, 0x00,
    0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xe8, 0xc3, 0x04, 0x00, 0x00, 0x48, 0x83, 0xf8,
    0x00, 0x0f, 0x85, 0xf1, 0x05, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x0c,
    0x00, 0x00, 0x00, 0xe8, 0xed, 0x04, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85,
    0xd8, 0x05, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x00, 0x21, 0x40, 0x00, 0x01, 0x0f,
    0x85, 0xc9, 0x05, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xad, 0x06, 0x00, 0x00, 0xba, 0x28,
    0x00, 0x00, 0x00, 0xe8, 0xed, 0x04, 0x00, 0x00, 0xe8, 0xce, 0x04, 0x00, 0x00, 0x48,
    0x83, 0xf8, 0x00, 0x0f, 0x84, 0x6c, 0x03, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x02, 0x0f,
    0x85, 0xa9, 0x05, 0x00, 0x00, 0xe8, 0xad, 0x04, 0x00, 0x00, 0xbf, 0x02, 0x00, 0x00,
    0x00, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xe8, 0x96, 0x04, 0x00, 0x00, 0x48, 0x83, 0xf8,
    0x00, 0x0f, 0x85, 0x95, 0x05, 0x00, 0x00, 0xbf, 0x02, 0x00, 0x00, 0x00, 0x31, 0xf6,
    0xe8, 0x98, 0x04, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x85, 0x7f, 0x05, 0x00,
    0x00, 0x81, 0x3c, 0x25, 0x30, 0x21, 0x40, 0x00, 0x00, 0x21, 0x00, 0x00, 0x0f, 0x85,
    0x78, 0x05, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x10, 0x21, 0x40, 0x00, 0x01, 0x0f,
    0x82, 0x73, 0x05, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x57, 0x06, 0x00, 0x00, 0xba, 0x22,
    0x00, 0x00, 0x00, 0xe8, 0x6f, 0x04, 0x00, 0x00, 0xe8, 0x50, 0x04, 0x00, 0x00, 0x48,
    0x83, 0xf8, 0x00, 0x0f, 0x84, 0x0d, 0x03, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x03, 0x0f,
    0x85, 0x53, 0x05, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x38,
    0x04, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xfc, 0x0f, 0x85, 0x3d, 0x05, 0x00, 0x00, 0x48,
    0x83, 0x3c, 0x25, 0x00, 0x21, 0x40, 0x00, 0x02, 0x0f, 0x85, 0x38, 0x05, 0x00, 0x00,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x02, 0x00, 0x00, 0x00, 0xe8, 0x10, 0x04, 0x00,
    0x00, 0x48, 0x83, 0xf8, 0x03, 0x0f, 0x85, 0x29, 0x05, 0x00, 0x00, 0x81, 0x3c, 0x25,
    0x30, 0x21, 0x40, 0x00, 0x7f, 0x13, 0x00, 0x00, 0x0f, 0x85, 0x1f, 0x05, 0x00, 0x00,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x12, 0x00, 0x00, 0x00, 0xe8, 0xce, 0x03, 0x00,
    0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x0d, 0x05, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xbe, 0x08, 0x00, 0x00, 0x00, 0xe8, 0xcd, 0x03, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x03, 0x0f, 0x85, 0xf4, 0x04, 0x00, 0x00, 0x81, 0x3c, 0x25, 0x30, 0x21, 0x40,
    0x00, 0xff, 0xff, 0x00, 0x00, 0x0f, 0x85, 0xea, 0x04, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xbe, 0x0f, 0x00, 0x00, 0x00, 0xe8, 0x8b, 0x03, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x00, 0x0f, 0x85, 0xd8, 0x04, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x31,
    0xf6, 0xe8, 0x8d, 0x03, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x03, 0x0f, 0x85, 0xc2, 0x04,
    0x00, 0x00, 0x83, 0x3c, 0x25, 0x30, 0x21, 0x40, 0x00, 0x0f, 0x0f, 0x85, 0xbb, 0x04,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x80, 0x05, 0x00, 0x00, 0xba, 0x32, 0x00, 0x00, 0x00,
    0xe8, 0x76, 0x03, 0x00, 0x00, 0x48, 0xc7, 0x83, 0x80, 0x00, 0x00, 0x00, 0x00, 0x40,
    0x00, 0x00, 0xbf, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb3, 0x80, 0x00, 0x00, 0x00,
    0x31, 0xd2, 0xe8, 0x1f, 0x03, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x89,
    0x04, 0x00, 0x00, 0xe8, 0x2f, 0x03, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84,
    0x18, 0x02, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x04, 0x0f, 0x85, 0x70, 0x04, 0x00, 0x00,
    0xbf, 0x04, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x17, 0x03, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x04, 0x0f, 0x85, 0x5a, 0x04, 0x00, 0x00, 0x81, 0x3c, 0x25, 0x30, 0x21, 0x40,
    0x00, 0x00, 0x2c, 0x00, 0x00, 0x0f, 0x85, 0x50, 0x04, 0x00, 0x00, 0xbf, 0x01, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0xb3, 0x80, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0xc2, 0x02,
    0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x33, 0x04, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0x1c, 0x05, 0x00, 0x00, 0xba, 0x2a, 0x00, 0x00, 0x00, 0xe8, 0xe0, 0x02, 0x00,
    0x00, 0xe8, 0xc1, 0x02, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xf8, 0x01,
    0x00, 0x00, 0x48, 0x83, 0xf8, 0x05, 0x0f, 0x85, 0x10, 0x04, 0x00, 0x00, 0xbf, 0x05,
    0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0xa9, 0x02, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x05,
    0x0f, 0x85, 0xfa, 0x03, 0x00, 0x00, 0x81, 0x3c, 0x25, 0x30, 0x21, 0x40, 0x00, 0x00,
    0x4d, 0x00, 0x00, 0x0f, 0x85, 0xf0, 0x03, 0x00, 0x00, 0xe8, 0x81, 0x02, 0x00, 0x00,
    0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xce, 0x01, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x06,
    0x0f, 0x85, 0xde, 0x03, 0x00, 0x00, 0xbf, 0x06, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8,
    0x69, 0x02, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x06, 0x0f, 0x85, 0xc8, 0x03, 0x00, 0x00,
    0x83, 0x3c, 0x25, 0x30, 0x21, 0x40, 0x00, 0x09, 0x0f, 0x85, 0xc1, 0x03, 0x00, 0x00,
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x0c, 0x00, 0x00, 0x00, 0xb8, 0xc8, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0xad, 0x03, 0x00, 0x00, 0xbf,
    0xe7, 0x03, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0xea, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfd, 0x0f, 0x85, 0x97, 0x03, 0x00, 0x00,
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0xea,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x81, 0x03, 0x00,
    0x00, 0xe8, 0xef, 0x01, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x8d, 0x00,
    0x00, 0x00, 0x48, 0x83, 0xf8, 0x07, 0x0f, 0x85, 0x6f, 0x03, 0x00, 0x00, 0xe8, 0xce,
    0x01, 0x00, 0x00, 0x31, 0xff, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xe8, 0xba, 0x01, 0x00,
    0x00, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x54, 0x03, 0x00, 0x00, 0x48, 0x83, 0x3c,
    0x25, 0x00, 0x21, 0x40, 0x00, 0x03, 0x0f, 0x85, 0x45, 0x03, 0x00, 0x00, 0xbf, 0x07,
    0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0xad, 0x01, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x07,
    0x0f, 0x85, 0x36, 0x03, 0x00, 0x00, 0x81, 0x3c, 0x25, 0x30, 0x21, 0x40, 0x00, 0x00,
    0x21, 0x00, 0x00, 0x0f, 0x85, 0x2c, 0x03, 0x00, 0x00, 0xbf, 0xff, 0xff, 0xff, 0xff,
    0x31, 0xf6, 0xe8, 0x86, 0x01, 0x00, 0x00, 0x48, 0x83, 0xf8, 0xf6, 0x0f, 0x85, 0x1d,
    0x03, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xe3, 0x03, 0x00, 0x00, 0xba, 0x2a, 0x00, 0x00,
    0x00, 0xe8, 0x7d, 0x01, 0x00, 0x00, 0x31, 0xff, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x0f, 0x0b, 0xb8, 0x22, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfc,
    0x0f, 0x85, 0x6e, 0x01, 0x00, 0x00, 0xbf, 0x21, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x0a, 0x00,
    0x00, 0x00, 0xe8, 0x1a, 0x01, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x13,
    0x00, 0x00, 0x00, 0xe8, 0x0b, 0x01, 0x00, 0x00, 0xbf, 0x23, 0x00, 0x00, 0x00, 0xb8,
    0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x48, 0x8d, 0x05, 0xcd, 0x02, 0x00,
    0x00, 0x48, 0x89, 0x83, 0xa0, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x83, 0xa8, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x83, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x3d, 0x9b, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xb3, 0xa0, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x93, 0xb0, 0x00, 0x00, 0x00, 0xb8, 0x3b, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0xbf, 0x24, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x0f, 0x0b, 0xc6, 0x04, 0x25, 0x00, 0x10, 0x40, 0x00, 0x90, 0xbf, 0x25, 0x00, 0x00,
    0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0xbf, 0x06, 0x00, 0x00,
    0x00, 0xbe, 0x09, 0x00, 0x00, 0x00, 0xe8, 0x8a, 0x00, 0x00, 0x00, 0xbf, 0x26, 0x00,
    0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x48, 0xff, 0x04,
    0x25, 0x00, 0x21, 0x40, 0x00, 0x48, 0x89, 0x3c, 0x25, 0x20, 0x21, 0x40, 0x00, 0xc3,
    0x48, 0xff, 0x04, 0x25, 0x10, 0x21, 0x40, 0x00, 0xc3, 0x48, 0xff, 0x04, 0x25, 0x18,
    0x21, 0x40, 0x00, 0xbf, 0x4d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x0f, 0x0b, 0xb8, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x48, 0x89,
    0x73, 0x40, 0x48, 0xc7, 0x43, 0x48, 0x00, 0x00, 0x00, 0x04, 0x48, 0x8d, 0x05, 0xe4,
    0xff, 0xff, 0xff, 0x48, 0x89, 0x43, 0x50, 0x48, 0xc7, 0x43, 0x58, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x73, 0x40, 0x31, 0xd2, 0x49, 0xc7, 0xc2, 0x08, 0x00, 0x00, 0x00,
    0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0x49, 0xc7, 0xc2, 0x08, 0x00, 0x00,
    0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0xb8, 0x3e, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0xc3, 0xb8, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0xc3, 0x89, 0xf2, 0xbe, 0x30, 0x21, 0x40, 0x00, 0x45, 0x31,
    0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0xbf, 0x01, 0x00, 0x00, 0x00,
    0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0xbf, 0x22, 0x00, 0x00, 0x00, 0xe9,
    0x7f, 0x01, 0x00, 0x00, 0xbf, 0x78, 0x00, 0x00, 0x00, 0xe9, 0x75, 0x01, 0x00, 0x00,
    0xbf, 0x79, 0x00, 0x00, 0x00, 0xe9, 0x6b, 0x01, 0x00, 0x00, 0xbf, 0x7a, 0x00, 0x00,
    0x00, 0xe9, 0x61, 0x01, 0x00, 0x00, 0xbf, 0x7b, 0x00, 0x00, 0x00, 0xe9, 0x57, 0x01,
    0x00, 0x00, 0xbf, 0x7c, 0x00, 0x00, 0x00, 0xe9, 0x4d, 0x01, 0x00, 0x00, 0xbf, 0x7d,
    0x00, 0x00, 0x00, 0xe9, 0x43, 0x01, 0x00, 0x00, 0xbf, 0x7e, 0x00, 0x00, 0x00, 0xe9,
    0x39, 0x01, 0x00, 0x00, 0xbf, 0x7f, 0x00, 0x00, 0x00, 0xe9, 0x2f, 0x01, 0x00, 0x00,
    0xbf, 0x80, 0x00, 0x00, 0x00, 0xe9, 0x25, 0x01, 0x00, 0x00, 0xbf, 0x81, 0x00, 0x00,
    0x00, 0xe9, 0x1b, 0x01, 0x00, 0x00, 0xbf, 0x82, 0x00, 0x00, 0x00, 0xe9, 0x11, 0x01,
    0x00, 0x00, 0xbf, 0x83, 0x00, 0x00, 0x00, 0xe9, 0x07, 0x01, 0x00, 0x00, 0xbf, 0x84,
    0x00, 0x00, 0x00, 0xe9, 0xfd, 0x00, 0x00, 0x00, 0xbf, 0x85, 0x00, 0x00, 0x00, 0xe9,
    0xf3, 0x00, 0x00, 0x00, 0xbf, 0x86, 0x00, 0x00, 0x00, 0xe9, 0xe9, 0x00, 0x00, 0x00,
    0xbf, 0x87, 0x00, 0x00, 0x00, 0xe9, 0xdf, 0x00, 0x00, 0x00, 0xbf, 0x88, 0x00, 0x00,
    0x00, 0xe9, 0xd5, 0x00, 0x00, 0x00, 0xbf, 0x89, 0x00, 0x00, 0x00, 0xe9, 0xcb, 0x00,
    0x00, 0x00, 0xbf, 0x8a, 0x00, 0x00, 0x00, 0xe9, 0xc1, 0x00, 0x00, 0x00, 0xbf, 0x8b,
    0x00, 0x00, 0x00, 0xe9, 0xb7, 0x00, 0x00, 0x00, 0xbf, 0x8c, 0x00, 0x00, 0x00, 0xe9,
    0xad, 0x00, 0x00, 0x00, 0xbf, 0x8d, 0x00, 0x00, 0x00, 0xe9, 0xa3, 0x00, 0x00, 0x00,
    0xbf, 0x8e, 0x00, 0x00, 0x00, 0xe9, 0x99, 0x00, 0x00, 0x00, 0xbf, 0x8f, 0x00, 0x00,
    0x00, 0xe9, 0x8f, 0x00, 0x00, 0x00, 0xbf, 0x90, 0x00, 0x00, 0x00, 0xe9, 0x85, 0x00,
    0x00, 0x00, 0xbf, 0x91, 0x00, 0x00, 0x00, 0xeb, 0x7e, 0xbf, 0x92, 0x00, 0x00, 0x00,
    0xeb, 0x77, 0xbf, 0x93, 0x00, 0x00, 0x00, 0xeb, 0x70, 0xbf, 0x94, 0x00, 0x00, 0x00,
    0xeb, 0x69, 0xbf, 0x95, 0x00, 0x00, 0x00, 0xeb, 0x62, 0xbf, 0x96, 0x00, 0x00, 0x00,
    0xeb, 0x5b, 0xbf, 0x97, 0x00, 0x00, 0x00, 0xeb, 0x54, 0xbf, 0x98, 0x00, 0x00, 0x00,
    0xeb, 0x4d, 0xbf, 0x99, 0x00, 0x00, 0x00, 0xeb, 0x46, 0xbf, 0x9a, 0x00, 0x00, 0x00,
    0xeb, 0x3f, 0xbf, 0x9b, 0x00, 0x00, 0x00, 0xeb, 0x38, 0xbf, 0x9c, 0x00, 0x00, 0x00,
    0xeb, 0x31, 0xbf, 0x9d, 0x00, 0x00, 0x00, 0xeb, 0x2a, 0xbf, 0x9e, 0x00, 0x00, 0x00,
    0xeb, 0x23, 0xbf, 0x9f, 0x00, 0x00, 0x00, 0xeb, 0x1c, 0xbf, 0xa0, 0x00, 0x00, 0x00,
    0xeb, 0x15, 0xbf, 0xa1, 0x00, 0x00, 0x00, 0xeb, 0x0e, 0xbf, 0xa2, 0x00, 0x00, 0x00,
    0xeb, 0x07, 0xbf, 0xa3, 0x00, 0x00, 0x00, 0xeb, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x0f, 0x0b, 0x2f, 0x62, 0x69, 0x6e, 0x2f, 0x73, 0x69, 0x67, 0x63, 0x68,
    0x69, 0x6c, 0x64, 0x00, 0x73, 0x69, 0x67, 0x63, 0x68, 0x69, 0x6c, 0x64, 0x00, 0x46,
    0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73, 0x69, 0x67, 0x6e, 0x61,
    0x6c, 0x20, 0x68, 0x61, 0x6e, 0x64, 0x6c, 0x65, 0x72, 0x20, 0x6d, 0x61, 0x73, 0x6b,
    0x20, 0x69, 0x67, 0x6e, 0x6f, 0x72, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72,
    0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73, 0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20,
    0x70, 0x61, 0x75, 0x73, 0x65, 0x20, 0x53, 0x49, 0x47, 0x43, 0x48, 0x4c, 0x44, 0x20,
    0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73,
    0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20, 0x45, 0x49, 0x4e, 0x54, 0x52, 0x20, 0x73, 0x74,
    0x6f, 0x70, 0x20, 0x63, 0x6f, 0x6e, 0x74, 0x69, 0x6e, 0x75, 0x65, 0x20, 0x74, 0x65,
    0x72, 0x6d, 0x69, 0x6e, 0x61, 0x74, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72,
    0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73, 0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20,
    0x65, 0x78, 0x65, 0x63, 0x76, 0x65, 0x20, 0x72, 0x65, 0x73, 0x65, 0x74, 0x20, 0x70,
    0x72, 0x65, 0x73, 0x65, 0x72, 0x76, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72,
    0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73, 0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20,
    0x53, 0x49, 0x47, 0x53, 0x45, 0x47, 0x56, 0x20, 0x53, 0x49, 0x47, 0x4b, 0x49, 0x4c,
    0x4c, 0x20, 0x67, 0x72, 0x6f, 0x75, 0x70, 0x20, 0x4f, 0x4b, 0x0a,
];

/// The /bin/sigchild program's machine code (unit-024), the
/// execve target: the caught SIGUSR1 handler must have reset
/// to SIG_DFL, the ignored SIGUSR2 must stay ignored and the
/// blocked SIGTERM mask must be preserved; exits 44.
/// Mismatches exit 50-53.
const SIGCHILD_CODE: &[u8] = &[
    0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe3, 0xbf, 0x0a, 0x00, 0x00,
    0x00, 0x31, 0xf6, 0x48, 0x8d, 0x53, 0x20, 0x49, 0xc7, 0xc2, 0x08, 0x00, 0x00, 0x00,
    0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x85, 0x8c,
    0x00, 0x00, 0x00, 0x48, 0x83, 0x7b, 0x20, 0x00, 0x0f, 0x85, 0x81, 0x00, 0x00, 0x00,
    0xbf, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xf6, 0x48, 0x8d, 0x53, 0x20, 0x49, 0xc7, 0xc2,
    0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x00, 0x75, 0x69, 0x48, 0x83, 0x7b, 0x20, 0x01, 0x75, 0x62, 0x31, 0xff, 0x31, 0xf6,
    0x48, 0x8d, 0x53, 0x40, 0x49, 0xc7, 0xc2, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x75, 0x4d, 0x48, 0xf7, 0x43, 0x40,
    0x00, 0x40, 0x00, 0x00, 0x74, 0x43, 0x48, 0xc7, 0x43, 0x48, 0x00, 0x40, 0x00, 0x00,
    0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x48, 0x31, 0xd2, 0x49, 0xc7, 0xc2,
    0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x00, 0x75, 0x23, 0xbf, 0x2c, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x0f, 0x0b, 0xbf, 0x32, 0x00, 0x00, 0x00, 0xeb, 0x15, 0xbf, 0x33, 0x00, 0x00,
    0x00, 0xeb, 0x0e, 0xbf, 0x34, 0x00, 0x00, 0x00, 0xeb, 0x07, 0xbf, 0x35, 0x00, 0x00,
    0x00, 0xeb, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
];

/// Unit-023: fork, execve and wait process model.
///
/// FerrumOS now has real processes, the way Linux does: a process
/// table with pid, parent pid and process group; fork duplicates
/// the caller's address space (every user page is copied, so the
/// child's writes never reach the parent), descriptor table and
/// current directory, and both sides resume at the fork return
/// point, the parent with the child's pid and the child with 0;
/// execve replaces the caller's image with a new ELF program,
/// keeping pid, descriptors and directory, and only returns when
/// it fails (-ENOENT, -ENOEXEC, -EFAULT), with the caller's image
/// intact; a process that exits or is killed by a fault becomes
/// a zombie holding its Linux wait status (exit code shifted, or
/// the signal number) until its parent reaps it with wait4,
/// which supports a specific pid, any child, process-group waits,
/// WNOHANG, -ECHILD when there is nothing to wait for, and a
/// zeroed rusage. Orphaned children are reparented to pid 1.
///
/// Scheduling is cooperative and deterministic: the parent
/// continues after fork, and a blocking wait switches to the
/// child. That is a legal Linux schedule (Linux guarantees no
/// order), and it keeps every run reproducible. Programs for
/// execve come from an embedded registry (/bin/parent,
/// /bin/child, /bin/hello, /bin/badelf), the initramfs-style
/// images of unit-022; loading an ELF from the disk filesystem
/// is a later unit. The program break arena is still shared
/// until the mmap unit gives each process its own mappings.
/// The pipe program's machine code (unit-025). Source assembled
/// and verified on the host; it runs as pid 1 with counters at
/// 0x403080 and a pattern buffer at 0x403100: basic pipe/pipe2
/// with lowest-fd allocation, FIFO order and partial reads,
/// fcntl GETFL/GETFD/SETFL/F_DUPFD_CLOEXEC and F_GETPIPE_SZ
/// (65536, the Linux default since unit-028; the capacity-
/// dependent scenarios below first shrink their pipe to one
/// page with F_SETPIPE_SZ through the helper appended after
/// the strings, so their blocking and atomic checks keep
/// testing a genuinely full pipe),
/// FIFO fstat, ESPIPE, wrong-direction -EBADF, dup/dup2 sharing,
/// bad pipe2 flags and pointer allocating nothing, O_NONBLOCK
/// -EAGAIN, O_DIRECT packet reads discarding the packet rest;
/// a forked child's write waking a blocked read and EOF on its
/// exit; a 200-byte atomic write blocking until 200 bytes of
/// space exist, with the whole 4200-byte sequence verified by
/// the reader; a 5000-byte write going through in pieces; a
/// full nonblocking pipe refusing an atomic write that cannot
/// fit whole; SIGPIPE with a handler, ignored, blocked and
/// pending, default death in a child, and a blocked writer
/// whose reader vanishes; -EINTR and SA_RESTART on a blocked
/// read; O_CLOEXEC descriptors closed across execve to
/// /bin/pipeprog while a plain pipe survives; and -EMFILE with
/// recovery. Each mismatch exits with its own code (90-240).
const PIPE_CODE: &[u8] = &[
    0x48, 0x8b, 0x44, 0x24, 0x08, 0x80, 0x78, 0x04, 0x63, 0x0f, 0x84, 0x31,
    0x15, 0x00, 0x00, 0x48, 0x81, 0xec, 0x00, 0x02, 0x00, 0x00, 0x48, 0x89,
    0xe3, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x5a, 0x00, 0x00, 0x00, 0xe9, 0x2a,
    0x16, 0x00, 0x00, 0x83, 0x3b, 0x03, 0x74, 0x0a, 0xbf, 0x5b, 0x00, 0x00,
    0x00, 0xe9, 0x1b, 0x16, 0x00, 0x00, 0x83, 0x7b, 0x04, 0x04, 0x74, 0x0a,
    0xbf, 0x5c, 0x00, 0x00, 0x00, 0xe9, 0x0b, 0x16, 0x00, 0x00, 0xbf, 0x04,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x08, 0x16, 0x00, 0x00, 0xba, 0x0a,
    0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x0a, 0x74, 0x0a, 0xbf, 0x5d, 0x00, 0x00, 0x00, 0xe9, 0xe3, 0x15,
    0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba,
    0x04, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x04,
    0x74, 0x0a, 0xbf, 0x5e, 0x00, 0x00, 0x00, 0xe9, 0xc1, 0x15, 0x00, 0x00,
    0x81, 0x7b, 0x20, 0x68, 0x65, 0x6c, 0x6c, 0x74, 0x0a, 0xbf, 0x5f, 0x00,
    0x00, 0x00, 0xe9, 0xae, 0x15, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x06, 0x74, 0x0a, 0xbf, 0x60, 0x00, 0x00, 0x00,
    0xe9, 0x8c, 0x15, 0x00, 0x00, 0x81, 0x7b, 0x20, 0x6f, 0x20, 0x70, 0x69,
    0x74, 0x0a, 0xbf, 0x61, 0x00, 0x00, 0x00, 0xe9, 0x79, 0x15, 0x00, 0x00,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00, 0x00, 0x00, 0x31, 0xd2,
    0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74,
    0x0a, 0xbf, 0x62, 0x00, 0x00, 0x00, 0xe9, 0x56, 0x15, 0x00, 0x00, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8,
    0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x74, 0x0a,
    0xbf, 0x63, 0x00, 0x00, 0x00, 0xe9, 0x33, 0x15, 0x00, 0x00, 0xbf, 0x03,
    0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf,
    0x64, 0x00, 0x00, 0x00, 0xe9, 0x10, 0x15, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xbe, 0x08, 0x04, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0x00, 0x01, 0x00, 0x74, 0x0a,
    0xbf, 0x65, 0x00, 0x00, 0x00, 0xe9, 0xeb, 0x14, 0x00, 0x00, 0xbf, 0x03,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xb8, 0x05,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf,
    0x66, 0x00, 0x00, 0x00, 0xe9, 0xc8, 0x14, 0x00, 0x00, 0x8b, 0x04, 0x25,
    0x18, 0x31, 0x40, 0x00, 0x25, 0x00, 0xf0, 0x00, 0x00, 0x48, 0x3d, 0x00,
    0x10, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x67, 0x00, 0x00, 0x00, 0xe9, 0xaa,
    0x14, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x31, 0xf6, 0x31, 0xd2,
    0xb8, 0x08, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe3, 0x74,
    0x0a, 0xbf, 0x68, 0x00, 0x00, 0x00, 0xe9, 0x8a, 0x14, 0x00, 0x00, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf7, 0x74, 0x0a, 0xbf,
    0x69, 0x00, 0x00, 0x00, 0xe9, 0x68, 0x14, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x7f, 0x14, 0x00, 0x00, 0xba, 0x01, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xf7, 0x74, 0x0a, 0xbf, 0x6a, 0x00, 0x00, 0x00, 0xe9, 0x40, 0x14, 0x00,
    0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0x31, 0xd2,
    0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x6b,
    0x00, 0x00, 0x00, 0xe9, 0x21, 0x14, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x35, 0x38, 0x14, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf,
    0x6c, 0x00, 0x00, 0x00, 0xe9, 0xfc, 0x13, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xb8, 0x20, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x05, 0x74, 0x0a, 0xbf, 0x6d, 0x00, 0x00, 0x00, 0xe9, 0xe0, 0x13, 0x00,
    0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x6e, 0x00, 0x00, 0x00,
    0xe9, 0xc4, 0x13, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0xd7, 0x13, 0x00, 0x00, 0xba, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x03, 0x74, 0x0a, 0xbf,
    0x6f, 0x00, 0x00, 0x00, 0xe9, 0x9c, 0x13, 0x00, 0x00, 0xbf, 0x05, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31,
    0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x03, 0x74, 0x0a, 0xbf, 0x70, 0x00,
    0x00, 0x00, 0xe9, 0x7a, 0x13, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00,
    0xbe, 0x09, 0x00, 0x00, 0x00, 0xb8, 0x21, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x09, 0x74, 0x0a, 0xbf, 0x71, 0x00, 0x00, 0x00, 0xe9,
    0x59, 0x13, 0x00, 0x00, 0xbf, 0x09, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35,
    0x6f, 0x13, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x74, 0x0a, 0xbf, 0x72,
    0x00, 0x00, 0x00, 0xe9, 0x31, 0x13, 0x00, 0x00, 0xbf, 0x05, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x74, 0x0a, 0xbf, 0x73, 0x00, 0x00,
    0x00, 0xe9, 0x0f, 0x13, 0x00, 0x00, 0xbf, 0x09, 0x00, 0x00, 0x00, 0xb8,
    0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0x74, 0x00, 0x00, 0x00, 0xe9, 0xf3, 0x12, 0x00, 0x00, 0xbf, 0x05,
    0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x75, 0x00, 0x00, 0x00, 0xe9, 0xd7, 0x12,
    0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x76, 0x00, 0x00,
    0x00, 0xe9, 0xbb, 0x12, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xbe, 0x40, 0x00,
    0x00, 0x00, 0xb8, 0x25, 0x01, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xea, 0x74, 0x0a, 0xbf, 0x77, 0x00, 0x00, 0x00, 0xe9, 0x9c, 0x12, 0x00,
    0x00, 0x31, 0xff, 0x31, 0xf6, 0xb8, 0x25, 0x01, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xf2, 0x74, 0x0a, 0xbf, 0x78, 0x00, 0x00, 0x00, 0xe9,
    0x81, 0x12, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xbe, 0x00, 0x08, 0x08, 0x00,
    0xb8, 0x25, 0x01, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74,
    0x0a, 0xbf, 0x79, 0x00, 0x00, 0x00, 0xe9, 0x62, 0x12, 0x00, 0x00, 0x83,
    0x3b, 0x03, 0x74, 0x0a, 0xbf, 0x7a, 0x00, 0x00, 0x00, 0xe9, 0x53, 0x12,
    0x00, 0x00, 0x83, 0x7b, 0x04, 0x04, 0x74, 0x0a, 0xbf, 0x7b, 0x00, 0x00,
    0x00, 0xe9, 0x43, 0x12, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe,
    0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x01, 0x74, 0x0a, 0xbf, 0x7c, 0x00, 0x00, 0x00,
    0xe9, 0x20, 0x12, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x03,
    0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x3d, 0x00, 0x08, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x7d, 0x00, 0x00,
    0x00, 0xe9, 0xfb, 0x11, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xbe,
    0x03, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x3d, 0x01, 0x08, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x7e, 0x00,
    0x00, 0x00, 0xe9, 0xd6, 0x11, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x73, 0x20, 0xba, 0x01, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x7f, 0x00, 0x00, 0x00,
    0xe9, 0xb4, 0x11, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x20,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x05, 0x74, 0x0a, 0xbf,
    0x80, 0x00, 0x00, 0x00, 0xe9, 0x98, 0x11, 0x00, 0x00, 0xbf, 0x05, 0x00,
    0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x81,
    0x00, 0x00, 0x00, 0xe9, 0x75, 0x11, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00,
    0x00, 0xbe, 0x06, 0x04, 0x00, 0x00, 0xba, 0x0a, 0x00, 0x00, 0x00, 0xb8,
    0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x0a, 0x74, 0x0a,
    0xbf, 0x82, 0x00, 0x00, 0x00, 0xe9, 0x4f, 0x11, 0x00, 0x00, 0xbf, 0x0a,
    0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x74, 0x0a, 0xbf,
    0x83, 0x00, 0x00, 0x00, 0xe9, 0x2c, 0x11, 0x00, 0x00, 0xbf, 0x0a, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x05, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x3b,
    0xbe, 0x00, 0x40, 0x00, 0x00, 0xb8, 0x25, 0x01, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x84, 0x00, 0x00, 0x00, 0xe9,
    0xdd, 0x10, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00,
    0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x3d, 0x01, 0x40, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x85, 0x00, 0x00, 0x00,
    0xe9, 0xb8, 0x10, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0xbf, 0x10, 0x00, 0x00, 0xba, 0x05, 0x00, 0x00, 0x00, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x05, 0x74, 0x0a, 0xbf,
    0x86, 0x00, 0x00, 0x00, 0xe9, 0x90, 0x10, 0x00, 0x00, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x9c, 0x10, 0x00, 0x00, 0xba, 0x07, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x07, 0x74, 0x0a, 0xbf, 0x87, 0x00, 0x00, 0x00, 0xe9, 0x68, 0x10, 0x00,
    0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x03,
    0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x03, 0x74,
    0x0a, 0xbf, 0x88, 0x00, 0x00, 0x00, 0xe9, 0x46, 0x10, 0x00, 0x00, 0x8b,
    0x43, 0x20, 0x25, 0xff, 0xff, 0xff, 0x00, 0x3d, 0x68, 0x65, 0x6c, 0x00,
    0x74, 0x0a, 0xbf, 0x89, 0x00, 0x00, 0x00, 0xe9, 0x2d, 0x10, 0x00, 0x00,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00,
    0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x07, 0x74, 0x0a,
    0xbf, 0x8a, 0x00, 0x00, 0x00, 0xe9, 0x0b, 0x10, 0x00, 0x00, 0x81, 0x7b,
    0x20, 0x77, 0x6f, 0x72, 0x6c, 0x74, 0x0a, 0xbf, 0x8b, 0x00, 0x00, 0x00,
    0xe9, 0xf8, 0x0f, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x8c, 0x00, 0x00, 0x00, 0xe9, 0xca,
    0x0f, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x8d, 0x35, 0x11, 0x10, 0x00, 0x00, 0xba, 0x28,
    0x00, 0x00, 0x00, 0xe8, 0x6e, 0x0f, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xb8,
    0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0x8d, 0x00, 0x00, 0x00, 0xe9, 0x93, 0x0f, 0x00, 0x00, 0xb8, 0x39,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xa6,
    0x0b, 0x00, 0x00, 0x49, 0x89, 0xc5, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8,
    0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0x8e, 0x00, 0x00, 0x00, 0xe9, 0x63, 0x0f, 0x00, 0x00, 0xbf, 0x03,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00,
    0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x0a, 0x74, 0x0a, 0xbf, 0x8f,
    0x00, 0x00, 0x00, 0xe9, 0x41, 0x0f, 0x00, 0x00, 0x81, 0x7b, 0x20, 0x66,
    0x72, 0x6f, 0x6d, 0x74, 0x0a, 0xbf, 0x90, 0x00, 0x00, 0x00, 0xe9, 0x2e,
    0x0f, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20,
    0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x00, 0x74, 0x0a, 0xbf, 0x91, 0x00, 0x00, 0x00, 0xe9, 0x0c, 0x0f, 0x00,
    0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x73, 0x10,
    0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x4c, 0x39, 0xe8, 0x74, 0x0a, 0xbf, 0x92, 0x00, 0x00, 0x00, 0xe9, 0xda,
    0x0e, 0x00, 0x00, 0x83, 0x7b, 0x10, 0x00, 0x74, 0x0a, 0xbf, 0x92, 0x00,
    0x00, 0x00, 0xe9, 0xca, 0x0e, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x45, 0x0f,
    0x00, 0x00, 0xba, 0x29, 0x00, 0x00, 0x00, 0xe8, 0x7a, 0x0e, 0x00, 0x00,
    0x48, 0xc7, 0xc7, 0x00, 0x31, 0x40, 0x00, 0xbe, 0x68, 0x10, 0x00, 0x00,
    0xe8, 0x76, 0x0e, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x49, 0x10, 0x00, 0x00,
    0x90, 0x90, 0x90, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0x93, 0x00,
    0x00, 0x00, 0xe9, 0x8e, 0x0e, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xdc, 0x0a, 0x00, 0x00,
    0x49, 0x89, 0xc5, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00,
    0x31, 0x40, 0x00, 0xba, 0xa0, 0x0f, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x3d, 0xa0, 0x0f, 0x00, 0x00, 0x74, 0x0a, 0xbf,
    0x94, 0x00, 0x00, 0x00, 0xe9, 0x44, 0x0e, 0x00, 0x00, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0xc6, 0xa0, 0x40, 0x40, 0x00, 0xba, 0xc8, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0xc8,
    0x00, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x95, 0x00, 0x00, 0x00, 0xe9, 0x1a,
    0x0e, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d,
    0x73, 0x10, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x4c, 0x39, 0xe8, 0x74, 0x0a, 0xbf, 0x96, 0x00, 0x00, 0x00,
    0xe9, 0xe8, 0x0d, 0x00, 0x00, 0x83, 0x7b, 0x10, 0x00, 0x74, 0x0a, 0xbf,
    0x96, 0x00, 0x00, 0x00, 0xe9, 0xd8, 0x0d, 0x00, 0x00, 0x48, 0x8d, 0x35,
    0x7c, 0x0e, 0x00, 0x00, 0xba, 0x28, 0x00, 0x00, 0x00, 0xe8, 0x88, 0x0d,
    0x00, 0x00, 0x48, 0xc7, 0xc7, 0x00, 0x31, 0x40, 0x00, 0xbe, 0x88, 0x13,
    0x00, 0x00, 0xe8, 0x84, 0x0d, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x57, 0x0f,
    0x00, 0x00, 0x90, 0x90, 0x90, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf,
    0x97, 0x00, 0x00, 0x00, 0xe9, 0x9c, 0x0d, 0x00, 0x00, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xab, 0x0a,
    0x00, 0x00, 0x49, 0x89, 0xc5, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x88, 0x13, 0x00, 0x00, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x88, 0x13, 0x00, 0x00, 0x74,
    0x0a, 0xbf, 0x98, 0x00, 0x00, 0x00, 0xe9, 0x52, 0x0d, 0x00, 0x00, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x73, 0x10, 0x31, 0xd2,
    0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x4c, 0x39,
    0xe8, 0x74, 0x0a, 0xbf, 0x99, 0x00, 0x00, 0x00, 0xe9, 0x20, 0x0d, 0x00,
    0x00, 0x83, 0x7b, 0x10, 0x00, 0x74, 0x0a, 0xbf, 0x99, 0x00, 0x00, 0x00,
    0xe9, 0x10, 0x0d, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xdc, 0x0d, 0x00, 0x00,
    0xba, 0x26, 0x00, 0x00, 0x00, 0xe8, 0xc0, 0x0c, 0x00, 0x00, 0x48, 0xc7,
    0xc7, 0x00, 0x31, 0x40, 0x00, 0xbe, 0x68, 0x10, 0x00, 0x00, 0xe8, 0xbc,
    0x0c, 0x00, 0x00, 0xbe, 0x00, 0x08, 0x00, 0x00, 0xe8, 0x8c, 0x0e, 0x00,
    0x00, 0x90, 0x90, 0x90, 0x90, 0x90, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0x9a, 0x00, 0x00, 0x00, 0xe9, 0xcf, 0x0c, 0x00, 0x00, 0xbf, 0x04,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d,
    0x00, 0x10, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x9b, 0x00, 0x00, 0x00, 0xe9,
    0xa5, 0x0c, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35,
    0xbc, 0x0c, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x9c,
    0x00, 0x00, 0x00, 0xe9, 0x7d, 0x0c, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x64, 0x00, 0x00,
    0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x64, 0x74, 0x0a, 0xbf,
    0x9d, 0x00, 0x00, 0x00, 0xe9, 0x58, 0x0c, 0x00, 0x00, 0x45, 0x31, 0xf6,
    0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x64, 0x00, 0x00, 0x00,
    0xe8, 0x22, 0x0c, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0xc6, 0x00, 0x41, 0x40, 0x00, 0xba, 0xc8, 0x00, 0x00, 0x00, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf,
    0x9e, 0x00, 0x00, 0x00, 0xe9, 0x1c, 0x0c, 0x00, 0x00, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x41, 0x40, 0x00, 0xba, 0x64, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x64, 0x74, 0x0a, 0xbf, 0x9f, 0x00, 0x00, 0x00, 0xe9, 0xf4, 0x0b, 0x00,
    0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x0b, 0x0c, 0x00,
    0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0xa0, 0x00, 0x00, 0x00,
    0xe9, 0xcc, 0x0b, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xbe, 0x04,
    0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xa1, 0x00, 0x00, 0x00, 0xe9,
    0xa9, 0x0b, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00,
    0x00, 0x00, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x01, 0x74, 0x0a, 0xbf, 0xa2, 0x00, 0x00, 0x00, 0xe9, 0x86,
    0x0b, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00,
    0x31, 0x40, 0x00, 0xba, 0x00, 0x02, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x00, 0x74, 0x11, 0x48, 0x89, 0xc2, 0x48, 0xc7, 0xc6,
    0x00, 0x31, 0x40, 0x00, 0xe8, 0x2e, 0x0b, 0x00, 0x00, 0xeb, 0xd4, 0x49,
    0x81, 0xfe, 0x64, 0x10, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0xa3, 0x00, 0x00,
    0x00, 0xe9, 0x3b, 0x0b, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8,
    0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x35, 0x21, 0x0c, 0x00,
    0x00, 0xba, 0x27, 0x00, 0x00, 0x00, 0xe8, 0xdf, 0x0a, 0x00, 0x00, 0xbf,
    0x0d, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x74, 0x0a, 0x00, 0x00, 0x31,
    0xd2, 0xe8, 0x88, 0x0a, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xa4,
    0x00, 0x00, 0x00, 0xe9, 0xf1, 0x0a, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00,
    0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x35, 0xfc, 0x0a, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00,
    0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe0,
    0x74, 0x0a, 0xbf, 0xa5, 0x00, 0x00, 0x00, 0xe9, 0xbd, 0x0a, 0x00, 0x00,
    0x48, 0x83, 0x3c, 0x25, 0x80, 0x30, 0x40, 0x00, 0x01, 0x74, 0x0a, 0xbf,
    0xa6, 0x00, 0x00, 0x00, 0xe9, 0xa8, 0x0a, 0x00, 0x00, 0xbf, 0x0d, 0x00,
    0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0x14, 0x0a,
    0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xae, 0x0a,
    0x00, 0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe0, 0x74, 0x0a, 0xbf, 0xa7, 0x00, 0x00,
    0x00, 0xe9, 0x6f, 0x0a, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x80, 0x30,
    0x40, 0x00, 0x01, 0x74, 0x0a, 0xbf, 0xa8, 0x00, 0x00, 0x00, 0xe9, 0x5a,
    0x0a, 0x00, 0x00, 0xbf, 0x0d, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xb0,
    0x09, 0x00, 0x00, 0x31, 0xd2, 0xe8, 0xc4, 0x09, 0x00, 0x00, 0x48, 0xc7,
    0x43, 0x60, 0x00, 0x10, 0x00, 0x00, 0x31, 0xff, 0x48, 0x8d, 0x73, 0x60,
    0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xa9, 0x00,
    0x00, 0x00, 0xe9, 0x1a, 0x0a, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x35, 0x31, 0x0a, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00, 0x00,
    0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe0, 0x74,
    0x0a, 0xbf, 0xaa, 0x00, 0x00, 0x00, 0xe9, 0xf2, 0x09, 0x00, 0x00, 0x48,
    0x83, 0x3c, 0x25, 0x80, 0x30, 0x40, 0x00, 0x01, 0x74, 0x0a, 0xbf, 0xab,
    0x00, 0x00, 0x00, 0xe9, 0xdd, 0x09, 0x00, 0x00, 0x48, 0xc7, 0x43, 0x60,
    0x00, 0x10, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73,
    0x60, 0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xac,
    0x00, 0x00, 0x00, 0xe9, 0xad, 0x09, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25,
    0x80, 0x30, 0x40, 0x00, 0x02, 0x74, 0x0a, 0xbf, 0xad, 0x00, 0x00, 0x00,
    0xe9, 0x98, 0x09, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xae, 0x00,
    0x00, 0x00, 0xe9, 0x72, 0x09, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00,
    0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x39, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0xca, 0x06, 0x00, 0x00,
    0x49, 0x89, 0xc5, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d,
    0x73, 0x10, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x4c, 0x39, 0xe8, 0x74, 0x0a, 0xbf, 0xaf, 0x00, 0x00, 0x00,
    0xe9, 0x20, 0x09, 0x00, 0x00, 0x83, 0x7b, 0x10, 0x0d, 0x74, 0x0a, 0xbf,
    0xaf, 0x00, 0x00, 0x00, 0xe9, 0x10, 0x09, 0x00, 0x00, 0x31, 0xf6, 0xe8,
    0xb1, 0x0a, 0x00, 0x00, 0x90, 0x90, 0x90, 0x48, 0x83, 0xf8, 0x00, 0x74,
    0x0a, 0xbf, 0xb0, 0x00, 0x00, 0x00, 0xe9, 0xf6, 0x08, 0x00, 0x00, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba,
    0x00, 0x10, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x3d, 0x00, 0x10, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0xb1, 0x00, 0x00, 0x00,
    0xe9, 0xcc, 0x08, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x60, 0x06, 0x00, 0x00, 0x49, 0x89,
    0xc5, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xc3, 0x08, 0x00,
    0x00, 0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xe0, 0x74, 0x0a, 0xbf, 0xb2, 0x00, 0x00, 0x00,
    0xe9, 0x84, 0x08, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x80, 0x30, 0x40,
    0x00, 0x03, 0x74, 0x0a, 0xbf, 0xb3, 0x00, 0x00, 0x00, 0xe9, 0x6f, 0x08,
    0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x73,
    0x10, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x4c, 0x39, 0xe8, 0x74, 0x0a, 0xbf, 0xb4, 0x00, 0x00, 0x00, 0xe9,
    0x3d, 0x08, 0x00, 0x00, 0x83, 0x7b, 0x10, 0x00, 0x74, 0x0a, 0xbf, 0xb4,
    0x00, 0x00, 0x00, 0xe9, 0x2d, 0x08, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x46,
    0x09, 0x00, 0x00, 0xba, 0x20, 0x00, 0x00, 0x00, 0xe8, 0xdd, 0x07, 0x00,
    0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x7b, 0x07, 0x00,
    0x00, 0x31, 0xd2, 0xe8, 0x86, 0x07, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xb8,
    0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0xb5, 0x00, 0x00, 0x00, 0xe9, 0xef, 0x07, 0x00, 0x00, 0xb8, 0x39,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x96,
    0x05, 0x00, 0x00, 0x49, 0x89, 0xc5, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8,
    0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xfc, 0x74, 0x0a, 0xbf, 0xb6, 0x00, 0x00, 0x00, 0xe9,
    0xad, 0x07, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x25, 0x88, 0x30, 0x40, 0x00,
    0x01, 0x74, 0x0a, 0xbf, 0xb7, 0x00, 0x00, 0x00, 0xe9, 0x98, 0x07, 0x00,
    0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40,
    0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x05, 0x74,
    0x0a, 0xbf, 0xb8, 0x00, 0x00, 0x00, 0xe9, 0x76, 0x07, 0x00, 0x00, 0xbf,
    0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00,
    0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf,
    0xb9, 0x00, 0x00, 0x00, 0xe9, 0x54, 0x07, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc7,
    0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x73, 0x10, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x4c, 0x39, 0xe8, 0x74,
    0x0a, 0xbf, 0xba, 0x00, 0x00, 0x00, 0xe9, 0x22, 0x07, 0x00, 0x00, 0x83,
    0x7b, 0x10, 0x00, 0x74, 0x0a, 0xbf, 0xba, 0x00, 0x00, 0x00, 0xe9, 0x12,
    0x07, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x71,
    0x06, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x10, 0xe8, 0x79, 0x06, 0x00,
    0x00, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xbb, 0x00, 0x00, 0x00, 0xe9, 0xe2,
    0x06, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x00, 0x0f, 0x84, 0xf8, 0x04, 0x00, 0x00, 0x49, 0x89, 0xc5, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf,
    0x03, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00,
    0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x07, 0x74, 0x0a, 0xbf,
    0xbc, 0x00, 0x00, 0x00, 0xe9, 0xa0, 0x06, 0x00, 0x00, 0x48, 0x83, 0x3c,
    0x25, 0x88, 0x30, 0x40, 0x00, 0x02, 0x74, 0x0a, 0xbf, 0xbd, 0x00, 0x00,
    0x00, 0xe9, 0x8b, 0x06, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xbe, 0x00, 0x00, 0x00, 0xe9,
    0x69, 0x06, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48,
    0x8d, 0x73, 0x10, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x4c, 0x39, 0xe8, 0x74, 0x0a, 0xbf, 0xbf, 0x00, 0x00,
    0x00, 0xe9, 0x37, 0x06, 0x00, 0x00, 0x83, 0x7b, 0x10, 0x00, 0x74, 0x0a,
    0xbf, 0xbf, 0x00, 0x00, 0x00, 0xe9, 0x27, 0x06, 0x00, 0x00, 0x48, 0x8d,
    0x35, 0x60, 0x07, 0x00, 0x00, 0xba, 0x27, 0x00, 0x00, 0x00, 0xe8, 0xd7,
    0x05, 0x00, 0x00, 0x48, 0x8d, 0x3b, 0xbe, 0x00, 0x00, 0x08, 0x00, 0xb8,
    0x25, 0x01, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a,
    0xbf, 0xc0, 0x00, 0x00, 0x00, 0xe9, 0xf7, 0x05, 0x00, 0x00, 0x48, 0x8d,
    0x7b, 0x08, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x00, 0x74, 0x0a, 0xbf, 0xc1, 0x00, 0x00, 0x00, 0xe9, 0xdc, 0x05, 0x00,
    0x00, 0x83, 0x7b, 0x08, 0x05, 0x74, 0x0a, 0xbf, 0xc2, 0x00, 0x00, 0x00,
    0xe9, 0xcc, 0x05, 0x00, 0x00, 0x83, 0x7b, 0x0c, 0x06, 0x74, 0x0a, 0xbf,
    0xc3, 0x00, 0x00, 0x00, 0xe9, 0xbc, 0x05, 0x00, 0x00, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x0f, 0x84, 0x41, 0x04,
    0x00, 0x00, 0x49, 0x89, 0xc5, 0xbf, 0x06, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x05, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x08, 0x74, 0x0a, 0xbf, 0xc4, 0x00, 0x00, 0x00, 0xe9, 0x62,
    0x05, 0x00, 0x00, 0x81, 0x7b, 0x20, 0x65, 0x78, 0x65, 0x63, 0x74, 0x0a,
    0xbf, 0xc5, 0x00, 0x00, 0x00, 0xe9, 0x4f, 0x05, 0x00, 0x00, 0xbf, 0x05,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x73, 0x20, 0xba, 0x40, 0x00, 0x00, 0x00,
    0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xc6,
    0x00, 0x00, 0x00, 0xe9, 0x2d, 0x05, 0x00, 0x00, 0xbf, 0x05, 0x00, 0x00,
    0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc7, 0xff,
    0xff, 0xff, 0xff, 0x48, 0x8d, 0x73, 0x10, 0x31, 0xd2, 0x45, 0x31, 0xd2,
    0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x4c, 0x39, 0xe8, 0x74, 0x0a,
    0xbf, 0xc7, 0x00, 0x00, 0x00, 0xe9, 0xfb, 0x04, 0x00, 0x00, 0x83, 0x7b,
    0x10, 0x00, 0x74, 0x0a, 0xbf, 0xc7, 0x00, 0x00, 0x00, 0xe9, 0xeb, 0x04,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x4b, 0x06, 0x00, 0x00, 0xba, 0x1f, 0x00,
    0x00, 0x00, 0xe8, 0x9b, 0x04, 0x00, 0x00, 0x45, 0x31, 0xe4, 0x48, 0x8d,
    0x3b, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00,
    0x74, 0x0a, 0xbf, 0xc8, 0x00, 0x00, 0x00, 0xe9, 0xbd, 0x04, 0x00, 0x00,
    0x8b, 0x03, 0x42, 0x89, 0x84, 0xe3, 0xb8, 0x00, 0x00, 0x00, 0x8b, 0x43,
    0x04, 0x42, 0x89, 0x84, 0xe3, 0xbc, 0x00, 0x00, 0x00, 0x49, 0xff, 0xc4,
    0x49, 0x83, 0xfc, 0x06, 0x75, 0xc8, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe8, 0x74, 0x0a, 0xbf, 0xc9,
    0x00, 0x00, 0x00, 0xe9, 0x85, 0x04, 0x00, 0x00, 0x31, 0xff, 0xb8, 0x20,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x0f, 0x74, 0x0a, 0xbf,
    0xca, 0x00, 0x00, 0x00, 0xe9, 0x6c, 0x04, 0x00, 0x00, 0xbf, 0x0f, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x45, 0x31, 0xe4,
    0x42, 0x8b, 0xbc, 0xa3, 0xb8, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xcb, 0x00,
    0x00, 0x00, 0xe9, 0x3e, 0x04, 0x00, 0x00, 0x49, 0xff, 0xc4, 0x49, 0x83,
    0xfc, 0x0c, 0x75, 0xd8, 0x48, 0x8d, 0x3b, 0xb8, 0x16, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xcc, 0x00, 0x00,
    0x00, 0xe9, 0x1b, 0x04, 0x00, 0x00, 0x83, 0x3b, 0x03, 0x74, 0x0a, 0xbf,
    0xcd, 0x00, 0x00, 0x00, 0xe9, 0x0c, 0x04, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x35,
    0x73, 0x05, 0x00, 0x00, 0xba, 0x22, 0x00, 0x00, 0x00, 0xe8, 0xa4, 0x03,
    0x00, 0x00, 0x31, 0xff, 0xe9, 0xdc, 0x03, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0xe8, 0x03, 0x00, 0x00, 0xba, 0x0a, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x0a, 0x74, 0x0a, 0xbf, 0xd2, 0x00, 0x00, 0x00, 0xe9, 0xa8, 0x03, 0x00,
    0x00, 0x31, 0xff, 0xe9, 0xa1, 0x03, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00,
    0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x45, 0x31, 0xf6, 0xbf,
    0x03, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba,
    0x40, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x40,
    0x74, 0x0a, 0xbf, 0xd3, 0x00, 0x00, 0x00, 0xe9, 0x6d, 0x03, 0x00, 0x00,
    0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x40, 0x00, 0x00, 0x00,
    0xe8, 0x3a, 0x03, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0xc6, 0x00, 0x31, 0x40, 0x00, 0xba, 0x40, 0x00, 0x00, 0x00, 0x31, 0xc0,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x40, 0x74, 0x0a, 0xbf, 0xd4, 0x00, 0x00,
    0x00, 0xe9, 0x37, 0x03, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40,
    0x00, 0xba, 0x40, 0x00, 0x00, 0x00, 0xe8, 0x04, 0x03, 0x00, 0x00, 0xbf,
    0x03, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00, 0xba,
    0x00, 0x02, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00,
    0x74, 0x11, 0x48, 0x89, 0xc2, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00,
    0xe8, 0xda, 0x02, 0x00, 0x00, 0xeb, 0xd4, 0x49, 0x81, 0xfe, 0x68, 0x10,
    0x00, 0x00, 0x74, 0x0a, 0xbf, 0xd5, 0x00, 0x00, 0x00, 0xe9, 0xe7, 0x02,
    0x00, 0x00, 0x31, 0xff, 0xe9, 0xe0, 0x02, 0x00, 0x00, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x45, 0x31, 0xf6,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40, 0x00,
    0xba, 0x00, 0x02, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x00, 0x74, 0x11, 0x48, 0x89, 0xc2, 0x48, 0xc7, 0xc6, 0x00, 0x31, 0x40,
    0x00, 0xe8, 0x85, 0x02, 0x00, 0x00, 0xeb, 0xd4, 0x49, 0x81, 0xfe, 0x88,
    0x13, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0xd6, 0x00, 0x00, 0x00, 0xe9, 0x92,
    0x02, 0x00, 0x00, 0x31, 0xff, 0xe9, 0x8b, 0x02, 0x00, 0x00, 0xbf, 0x0d,
    0x00, 0x00, 0x00, 0x31, 0xf6, 0x31, 0xd2, 0xe8, 0xfa, 0x01, 0x00, 0x00,
    0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x94, 0x02, 0x00, 0x00,
    0xba, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0xbf, 0xd7, 0x00, 0x00, 0x00, 0xe9, 0x5b, 0x02, 0x00, 0x00, 0xbf, 0x03,
    0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x31, 0xff,
    0xe9, 0x48, 0x02, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xb8, 0x03,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x0a,
    0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xd8, 0x00, 0x00, 0x00, 0xe9, 0x1b, 0x02,
    0x00, 0x00, 0xb8, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x04, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x36, 0x02, 0x00, 0x00, 0xba, 0x05, 0x00,
    0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x05, 0x74, 0x0a, 0xbf, 0xd9, 0x00, 0x00, 0x00, 0xe9, 0xec, 0x01, 0x00,
    0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x31, 0xff, 0xe9, 0xd9, 0x01, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00,
    0x00, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x01, 0x00, 0x00,
    0x00, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x00, 0x74, 0x0a, 0xbf, 0xda, 0x00, 0x00, 0x00,
    0xe9, 0xac, 0x01, 0x00, 0x00, 0xb8, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0xbf, 0x04, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xcc, 0x01, 0x00, 0x00,
    0xba, 0x07, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x07, 0x74, 0x0a, 0xbf, 0xdb, 0x00, 0x00, 0x00, 0xe9,
    0x7d, 0x01, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x03, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x31, 0xff, 0xe9, 0x6a, 0x01, 0x00, 0x00, 0x48,
    0x8d, 0x05, 0xa5, 0x01, 0x00, 0x00, 0x48, 0x89, 0x83, 0xa0, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x05, 0xa5, 0x01, 0x00, 0x00, 0x48, 0x89, 0x83, 0xa8,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x83, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x3d, 0x7e, 0x01, 0x00, 0x00, 0x48, 0x8d, 0xb3,
    0xa8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x93, 0xb0, 0x00, 0x00, 0x00, 0xb8,
    0x3b, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0xdc, 0x00, 0x00, 0x00, 0xe9,
    0x1d, 0x01, 0x00, 0x00, 0x48, 0x81, 0xec, 0x00, 0x02, 0x00, 0x00, 0x48,
    0x89, 0xe3, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00,
    0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xf7, 0x74, 0x0a, 0xbf, 0xdd, 0x00, 0x00, 0x00, 0xe9, 0xf0, 0x00, 0x00,
    0x00, 0xbf, 0x04, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31,
    0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf7,
    0x74, 0x0a, 0xbf, 0xde, 0x00, 0x00, 0x00, 0xe9, 0xcd, 0x00, 0x00, 0x00,
    0xbf, 0x06, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0xfb, 0x00, 0x00, 0x00,
    0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x08, 0x74, 0x0a, 0xbf, 0xdf, 0x00, 0x00, 0x00, 0xe9,
    0xa5, 0x00, 0x00, 0x00, 0x31, 0xff, 0xe9, 0x9e, 0x00, 0x00, 0x00, 0x48,
    0xff, 0x04, 0x25, 0x80, 0x30, 0x40, 0x00, 0xc3, 0x48, 0xff, 0x04, 0x25,
    0x88, 0x30, 0x40, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x0f, 0x0b, 0x48, 0x89, 0x73, 0x60, 0x48, 0x89, 0x53, 0x68, 0x48, 0x81,
    0x4b, 0x68, 0x00, 0x00, 0x00, 0x04, 0x48, 0x8d, 0x05, 0xe0, 0xff, 0xff,
    0xff, 0x48, 0x89, 0x43, 0x70, 0x48, 0xc7, 0x43, 0x78, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x73, 0x60, 0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00,
    0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x00,
    0x74, 0x07, 0xbf, 0xe6, 0x00, 0x00, 0x00, 0xeb, 0x40, 0xc3, 0xbf, 0x01,
    0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0x31,
    0xc9, 0x48, 0x39, 0xf1, 0x73, 0x08, 0x88, 0x0c, 0x0f, 0x48, 0xff, 0xc1,
    0xeb, 0xf3, 0xc3, 0x31, 0xc9, 0x48, 0x39, 0xd1, 0x73, 0x17, 0x4c, 0x89,
    0xf0, 0x48, 0x01, 0xc8, 0x38, 0x04, 0x0e, 0x74, 0x07, 0xbf, 0xf0, 0x00,
    0x00, 0x00, 0xeb, 0x09, 0x48, 0xff, 0xc1, 0xeb, 0xe4, 0x49, 0x01, 0xd6,
    0xc3, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x68, 0x65,
    0x6c, 0x6c, 0x6f, 0x20, 0x70, 0x69, 0x70, 0x65, 0x68, 0x65, 0x6c, 0x6c,
    0x6f, 0x77, 0x6f, 0x72, 0x6c, 0x64, 0x21, 0x21, 0x64, 0x75, 0x70, 0x32,
    0x78, 0x66, 0x72, 0x6f, 0x6d, 0x20, 0x63, 0x68, 0x69, 0x6c, 0x64, 0x61,
    0x66, 0x74, 0x65, 0x72, 0x72, 0x65, 0x73, 0x74, 0x61, 0x72, 0x74, 0x65,
    0x78, 0x65, 0x63, 0x20, 0x6f, 0x6b, 0x0a, 0x2f, 0x62, 0x69, 0x6e, 0x2f,
    0x70, 0x69, 0x70, 0x65, 0x70, 0x72, 0x6f, 0x67, 0x00, 0x70, 0x69, 0x70,
    0x65, 0x63, 0x68, 0x69, 0x6c, 0x64, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75,
    0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20, 0x62, 0x61,
    0x73, 0x69, 0x63, 0x20, 0x6e, 0x6f, 0x6e, 0x62, 0x6c, 0x6f, 0x63, 0x6b,
    0x20, 0x70, 0x61, 0x63, 0x6b, 0x65, 0x74, 0x20, 0x4f, 0x4b, 0x0a, 0x46,
    0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70,
    0x65, 0x20, 0x66, 0x6f, 0x72, 0x6b, 0x20, 0x62, 0x6c, 0x6f, 0x63, 0x6b,
    0x69, 0x6e, 0x67, 0x20, 0x72, 0x65, 0x61, 0x64, 0x20, 0x45, 0x4f, 0x46,
    0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20, 0x62, 0x6c, 0x6f, 0x63, 0x6b,
    0x69, 0x6e, 0x67, 0x20, 0x77, 0x72, 0x69, 0x74, 0x65, 0x20, 0x61, 0x74,
    0x6f, 0x6d, 0x69, 0x63, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72, 0x72,
    0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20, 0x6c,
    0x61, 0x72, 0x67, 0x65, 0x20, 0x77, 0x72, 0x69, 0x74, 0x65, 0x20, 0x70,
    0x61, 0x72, 0x74, 0x69, 0x61, 0x6c, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65,
    0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70, 0x65,
    0x20, 0x6e, 0x6f, 0x6e, 0x62, 0x6c, 0x6f, 0x63, 0x6b, 0x20, 0x66, 0x75,
    0x6c, 0x6c, 0x20, 0x45, 0x41, 0x47, 0x41, 0x49, 0x4e, 0x20, 0x4f, 0x4b,
    0x0a, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70,
    0x69, 0x70, 0x65, 0x20, 0x53, 0x49, 0x47, 0x50, 0x49, 0x50, 0x45, 0x20,
    0x45, 0x50, 0x49, 0x50, 0x45, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72,
    0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20,
    0x73, 0x69, 0x67, 0x6e, 0x61, 0x6c, 0x20, 0x45, 0x49, 0x4e, 0x54, 0x52,
    0x20, 0x72, 0x65, 0x73, 0x74, 0x61, 0x72, 0x74, 0x20, 0x4f, 0x4b, 0x0a,
    0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69,
    0x70, 0x65, 0x20, 0x63, 0x6c, 0x6f, 0x65, 0x78, 0x65, 0x63, 0x20, 0x65,
    0x78, 0x65, 0x63, 0x20, 0x4f, 0x4b, 0x0a, 0x46, 0x65, 0x72, 0x72, 0x75,
    0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20, 0x45, 0x4d,
    0x46, 0x49, 0x4c, 0x45, 0x20, 0x72, 0x65, 0x63, 0x6f, 0x76, 0x65, 0x72,
    0x79, 0x20, 0x4f, 0x4b, 0x0a, 0x48, 0x8d, 0x3b, 0xb8, 0x25, 0x01, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75, 0x26, 0xbf, 0x04, 0x00, 0x00,
    0x00, 0xbe, 0x07, 0x04, 0x00, 0x00, 0xba, 0x00, 0x10, 0x00, 0x00, 0xb8,
    0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0x10, 0x00, 0x00,
    0x74, 0x06, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xc3, 0x31, 0xc0, 0xc3,
];

/// Unit-026 readiness program: a ring-3 program that checks
/// blocking poll waking on a peer write and then reporting
/// POLLHUP at EOF; blocking select waking after a child's
/// ppoll timeout, with the remaining timeval written back;
/// poll interrupted with -EINTR by a SA_RESTART handler,
/// revents untouched; ppoll and pselect6 swapping the signal
/// mask atomically (a signal blocked outside but unblocked
/// inside interrupts at once, the outside mask is restored,
/// and a plain timeout elapses with the remaining time
/// written back and the sets cleared); a full pipe (shrunk
/// to one page with F_SETPIPE_SZ since unit-028, through the
/// helper appended after the strings) reporting
/// not-writable until drained; and exact validation errors
/// (-EINVAL, -EFAULT, -EBADF). Each mismatch exits with its
/// own code (120-194), so a failure names the broken check.
/// Its data segment sits at 0x403000 with an 8 KiB BSS, like
/// the unit-025 pipe program.
const READY_CODE: &[u8] = &[
    0xf3, 0x0f, 0x1e, 0xfa, 0x41, 0x57, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x41, 0x56, 0x45, 0x31, 0xc9, 0xb8, 0x16, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xd6, 0x41, 0x55, 0x41, 0x54, 0x55, 0x53, 0x48, 0x81, 0xec,
    0x08, 0x01, 0x00, 0x00, 0xc6, 0x44, 0x24, 0x0f, 0x00, 0x48, 0x8d, 0x7c,
    0x24, 0x28, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x84, 0x11, 0x00,
    0x00, 0x48, 0x89, 0xc6, 0x8b, 0x44, 0x24, 0x28, 0x83, 0xf8, 0x02, 0x0f,
    0x8e, 0x6a, 0x11, 0x00, 0x00, 0x83, 0xc0, 0x01, 0x39, 0x44, 0x24, 0x2c,
    0x0f, 0x85, 0x5d, 0x11, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf7, 0x48,
    0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x0f, 0x88,
    0x31, 0x11, 0x00, 0x00, 0x8b, 0x4c, 0x24, 0x2c, 0x0f, 0x84, 0x06, 0x0f,
    0x00, 0x00, 0x41, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x31, 0xd2, 0x48, 0x63,
    0xf9, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89,
    0xe0, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xc5, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0xf5, 0x10, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x41, 0xbd,
    0x07, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0xc7, 0x44,
    0x24, 0x34, 0x01, 0x00, 0x34, 0x12, 0x45, 0x31, 0xc9, 0xbe, 0x01, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0xc2, 0xff, 0xff, 0xff, 0xff, 0x89, 0x44, 0x24,
    0x30, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x4c, 0x89, 0xe8, 0x0f, 0x05, 0x48,
    0x89, 0xc2, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0xa9, 0x10, 0x00, 0x00,
    0x66, 0x83, 0x7c, 0x24, 0x36, 0x01, 0x0f, 0x85, 0x93, 0x10, 0x00, 0x00,
    0x4c, 0x8d, 0x74, 0x24, 0x0f, 0x48, 0x63, 0x7c, 0x24, 0x28, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89,
    0xf6, 0x0f, 0x05, 0x49, 0x89, 0xc7, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85,
    0x61, 0x10, 0x00, 0x00, 0x80, 0x7c, 0x24, 0x0f, 0x78, 0x0f, 0x85, 0x56,
    0x10, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x8d, 0xb4, 0x24,
    0xe8, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0xc7, 0x84, 0x24, 0xe8, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x05, 0x48, 0x39, 0xc3, 0x0f,
    0x85, 0x1a, 0x10, 0x00, 0x00, 0x8b, 0xbc, 0x24, 0xe8, 0x00, 0x00, 0x00,
    0x85, 0xff, 0x0f, 0x85, 0x01, 0x10, 0x00, 0x00, 0x31, 0xf6, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x66, 0x89, 0x74, 0x24, 0x36,
    0x4c, 0x89, 0xe8, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x4c, 0x89, 0xfe, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0xd0, 0x0f, 0x00, 0x00, 0x66,
    0x83, 0x7c, 0x24, 0x36, 0x10, 0x0f, 0x85, 0xba, 0x0f, 0x00, 0x00, 0x48,
    0x63, 0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0x69, 0x0f, 0x00, 0x00, 0xbd, 0x01, 0x00, 0x00, 0x00, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0x78, 0x24, 0x40,
    0x00, 0xba, 0x20, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xef,
    0x0f, 0x05, 0x31, 0xd2, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c,
    0x24, 0x28, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85,
    0xc0, 0x0f, 0x85, 0xc2, 0x0f, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x83,
    0xf8, 0x02, 0x0f, 0x8e, 0xab, 0x0f, 0x00, 0x00, 0x83, 0xc0, 0x01, 0x39,
    0x44, 0x24, 0x2c, 0x0f, 0x85, 0x9e, 0x0f, 0x00, 0x00, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xf7, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89,
    0xc3, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0xef, 0x0e, 0x00, 0x00, 0x0f, 0x84,
    0xd8, 0x0d, 0x00, 0x00, 0x31, 0xd2, 0x48, 0x63, 0x7c, 0x24, 0x2c, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x03, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xbc,
    0x0e, 0x00, 0x00, 0x8b, 0x4c, 0x24, 0x28, 0xb8, 0x01, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x44, 0x24, 0x40, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x54,
    0x24, 0x48, 0x48, 0xc7, 0x44, 0x24, 0x50, 0x00, 0x00, 0x00, 0x00, 0x4c,
    0x8d, 0x54, 0x24, 0x58, 0x4c, 0x8d, 0x44, 0x24, 0x68, 0x45, 0x31, 0xc9,
    0x48, 0xd3, 0xe0, 0x83, 0xc1, 0x01, 0x48, 0xc7, 0x44, 0x24, 0x60, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0x38, 0x48, 0x89, 0x44, 0x24,
    0x58, 0x48, 0x63, 0xf9, 0x48, 0x89, 0x44, 0x24, 0x48, 0x48, 0x89, 0x44,
    0x24, 0x38, 0xb8, 0x17, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x68,
    0x05, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x70, 0x00, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85,
    0x7f, 0x0e, 0x00, 0x00, 0x8b, 0x4c, 0x24, 0x28, 0x48, 0xd3, 0xe0, 0x48,
    0x39, 0x44, 0x24, 0x38, 0x0f, 0x85, 0x63, 0x0e, 0x00, 0x00, 0x48, 0x8b,
    0x6c, 0x24, 0x48, 0x48, 0x0b, 0x6c, 0x24, 0x58, 0x0f, 0x85, 0x53, 0x0e,
    0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x68, 0x48, 0x8d, 0x70, 0xfc, 0x48,
    0x83, 0xfe, 0x01, 0x0f, 0x87, 0x36, 0x0e, 0x00, 0x00, 0x48, 0x8b, 0x74,
    0x24, 0x70, 0x48, 0x81, 0xfe, 0x3f, 0x42, 0x0f, 0x00, 0x0f, 0x87, 0x24,
    0x0e, 0x00, 0x00, 0x48, 0x69, 0xc0, 0x40, 0x42, 0x0f, 0x00, 0x48, 0x01,
    0xf0, 0x48, 0x3d, 0x3f, 0x4b, 0x4c, 0x00, 0x0f, 0x8f, 0x04, 0x0e, 0x00,
    0x00, 0x48, 0x63, 0xf9, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xf6, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x01, 0x0f, 0x85, 0xb4, 0x0d, 0x00, 0x00, 0x80, 0x7c, 0x24, 0x0f, 0x79,
    0x0f, 0x85, 0xa9, 0x0d, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48,
    0x8d, 0xb4, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0xc7, 0x84,
    0x24, 0xe8, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x05, 0x48,
    0x39, 0xc3, 0x0f, 0x85, 0x6d, 0x0d, 0x00, 0x00, 0x8b, 0x8c, 0x24, 0xe8,
    0x00, 0x00, 0x00, 0x85, 0xc9, 0x0f, 0x85, 0x54, 0x0d, 0x00, 0x00, 0x31,
    0xd2, 0x48, 0x63, 0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x24, 0x0d, 0x00,
    0x00, 0xbd, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xbe, 0xa0, 0x24, 0x40, 0x00, 0xba, 0x22, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x41, 0xbc, 0x0a,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xda, 0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00,
    0x00, 0x00, 0x90, 0x23, 0x40, 0x00, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00,
    0xb8, 0x0d, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe7, 0x48, 0x8d, 0xb4, 0x24,
    0xc8, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xd0, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x14, 0x48, 0xc7, 0x84, 0x24, 0xd8, 0x00, 0x00, 0x00,
    0xb0, 0x23, 0x40, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xe0, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0x9d, 0x0c, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24,
    0x28, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0x5f, 0x0d, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x83, 0xf8,
    0x02, 0x0f, 0x8e, 0x48, 0x0d, 0x00, 0x00, 0x83, 0xc0, 0x01, 0x39, 0x44,
    0x24, 0x2c, 0x0f, 0x85, 0x3b, 0x0d, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xf7, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc3,
    0x48, 0x85, 0xc0, 0x0f, 0x88, 0x3c, 0x0c, 0x00, 0x00, 0x0f, 0x84, 0x38,
    0x0b, 0x00, 0x00, 0x41, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x31, 0xd2, 0x48,
    0x63, 0x7c, 0x24, 0x2c, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xc5,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x48, 0x0c, 0x00, 0x00, 0x8b, 0x44, 0x24,
    0x28, 0x41, 0xbd, 0x07, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0xc7, 0x44, 0x24, 0x34, 0x01, 0x00, 0x34, 0x12, 0x45, 0x31, 0xc9,
    0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc2, 0xff, 0xff, 0xff, 0xff,
    0x89, 0x44, 0x24, 0x30, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x4c, 0x89, 0xe8,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfc, 0x0f, 0x85, 0x3f, 0x0d, 0x00, 0x00,
    0x4c, 0x8b, 0x35, 0xfd, 0x2b, 0x00, 0x00, 0x49, 0x83, 0xfe, 0x01, 0x0f,
    0x85, 0x24, 0x0d, 0x00, 0x00, 0x48, 0x8b, 0x05, 0xe4, 0x2b, 0x00, 0x00,
    0x48, 0x83, 0xf8, 0x0a, 0x0f, 0x85, 0x13, 0x0d, 0x00, 0x00, 0x66, 0x81,
    0x7c, 0x24, 0x36, 0x34, 0x12, 0x0f, 0x85, 0xfc, 0x0c, 0x00, 0x00, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xdf, 0x48, 0x8d, 0xb4, 0x24, 0xe8, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xea, 0xc7, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0xff, 0xff,
    0xff, 0xff, 0x0f, 0x05, 0x48, 0x39, 0xc3, 0x0f, 0x85, 0xc0, 0x0c, 0x00,
    0x00, 0x8b, 0x94, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x85, 0xd2, 0x0f, 0x85,
    0xa7, 0x0c, 0x00, 0x00, 0x31, 0xc0, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x66, 0x89, 0x44, 0x24, 0x36, 0x48, 0x8d, 0x7c, 0x24,
    0x30, 0x4c, 0x89, 0xe8, 0x4c, 0x89, 0xf6, 0x48, 0x89, 0xea, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x73, 0x0c, 0x00, 0x00, 0x66, 0x83,
    0x7c, 0x24, 0x36, 0x10, 0x0f, 0x85, 0x67, 0x0c, 0x00, 0x00, 0x48, 0x63,
    0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0x4c, 0x89, 0xe0, 0x48, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0x3e, 0x0c, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xbb, 0x27,
    0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xbe, 0xc8, 0x24, 0x40, 0x00, 0x48, 0x89, 0xc7, 0x48, 0x89, 0xda, 0x0f,
    0x05, 0xbd, 0x0c, 0x00, 0x00, 0x00, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00,
    0xb8, 0x0d, 0x00, 0x00, 0x00, 0x31, 0xd2, 0x48, 0xc7, 0x84, 0x24, 0xe8,
    0x00, 0x00, 0x00, 0x90, 0x23, 0x40, 0x00, 0x48, 0x89, 0xef, 0x48, 0x8d,
    0xb4, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xf0, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x48, 0xc7, 0x84, 0x24, 0xf8, 0x00,
    0x00, 0x00, 0xb0, 0x23, 0x40, 0x00, 0x48, 0xc7, 0x84, 0x24, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0x97, 0x0a, 0x00, 0x00, 0x45, 0x31, 0xd2, 0xb8,
    0x16, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89, 0xf2,
    0x0f, 0x05, 0x48, 0x89, 0xc7, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x5f, 0x0b,
    0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x83, 0xf8, 0x02, 0x0f, 0x8e, 0x48,
    0x0b, 0x00, 0x00, 0x83, 0xc0, 0x01, 0x39, 0x44, 0x24, 0x2c, 0x0f, 0x85,
    0x3b, 0x0b, 0x00, 0x00, 0x4c, 0x8d, 0x74, 0x24, 0x10, 0x41, 0xba, 0x08,
    0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xfa, 0x48,
    0xc7, 0x44, 0x24, 0x10, 0x00, 0x08, 0x00, 0x00, 0x4c, 0x89, 0xf6, 0x48,
    0xc7, 0x44, 0x24, 0x18, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89,
    0xc2, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x4b, 0x0b, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89,
    0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xc7, 0x48, 0x83, 0xf8,
    0x01, 0x0f, 0x85, 0xb0, 0x0c, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xee,
    0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x8a, 0x0c, 0x00, 0x00, 0x48,
    0x8b, 0x35, 0x12, 0x2a, 0x00, 0x00, 0x48, 0x83, 0xfe, 0x01, 0x0f, 0x85,
    0x6f, 0x0c, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x4c, 0x8d, 0x7c, 0x24,
    0x78, 0x45, 0x31, 0xc9, 0x48, 0xc7, 0x44, 0x24, 0x20, 0x00, 0x00, 0x00,
    0x00, 0xc7, 0x44, 0x24, 0x34, 0x01, 0x00, 0x00, 0x00, 0x4c, 0x8d, 0x54,
    0x24, 0x20, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x4c, 0x89, 0xfa, 0x89, 0x44,
    0x24, 0x30, 0x41, 0xb8, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0f, 0x01, 0x00,
    0x00, 0x48, 0xc7, 0x44, 0x24, 0x78, 0x01, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xfc, 0x0f, 0x85, 0x0b, 0x0c, 0x00, 0x00, 0x48, 0x8b,
    0x05, 0xa7, 0x29, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x85, 0xf0,
    0x0b, 0x00, 0x00, 0x48, 0x8b, 0x05, 0x8e, 0x29, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x0c, 0x0f, 0x85, 0xdf, 0x0b, 0x00, 0x00, 0x4c, 0x8d, 0x6c, 0x24,
    0x18, 0x41, 0xbc, 0x0e, 0x00, 0x00, 0x00, 0x31, 0xf6, 0x45, 0x31, 0xc0,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe0,
    0x48, 0x89, 0xf7, 0x4c, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0xa5, 0x0b, 0x00, 0x00, 0xf6, 0x44, 0x24, 0x19,
    0x08, 0x0f, 0x84, 0x90, 0x0b, 0x00, 0x00, 0xbb, 0x01, 0x00, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x8d, 0xb4,
    0x24, 0xa8, 0x00, 0x00, 0x00, 0xb8, 0xe4, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xdf, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x5d, 0x0b, 0x00, 0x00,
    0x48, 0x8b, 0x8c, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x4d, 0x89, 0xf2, 0x48,
    0xbd, 0xdb, 0x34, 0xb6, 0xd7, 0x82, 0xde, 0x1b, 0x43, 0x48, 0xc7, 0x44,
    0x24, 0x78, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb8, 0x08, 0x00, 0x00, 0x00,
    0x45, 0x31, 0xc9, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x48, 0xc7, 0x84, 0x24,
    0x80, 0x00, 0x00, 0x00, 0x80, 0xc3, 0xc9, 0x01, 0x48, 0x69, 0xb4, 0x24,
    0xa8, 0x00, 0x00, 0x00, 0xe8, 0x03, 0x00, 0x00, 0x48, 0x89, 0xc8, 0x48,
    0xc1, 0xf9, 0x3f, 0x48, 0xf7, 0xed, 0x48, 0xc1, 0xfa, 0x12, 0x48, 0x29,
    0xca, 0x48, 0x8d, 0x04, 0x16, 0x48, 0x89, 0xde, 0x4c, 0x89, 0xfa, 0x48,
    0x89, 0x04, 0x24, 0xb8, 0x0f, 0x01, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x85,
    0xc0, 0x0f, 0x85, 0xe0, 0x0a, 0x00, 0x00, 0x48, 0x8b, 0x54, 0x24, 0x78,
    0x48, 0x0b, 0x94, 0x24, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x85, 0xc3, 0x0a,
    0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8,
    0xe4, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb4, 0x24, 0xb8, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xdf, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0xb0, 0x0a, 0x00, 0x00, 0x48, 0x8b, 0xbc, 0x24, 0xc0, 0x00, 0x00,
    0x00, 0x48, 0x69, 0x8c, 0x24, 0xb8, 0x00, 0x00, 0x00, 0xe8, 0x03, 0x00,
    0x00, 0x48, 0x89, 0xf8, 0x48, 0xc1, 0xff, 0x3f, 0x48, 0xf7, 0xed, 0x48,
    0x8b, 0x04, 0x24, 0x48, 0xc1, 0xfa, 0x12, 0x48, 0x29, 0xfa, 0x48, 0x01,
    0xd1, 0x48, 0x29, 0xc1, 0x48, 0x83, 0xf9, 0x1d, 0x0f, 0x8e, 0x59, 0x0a,
    0x00, 0x00, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xf7, 0x4c, 0x89, 0xea, 0x0f,
    0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x2f, 0x0a, 0x00, 0x00, 0xf6, 0x44,
    0x24, 0x19, 0x08, 0x0f, 0x84, 0x24, 0x0a, 0x00, 0x00, 0xbb, 0x01, 0x00,
    0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe,
    0xf0, 0x24, 0x40, 0x00, 0xba, 0x21, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd8,
    0x48, 0x89, 0xdf, 0x0f, 0x05, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe, 0x0c,
    0x00, 0x00, 0x00, 0x31, 0xd2, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85,
    0xc0, 0x0f, 0x85, 0xe0, 0x09, 0x00, 0x00, 0x48, 0x8b, 0x05, 0xd6, 0x27,
    0x00, 0x00, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x85, 0xc5, 0x09, 0x00, 0x00,
    0x8b, 0x4c, 0x24, 0x28, 0x48, 0x89, 0xd8, 0xbd, 0x0e, 0x01, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x48, 0xc7, 0x44, 0x24, 0x40, 0x00, 0x00, 0x00, 0x00,
    0x4d, 0x89, 0xf8, 0x4c, 0x8d, 0x8c, 0x24, 0x88, 0x00, 0x00, 0x00, 0x48,
    0x8d, 0x74, 0x24, 0x38, 0x48, 0xc7, 0x44, 0x24, 0x78, 0x01, 0x00, 0x00,
    0x00, 0x48, 0xd3, 0xe0, 0x83, 0xc1, 0x01, 0x4c, 0x89, 0xe2, 0x48, 0x89,
    0x44, 0x24, 0x38, 0x48, 0x8d, 0x44, 0x24, 0x20, 0x48, 0x63, 0xf9, 0x48,
    0x89, 0x84, 0x24, 0x88, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0xc7,
    0x84, 0x24, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0x90, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xfc, 0x0f, 0x85, 0x45, 0x09, 0x00, 0x00, 0x48, 0x8b,
    0x05, 0x4f, 0x27, 0x00, 0x00, 0x48, 0x83, 0xf8, 0x03, 0x0f, 0x85, 0x2a,
    0x09, 0x00, 0x00, 0x48, 0x8b, 0x05, 0x36, 0x27, 0x00, 0x00, 0x48, 0x83,
    0xf8, 0x0c, 0x0f, 0x85, 0x19, 0x09, 0x00, 0x00, 0x41, 0xba, 0x08, 0x00,
    0x00, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe7, 0xb8,
    0x0e, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe6, 0x4c, 0x89, 0xea, 0x0f, 0x05,
    0x48, 0x89, 0xc2, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xe7, 0x08, 0x00, 0x00,
    0xf6, 0x44, 0x24, 0x19, 0x08, 0x0f, 0x84, 0xdc, 0x08, 0x00, 0x00, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe4, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xdf, 0x48, 0x8d, 0xb4, 0x24, 0xc8, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x0f, 0x09,
    0x00, 0x00, 0x48, 0x8b, 0x8c, 0x24, 0xd0, 0x00, 0x00, 0x00, 0x4d, 0x89,
    0xf8, 0x48, 0xb8, 0xdb, 0x34, 0xb6, 0xd7, 0x82, 0xde, 0x1b, 0x43, 0x48,
    0xc7, 0x44, 0x24, 0x78, 0x00, 0x00, 0x00, 0x00, 0x4c, 0x69, 0xac, 0x24,
    0xc8, 0x00, 0x00, 0x00, 0xe8, 0x03, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24,
    0x80, 0x00, 0x00, 0x00, 0x00, 0x5a, 0x62, 0x02, 0x4c, 0x8d, 0x8c, 0x24,
    0x98, 0x00, 0x00, 0x00, 0x48, 0xf7, 0xe9, 0x48, 0xc1, 0xf9, 0x3f, 0x48,
    0x8d, 0x74, 0x24, 0x38, 0x48, 0x89, 0xe8, 0x48, 0xc7, 0x84, 0x24, 0x98,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xa0,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc1, 0xfa, 0x12, 0x48,
    0x29, 0xca, 0x8b, 0x4c, 0x24, 0x28, 0x49, 0x01, 0xd5, 0x4c, 0x89, 0xe2,
    0x48, 0xd3, 0xe3, 0x83, 0xc1, 0x01, 0x48, 0x89, 0x5c, 0x24, 0x38, 0x48,
    0x63, 0xf9, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x1c, 0x08, 0x00,
    0x00, 0x48, 0x83, 0x7c, 0x24, 0x38, 0x00, 0x0f, 0x85, 0x06, 0x08, 0x00,
    0x00, 0x48, 0x8b, 0x54, 0x24, 0x78, 0x48, 0x0b, 0x94, 0x24, 0x80, 0x00,
    0x00, 0x00, 0x0f, 0x85, 0xe9, 0x07, 0x00, 0x00, 0xbd, 0x01, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe4,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x8d, 0xb4, 0x24, 0xe8, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x0f, 0x85,
    0x35, 0x08, 0x00, 0x00, 0x48, 0x8b, 0xb4, 0x24, 0xf0, 0x00, 0x00, 0x00,
    0x48, 0xb8, 0xdb, 0x34, 0xb6, 0xd7, 0x82, 0xde, 0x1b, 0x43, 0x48, 0x69,
    0x8c, 0x24, 0xe8, 0x00, 0x00, 0x00, 0xe8, 0x03, 0x00, 0x00, 0x48, 0xf7,
    0xee, 0x48, 0xc1, 0xfe, 0x3f, 0x48, 0xc1, 0xfa, 0x12, 0x48, 0x29, 0xf2,
    0x48, 0x01, 0xd1, 0x4c, 0x29, 0xe9, 0x48, 0x83, 0xf9, 0x27, 0x0f, 0x8e,
    0x77, 0x07, 0x00, 0x00, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xf6, 0xb8, 0x0e, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0x48, 0x07, 0x00, 0x00, 0xbb, 0x03, 0x00, 0x00, 0x00, 0x48, 0x63,
    0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0x48, 0x89, 0xd8, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0x17, 0x07, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24,
    0x2c, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xd8, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0xf5, 0x06, 0x00, 0x00, 0xbe, 0x18, 0x25, 0x40, 0x00, 0xba,
    0x25, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xef, 0x0f, 0x05,
    0xb8, 0x16, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89,
    0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xe2,
    0x05, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28, 0x83, 0xf8, 0x02, 0x0f, 0x8e,
    0xcb, 0x05, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24, 0x2c, 0x83, 0xc0, 0x01,
    0x39, 0xc7, 0x0f, 0x85, 0xbb, 0x05, 0x00, 0x00, 0xe8, 0x62, 0x09, 0x00,
    0x00, 0x90, 0xb9, 0x00, 0x41, 0x40, 0x00, 0x48, 0xba, 0x7a, 0x7a, 0x7a,
    0x7a, 0x7a, 0x7a, 0x7a, 0x7a, 0x4c, 0x89, 0xe8, 0x0f, 0x1f, 0x40, 0x00,
    0x48, 0x89, 0x10, 0x48, 0x83, 0xc0, 0x10, 0x48, 0x89, 0x50, 0xf8, 0x48,
    0x39, 0xc1, 0x75, 0xf0, 0x41, 0xbc, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x00, 0x10, 0x00, 0x00,
    0x4c, 0x89, 0xe0, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x49, 0x89, 0xc6, 0x48,
    0x3d, 0x00, 0x10, 0x00, 0x00, 0x0f, 0x85, 0x4a, 0x06, 0x00, 0x00, 0x8b,
    0x44, 0x24, 0x2c, 0xbb, 0x07, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0xc7, 0x44, 0x24, 0x34, 0x04, 0x01, 0x34, 0x12, 0x45, 0x31,
    0xc9, 0x31, 0xd2, 0x4c, 0x89, 0xe6, 0x89, 0x44, 0x24, 0x30, 0x48, 0x8d,
    0x7c, 0x24, 0x30, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x89, 0xc5, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0x07, 0x06, 0x00, 0x00, 0x66, 0x83, 0x7c, 0x24,
    0x36, 0x00, 0x0f, 0x85, 0xfb, 0x05, 0x00, 0x00, 0x8b, 0x44, 0x24, 0x28,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xc7, 0x44, 0x24,
    0x34, 0x41, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x30, 0x48, 0x89,
    0xea, 0x89, 0x44, 0x24, 0x30, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x49, 0x89,
    0xc4, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0xbe, 0x05, 0x00, 0x00, 0x66,
    0x83, 0x7c, 0x24, 0x36, 0x41, 0x0f, 0x85, 0xb2, 0x05, 0x00, 0x00, 0x48,
    0x63, 0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xf2, 0x0f, 0x05,
    0x48, 0x3d, 0x00, 0x10, 0x00, 0x00, 0x0f, 0x85, 0x83, 0x05, 0x00, 0x00,
    0x80, 0x3d, 0xfd, 0x13, 0x00, 0x00, 0x7a, 0x0f, 0x85, 0x76, 0x05, 0x00,
    0x00, 0x80, 0x3d, 0xef, 0x23, 0x00, 0x00, 0x7a, 0x0f, 0x85, 0x69, 0x05,
    0x00, 0x00, 0x8b, 0x44, 0x24, 0x2c, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xc7, 0x44, 0x24, 0x34, 0x04, 0x01, 0x00, 0x00, 0x48,
    0x8d, 0x7c, 0x24, 0x30, 0x4c, 0x89, 0xe6, 0x48, 0x89, 0xea, 0x89, 0x44,
    0x24, 0x30, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x0f,
    0x85, 0x2c, 0x05, 0x00, 0x00, 0x66, 0x81, 0x7c, 0x24, 0x36, 0x04, 0x01,
    0x0f, 0x85, 0x1f, 0x05, 0x00, 0x00, 0xbb, 0x03, 0x00, 0x00, 0x00, 0x31,
    0xd2, 0x48, 0x63, 0x7c, 0x24, 0x28, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48,
    0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xec, 0x04, 0x00, 0x00, 0x48,
    0x63, 0x7c, 0x24, 0x2c, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc3,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xca, 0x04, 0x00, 0x00, 0x41, 0xbc, 0x01,
    0x00, 0x00, 0x00, 0xbe, 0x57, 0x24, 0x40, 0x00, 0xba, 0x1c, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xe0, 0x4c, 0x89, 0xe7, 0x0f, 0x05, 0xbd, 0x07, 0x00,
    0x00, 0x00, 0xbe, 0x41, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89,
    0xda, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85,
    0x89, 0x04, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xf2, 0x0f, 0x85, 0x64, 0x04, 0x00, 0x00, 0xbd, 0x0f, 0x01, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xde, 0x48, 0xc7, 0x44,
    0x24, 0x78, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb8, 0x08, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xe8, 0x4c, 0x89, 0xfa, 0x48, 0xc7, 0x84, 0x24, 0x80, 0x00,
    0x00, 0x00, 0x00, 0xca, 0x9a, 0x3b, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea,
    0x0f, 0x85, 0x1f, 0x04, 0x00, 0x00, 0x4c, 0x8d, 0x54, 0x24, 0x20, 0x45,
    0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xda, 0x41, 0xb8, 0x07, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85, 0xa5, 0x03,
    0x00, 0x00, 0xbd, 0x17, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, 0x48,
    0x89, 0xe8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85, 0x77, 0x03,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x38, 0x00, 0x02, 0x00, 0x00, 0x45,
    0x31, 0xd2, 0x4c, 0x8d, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xc9, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0x8d, 0x74,
    0x24, 0x38, 0x48, 0xc7, 0x44, 0x24, 0x40, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xd0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf7, 0x0f, 0x85, 0x1c, 0x03, 0x00, 0x00, 0x45,
    0x31, 0xd2, 0x4d, 0x89, 0xf8, 0x45, 0x31, 0xc9, 0xb8, 0x0e, 0x01, 0x00,
    0x00, 0x48, 0xc7, 0x44, 0x24, 0x78, 0xff, 0xff, 0xff, 0xff, 0x48, 0x89,
    0xdf, 0x48, 0x89, 0xde, 0x48, 0xc7, 0x84, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85,
    0xdd, 0x02, 0x00, 0x00, 0x31, 0xdb, 0x48, 0x8d, 0x44, 0x24, 0x20, 0x45,
    0x31, 0xd2, 0x48, 0xc7, 0x84, 0x24, 0xf0, 0x00, 0x00, 0x00, 0x07, 0x00,
    0x00, 0x00, 0x48, 0x89, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xdf, 0xb8, 0x0e, 0x01, 0x00, 0x00, 0x4c, 0x8d, 0x8c, 0x24, 0xe8, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x78, 0x00, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xde, 0x48, 0x89, 0xda, 0x48, 0xc7, 0x84, 0x24, 0x80, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f,
    0x85, 0x7e, 0x02, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0x40, 0x25, 0x40, 0x00,
    0xba, 0x22, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc7, 0x0f, 0x05, 0xb8, 0x3c,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x48, 0x81, 0xc4, 0x08, 0x01, 0x00, 0x00, 0x5b, 0x5d, 0x41,
    0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3, 0xb8, 0x01, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x63,
    0xf9, 0xbe, 0x53, 0x24, 0x40, 0x00, 0x48, 0x89, 0xc2, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0x01, 0x0f, 0x85, 0xee, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x8b, 0x4c,
    0x24, 0x2c, 0xe9, 0xb3, 0xf0, 0xff, 0xff, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef,
    0x4c, 0x89, 0xe6, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0xb4, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89,
    0xde, 0x0f, 0x05, 0xe9, 0x8b, 0xf4, 0xff, 0xff, 0x45, 0x31, 0xd2, 0x41,
    0xb8, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xdf, 0xb8,
    0x0f, 0x01, 0x00, 0x00, 0x48, 0x89, 0xde, 0x48, 0x8d, 0x94, 0x24, 0xe8,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xf0, 0x00, 0x00, 0x00, 0x80,
    0xf0, 0xfa, 0x02, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75, 0x65, 0x48, 0x8b,
    0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x0b, 0x84, 0x24, 0xf0, 0x00,
    0x00, 0x00, 0x75, 0x5d, 0x48, 0x63, 0x7c, 0x24, 0x2c, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0x55, 0x24, 0x40, 0x00, 0x48,
    0x89, 0xe8, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x75,
    0x46, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3c,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0xe9, 0x99, 0xf1, 0xff, 0xff, 0xbf, 0x7d, 0x00, 0x00, 0x00,
    0xe8, 0x17, 0x03, 0x00, 0x00, 0xbf, 0x95, 0x00, 0x00, 0x00, 0xe8, 0x0d,
    0x03, 0x00, 0x00, 0xbf, 0x88, 0x00, 0x00, 0x00, 0xe8, 0x03, 0x03, 0x00,
    0x00, 0xbf, 0x89, 0x00, 0x00, 0x00, 0xe8, 0xf9, 0x02, 0x00, 0x00, 0xbf,
    0x8a, 0x00, 0x00, 0x00, 0xe8, 0xef, 0x02, 0x00, 0x00, 0xbf, 0x94, 0x00,
    0x00, 0x00, 0xe8, 0xe5, 0x02, 0x00, 0x00, 0xbf, 0x78, 0x00, 0x00, 0x00,
    0xe8, 0xdb, 0x02, 0x00, 0x00, 0xbf, 0x93, 0x00, 0x00, 0x00, 0xe8, 0xd1,
    0x02, 0x00, 0x00, 0xbf, 0x92, 0x00, 0x00, 0x00, 0xe8, 0xc7, 0x02, 0x00,
    0x00, 0xbf, 0x91, 0x00, 0x00, 0x00, 0xe8, 0xbd, 0x02, 0x00, 0x00, 0xbf,
    0x90, 0x00, 0x00, 0x00, 0xe8, 0xb3, 0x02, 0x00, 0x00, 0xbf, 0x96, 0x00,
    0x00, 0x00, 0xe8, 0xa9, 0x02, 0x00, 0x00, 0xbf, 0x8b, 0x00, 0x00, 0x00,
    0xe8, 0x9f, 0x02, 0x00, 0x00, 0xbf, 0x87, 0x00, 0x00, 0x00, 0xe8, 0x95,
    0x02, 0x00, 0x00, 0xbf, 0x86, 0x00, 0x00, 0x00, 0xe8, 0x8b, 0x02, 0x00,
    0x00, 0xbf, 0x8f, 0x00, 0x00, 0x00, 0xe8, 0x81, 0x02, 0x00, 0x00, 0xbf,
    0x8e, 0x00, 0x00, 0x00, 0xe8, 0x77, 0x02, 0x00, 0x00, 0xbf, 0x8d, 0x00,
    0x00, 0x00, 0xe8, 0x6d, 0x02, 0x00, 0x00, 0xbf, 0x8c, 0x00, 0x00, 0x00,
    0xe8, 0x63, 0x02, 0x00, 0x00, 0xbf, 0x85, 0x00, 0x00, 0x00, 0xe8, 0x59,
    0x02, 0x00, 0x00, 0xbf, 0x84, 0x00, 0x00, 0x00, 0xe8, 0x4f, 0x02, 0x00,
    0x00, 0xbf, 0x83, 0x00, 0x00, 0x00, 0xe8, 0x45, 0x02, 0x00, 0x00, 0xbf,
    0x82, 0x00, 0x00, 0x00, 0xe8, 0x3b, 0x02, 0x00, 0x00, 0xbf, 0x81, 0x00,
    0x00, 0x00, 0xe8, 0x31, 0x02, 0x00, 0x00, 0xbf, 0x80, 0x00, 0x00, 0x00,
    0xe8, 0x27, 0x02, 0x00, 0x00, 0xbf, 0x7f, 0x00, 0x00, 0x00, 0xe8, 0x1d,
    0x02, 0x00, 0x00, 0xbf, 0x7e, 0x00, 0x00, 0x00, 0xe8, 0x13, 0x02, 0x00,
    0x00, 0xbf, 0x7c, 0x00, 0x00, 0x00, 0xe8, 0x09, 0x02, 0x00, 0x00, 0xbf,
    0x7b, 0x00, 0x00, 0x00, 0xe8, 0xff, 0x01, 0x00, 0x00, 0xbf, 0x7a, 0x00,
    0x00, 0x00, 0xe8, 0xf5, 0x01, 0x00, 0x00, 0xbf, 0xc2, 0x00, 0x00, 0x00,
    0xe8, 0xeb, 0x01, 0x00, 0x00, 0xbf, 0xc1, 0x00, 0x00, 0x00, 0xe8, 0xe1,
    0x01, 0x00, 0x00, 0xbf, 0xc0, 0x00, 0x00, 0x00, 0xe8, 0xd7, 0x01, 0x00,
    0x00, 0xbf, 0xbf, 0x00, 0x00, 0x00, 0xe8, 0xcd, 0x01, 0x00, 0x00, 0xbf,
    0xbe, 0x00, 0x00, 0x00, 0xe8, 0xc3, 0x01, 0x00, 0x00, 0xbf, 0x9e, 0x00,
    0x00, 0x00, 0xe8, 0xb9, 0x01, 0x00, 0x00, 0xbf, 0x9d, 0x00, 0x00, 0x00,
    0xe8, 0xaf, 0x01, 0x00, 0x00, 0xbf, 0x9c, 0x00, 0x00, 0x00, 0xe8, 0xa5,
    0x01, 0x00, 0x00, 0xbf, 0x9b, 0x00, 0x00, 0x00, 0xe8, 0x9b, 0x01, 0x00,
    0x00, 0xbf, 0x9a, 0x00, 0x00, 0x00, 0xe8, 0x91, 0x01, 0x00, 0x00, 0xbf,
    0x99, 0x00, 0x00, 0x00, 0xe8, 0x87, 0x01, 0x00, 0x00, 0xbf, 0x98, 0x00,
    0x00, 0x00, 0xe8, 0x7d, 0x01, 0x00, 0x00, 0xbf, 0x97, 0x00, 0x00, 0x00,
    0xe8, 0x73, 0x01, 0x00, 0x00, 0xbf, 0xbd, 0x00, 0x00, 0x00, 0xe8, 0x69,
    0x01, 0x00, 0x00, 0xbf, 0xbc, 0x00, 0x00, 0x00, 0xe8, 0x5f, 0x01, 0x00,
    0x00, 0xbf, 0xbb, 0x00, 0x00, 0x00, 0xe8, 0x55, 0x01, 0x00, 0x00, 0xbf,
    0xba, 0x00, 0x00, 0x00, 0xe8, 0x4b, 0x01, 0x00, 0x00, 0xbf, 0xb9, 0x00,
    0x00, 0x00, 0xe8, 0x41, 0x01, 0x00, 0x00, 0xbf, 0xb8, 0x00, 0x00, 0x00,
    0xe8, 0x37, 0x01, 0x00, 0x00, 0xbf, 0xb7, 0x00, 0x00, 0x00, 0xe8, 0x2d,
    0x01, 0x00, 0x00, 0xbf, 0xb6, 0x00, 0x00, 0x00, 0xe8, 0x23, 0x01, 0x00,
    0x00, 0xbf, 0xb5, 0x00, 0x00, 0x00, 0xe8, 0x19, 0x01, 0x00, 0x00, 0xbf,
    0xb4, 0x00, 0x00, 0x00, 0xe8, 0x0f, 0x01, 0x00, 0x00, 0xbf, 0xb3, 0x00,
    0x00, 0x00, 0xe8, 0x05, 0x01, 0x00, 0x00, 0xbf, 0xb2, 0x00, 0x00, 0x00,
    0xe8, 0xfb, 0x00, 0x00, 0x00, 0xbf, 0xb1, 0x00, 0x00, 0x00, 0xe8, 0xf1,
    0x00, 0x00, 0x00, 0xbf, 0xb0, 0x00, 0x00, 0x00, 0xe8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0xaf, 0x00, 0x00, 0x00, 0xe8, 0xdd, 0x00, 0x00, 0x00, 0xbf,
    0xae, 0x00, 0x00, 0x00, 0xe8, 0xd3, 0x00, 0x00, 0x00, 0xbf, 0xad, 0x00,
    0x00, 0x00, 0xe8, 0xc9, 0x00, 0x00, 0x00, 0xbf, 0xac, 0x00, 0x00, 0x00,
    0xe8, 0xbf, 0x00, 0x00, 0x00, 0xbf, 0xab, 0x00, 0x00, 0x00, 0xe8, 0xb5,
    0x00, 0x00, 0x00, 0xbf, 0xaa, 0x00, 0x00, 0x00, 0xe8, 0xab, 0x00, 0x00,
    0x00, 0xbf, 0xa9, 0x00, 0x00, 0x00, 0xe8, 0xa1, 0x00, 0x00, 0x00, 0xbf,
    0xa8, 0x00, 0x00, 0x00, 0xe8, 0x97, 0x00, 0x00, 0x00, 0xbf, 0xa7, 0x00,
    0x00, 0x00, 0xe8, 0x8d, 0x00, 0x00, 0x00, 0xbf, 0xa6, 0x00, 0x00, 0x00,
    0xe8, 0x83, 0x00, 0x00, 0x00, 0xbf, 0x79, 0x00, 0x00, 0x00, 0xe8, 0x79,
    0x00, 0x00, 0x00, 0xbf, 0xa5, 0x00, 0x00, 0x00, 0xe8, 0x6f, 0x00, 0x00,
    0x00, 0xbf, 0xa4, 0x00, 0x00, 0x00, 0xe8, 0x65, 0x00, 0x00, 0x00, 0xbf,
    0xa3, 0x00, 0x00, 0x00, 0xe8, 0x5b, 0x00, 0x00, 0x00, 0xbf, 0xa2, 0x00,
    0x00, 0x00, 0xe8, 0x51, 0x00, 0x00, 0x00, 0xbf, 0xa1, 0x00, 0x00, 0x00,
    0xe8, 0x47, 0x00, 0x00, 0x00, 0xbf, 0xa0, 0x00, 0x00, 0x00, 0xe8, 0x3d,
    0x00, 0x00, 0x00, 0xbf, 0x9f, 0x00, 0x00, 0x00, 0xe8, 0x33, 0x00, 0x00,
    0x00, 0x0f, 0x1f, 0x00, 0xf3, 0x0f, 0x1e, 0xfa, 0x48, 0x8b, 0x05, 0x6d,
    0x1d, 0x00, 0x00, 0x48, 0x83, 0xc0, 0x01, 0x48, 0x89, 0x05, 0x62, 0x1d,
    0x00, 0x00, 0x48, 0x89, 0x3d, 0x53, 0x1d, 0x00, 0x00, 0xc3, 0x66, 0x90,
    0xf3, 0x0f, 0x1e, 0xfa, 0x48, 0xc7, 0xc0, 0x0f, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x0f, 0x0b, 0x90, 0x31, 0xd2, 0x48, 0x63, 0xff, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xf3, 0x0f, 0x1e, 0xfa, 0x48, 0x89, 0xf8, 0x48, 0x89, 0xf9, 0x48, 0x8d,
    0x3c, 0x3a, 0x41, 0x89, 0xf0, 0x48, 0x85, 0xd2, 0x74, 0x2a, 0x48, 0x89,
    0xfa, 0x48, 0x29, 0xc2, 0x83, 0xe2, 0x01, 0x74, 0x0f, 0x48, 0x8d, 0x48,
    0x01, 0x40, 0x88, 0x30, 0x48, 0x39, 0xf9, 0x74, 0x14, 0x0f, 0x1f, 0x00,
    0x44, 0x88, 0x01, 0x48, 0x83, 0xc1, 0x02, 0x44, 0x88, 0x41, 0xff, 0x48,
    0x39, 0xf9, 0x75, 0xf0, 0xc3, 0xc3, 0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x1f, 0x00, 0xf3, 0x0f, 0x1e, 0xfa,
    0x48, 0x89, 0xf8, 0x48, 0x85, 0xd2, 0x74, 0x16, 0x31, 0xc9, 0x66, 0x90,
    0x44, 0x0f, 0xb6, 0x04, 0x0e, 0x44, 0x88, 0x04, 0x08, 0x48, 0x83, 0xc1,
    0x01, 0x48, 0x39, 0xca, 0x75, 0xee, 0xc3, 0x78, 0x00, 0x79, 0x00, 0x46,
    0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x6f, 0x6c,
    0x6c, 0x20, 0x66, 0x75, 0x6c, 0x6c, 0x20, 0x70, 0x69, 0x70, 0x65, 0x20,
    0x4f, 0x4b, 0x0a, 0x00, 0x0f, 0x1f, 0x40, 0x00, 0x46, 0x65, 0x72, 0x72,
    0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x6f, 0x6c, 0x6c, 0x20, 0x62,
    0x6c, 0x6f, 0x63, 0x6b, 0x69, 0x6e, 0x67, 0x20, 0x77, 0x61, 0x6b, 0x65,
    0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x73, 0x65,
    0x6c, 0x65, 0x63, 0x74, 0x20, 0x62, 0x6c, 0x6f, 0x63, 0x6b, 0x69, 0x6e,
    0x67, 0x20, 0x77, 0x61, 0x6b, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x70, 0x6f, 0x6c, 0x6c, 0x20, 0x73, 0x69, 0x67, 0x6e, 0x61,
    0x6c, 0x20, 0x45, 0x49, 0x4e, 0x54, 0x52, 0x20, 0x72, 0x65, 0x73, 0x74,
    0x61, 0x72, 0x74, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x46, 0x65, 0x72, 0x72,
    0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x70, 0x6f, 0x6c, 0x6c, 0x20,
    0x73, 0x69, 0x67, 0x6d, 0x61, 0x73, 0x6b, 0x20, 0x45, 0x49, 0x4e, 0x54,
    0x52, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x70, 0x73,
    0x65, 0x6c, 0x65, 0x63, 0x74, 0x20, 0x73, 0x69, 0x67, 0x6d, 0x61, 0x73,
    0x6b, 0x20, 0x74, 0x69, 0x6d, 0x65, 0x6f, 0x75, 0x74, 0x20, 0x4f, 0x4b,
    0x0a, 0x00, 0x00, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x72, 0x65, 0x61, 0x64, 0x69, 0x6e, 0x65, 0x73, 0x73, 0x20,
    0x76, 0x61, 0x6c, 0x69, 0x64, 0x61, 0x74, 0x69, 0x6f, 0x6e, 0x20, 0x4f,
    0x4b, 0x0a, 0x00, 0x41, 0xbd, 0x00, 0x31, 0x40, 0x00, 0x8b, 0x7c, 0x24,
    0x34, 0xbe, 0x07, 0x04, 0x00, 0x00, 0xba, 0x00, 0x10, 0x00, 0x00, 0xb8,
    0x48, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0x10, 0x00, 0x00,
    0x75, 0x01, 0xc3, 0xe9, 0x2b, 0xfc, 0xff, 0xff,
];

const MAX_PROCS: usize = 8;
const MAX_PROC_PAGES: usize = 8;
const SIGSEGV: i32 = 11;
const WNOHANG: u64 = 1;
const WUNTRACED: u64 = 2;
const WCONTINUED: u64 = 8;

/// Unit-024: signals. Linux signal numbers and dispositions:
/// 1 SIGHUP, 2 SIGINT, 3 SIGQUIT, 4 SIGILL, 5 SIGTRAP,
/// 6 SIGABRT, 7 SIGBUS, 8 SIGFPE, 9 SIGKILL, 10 SIGUSR1,
/// 11 SIGSEGV, 12 SIGUSR2, 13 SIGPIPE, 14 SIGALRM, 15 SIGTERM,
/// 16 SIGSTKFLT, 17 SIGCHLD, 18 SIGCONT, 19 SIGSTOP,
/// 20 SIGTSTP, 21 SIGTTIN, 22 SIGTTOU, 23 SIGURG, 24 SIGXCPU,
/// 25 SIGXFSZ, 26 SIGVTALRM, 27 SIGPROF, 28 SIGWINCH,
/// 29 SIGIO, 30 SIGPWR, 31 SIGSYS. Standard signals do not
/// queue: a pending bit per signal is the whole queue, as on
/// Linux. SIGKILL and SIGSTOP can never be caught, blocked or
/// ignored.
const SIGKILL: u64 = 9;
const SIGCHLD: u64 = 17;
const SIGCONT: u64 = 18;
const SIGSTOP: u64 = 19;
const SIG_DFL: u64 = 0;
const SIG_IGN: u64 = 1;
const SA_NOCLDSTOP: u64 = 1;
const SA_NOCLDWAIT: u64 = 2;
const SA_RESTORER: u64 = 0x0400_0000;
const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
/// Magic at offset 8 of a signal frame, checked by rt_sigreturn
/// so a forged return is SIGSEGV, not a context the user chose.
const SIGNAL_FRAME_MAGIC: u64 = 0x4645_5252_554d_5347; // "FERRUMSG".

/// Bit for signal `sig` in a pending/blocked mask.
const fn sig_bit(sig: u64) -> u64 {
    1u64 << (sig - 1)
}

/// Default action of a signal with no handler: 0 terminate,
/// 1 ignore, 2 stop. SIGCHLD, SIGURG and SIGWINCH are ignored
/// by default; the stop signals stop; SIGCONT resumes (and is
/// otherwise ignored); everything else terminates, core-dump
/// signals included (no core file is written).
const fn sig_default_action(sig: u64) -> u8 {
    match sig {
        17 | 18 | 23 | 28 => 1,
        19..=22 => 2,
        _ => 0,
    }
}

/// A saved ring-3 context. The layout is a contract with the
/// syscall entry stub, which fills ferrum_saved_context at these
/// offsets, and with run_user_context, which reads them back.
#[repr(C)]
#[derive(Clone, Copy)]
struct UserContext {
    rip: u64,
    rsp: u64,
    rflags: u64,
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    rbp: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
}

impl UserContext {
    const fn empty() -> Self {
        UserContext {
            rip: 0,
            rsp: 0,
            rflags: 0,
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi: 0,
            rdi: 0,
            rbp: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcState {
    Unused,
    Runnable,
    Waiting,
    Stopped,
    Zombie,
}

/// One user page of a process snapshot: where it maps and the
/// leaf permission bits (writable, NX) it maps with.
#[derive(Clone, Copy)]
struct ProcPage {
    va: u64,
    flags: u64,
}

/// One process. The address space itself lives in PROC_FRAMES;
/// this holds the page list, the saved context, the descriptor
/// table and directory fork duplicates, and the pending wait.
#[derive(Clone, Copy)]
struct Process {
    state: ProcState,
    pid: u64,
    ppid: u64,
    pgid: u64,
    status: i32,
    context: UserContext,
    page_count: usize,
    pages: [ProcPage; MAX_PROC_PAGES],
    fds: [i32; SYS_MAX_FDS],
    fd_cloexec: [bool; SYS_MAX_FDS],
    cwd: [u8; SYS_PATH_MAX],
    cwd_len: usize,
    /// A blocked read or write (unit-025): the descriptor,
    /// buffer and count to retry when a peer acts, and how
    /// much of a large write already went through.
    pending_io: bool,
    io_is_write: bool,
    io_fd: u64,
    io_buf: u64,
    io_count: usize,
    io_done: usize,
    /// A blocked readiness call (unit-026): poll/ppoll or
    /// select/pselect6, the descriptor count, where the
    /// results land, the timeout deadline in ticks and where
    /// the remaining time is written back, and the signal
    /// mask ppoll/pselect6 swapped in for the wait (restored
    /// when the call completes, times out or is interrupted).
    /// The copied-in poll entries and select masks live in
    /// READY_POLL / READY_SELECT, indexed by process slot.
    pending_ready: bool,
    ready_is_select: bool,
    /// A blocked epoll_wait/epoll_pwait (unit-027) reuses the
    /// readiness wait: the instance, the result array in
    /// `ready_ptr` and its capacity. The deadline and the
    /// pwait mask swap are the shared fields below.
    ready_is_epoll: bool,
    ready_epoll_inst: usize,
    ready_maxevents: usize,
    ready_nfds: u64,
    ready_ptr: u64,
    ready_set_ptrs: [u64; 3],
    ready_bad_high: bool,
    ready_has_deadline: bool,
    ready_deadline: u64,
    ready_timeout_ptr: u64,
    ready_timeout_is_timeval: bool,
    ready_original_ns: u64,
    ready_mask_swapped: bool,
    ready_saved_mask: u64,
    wait_pid: i64,
    wait_status: u64,
    wait_options: u64,
    wait_rusage: u64,
    pending_wait: bool,
    /// Signal state (unit-024): one disposition per signal
    /// (SIG_DFL, SIG_IGN or a handler address), the blocked and
    /// pending masks, and whether a stop/continue still has to
    /// be reported to a WUNTRACED/WCONTINUED wait.
    handlers: [u64; 32],
    sa_flags: [u64; 32],
    sa_restorer: [u64; 32],
    sa_mask: [u64; 32],
    blocked: u64,
    pending: u64,
    /// Siginfo of each pending signal (unit-031), for
    /// signalfd reads: the si_code, sender pid and status
    /// (the SIGCHLD exit code or signal). Standard signals
    /// coalesce, so the first sender's info is kept while
    /// the signal stays pending, as on Linux.
    sig_code: [i32; 32],
    sig_pid: [u64; 32],
    sig_status: [i32; 32],
    pending_pause: bool,
    stopped_reported: bool,
    continued_pending: bool,
    /// Set by sched_yield: skipped once while another process
    /// is runnable, so a yielding parent lets its child run.
    yielded: bool,
}

impl Process {
    const fn empty() -> Self {
        Process {
            state: ProcState::Unused,
            pid: 0,
            ppid: 0,
            pgid: 0,
            status: 0,
            context: UserContext::empty(),
            page_count: 0,
            pages: [ProcPage { va: 0, flags: 0 }; MAX_PROC_PAGES],
            fds: [-1; SYS_MAX_FDS],
            fd_cloexec: [false; SYS_MAX_FDS],
            cwd: [0; SYS_PATH_MAX],
            cwd_len: 1,
            pending_io: false,
            io_is_write: false,
            io_fd: 0,
            io_buf: 0,
            io_count: 0,
            io_done: 0,
            pending_ready: false,
            ready_is_select: false,
            ready_is_epoll: false,
            ready_epoll_inst: 0,
            ready_maxevents: 0,
            ready_nfds: 0,
            ready_ptr: 0,
            ready_set_ptrs: [0; 3],
            ready_bad_high: false,
            ready_has_deadline: false,
            ready_deadline: 0,
            ready_timeout_ptr: 0,
            ready_timeout_is_timeval: false,
            ready_original_ns: 0,
            ready_mask_swapped: false,
            ready_saved_mask: 0,
            wait_pid: -1,
            wait_status: 0,
            wait_options: 0,
            wait_rusage: 0,
            pending_wait: false,
            handlers: [SIG_DFL; 32],
            sa_flags: [0; 32],
            sa_restorer: [0; 32],
            sa_mask: [0; 32],
            blocked: 0,
            pending: 0,
            sig_code: [0; 32],
            sig_pid: [0; 32],
            sig_status: [0; 32],
            pending_pause: false,
            stopped_reported: true,
            continued_pending: false,
            yielded: false,
        }
    }
}

static mut PROCESSES: [Process; MAX_PROCS] = [Process::empty(); MAX_PROCS];
static mut PROC_FRAMES: [[TestFrame; MAX_PROC_PAGES]; MAX_PROCS] =
    [const { [const { TestFrame([0; 4096]) }; MAX_PROC_PAGES] }; MAX_PROCS];
static mut NEXT_PID: u64 = 2;

/// Copied-in readiness inputs (unit-026), one set per process
/// slot: the poll entries, or the first word of each select
/// set (a set bit at or above 64 is -EBADF before the call
/// can block, so no later word is ever needed again).
static mut READY_POLL: [[PollEntry; MAX_POLL_FDS]; MAX_PROCS] =
    [[PollEntry::empty(); MAX_POLL_FDS]; MAX_PROCS];
static mut READY_SELECT: [[u64; 3]; MAX_PROCS] = [[0; 3]; MAX_PROCS];

/// Snapshot the live user address space, descriptor table and
/// current directory into process `idx`. Every user leaf in the
/// page tables is copied, so later writes by another process
/// cannot reach this snapshot.
///
/// # Safety
/// Interrupts off, no user program running, and the user page
/// tables must hold `idx`'s address space.
unsafe fn capture_process(idx: usize) -> bool {
    fn walk(table: *const u64, level: u32, base: u64, idx: usize, count: &mut usize) -> bool {
        // SAFETY: the tables walked are FerrumOS statics or loader
        // pool tables, identity-mapped; entries are read volatile
        // and only followed when present and not a huge leaf.
        unsafe {
            for i in 0..512u64 {
                let entry = table.add(i as usize).read_volatile();
                if entry & PAGE_PRESENT == 0 {
                    continue;
                }
                let va = base | (i << (12 + 9 * (level - 1)));
                if level == 1 {
                    if entry & PAGE_USER == 0 {
                        continue;
                    }
                    if *count >= MAX_PROC_PAGES {
                        return false;
                    }
                    let frame = (entry & 0x000F_FFFF_FFFF_F000) as *const u8;
                    let dest = core::ptr::addr_of_mut!(PROC_FRAMES[idx][*count].0)
                        as *mut u8;
                    core::ptr::copy_nonoverlapping(frame, dest, 4096);
                    let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                    proc.pages[*count] = ProcPage {
                        va,
                        flags: entry & (PAGE_WRITABLE | PAGE_NX),
                    };
                    *count += 1;
                } else if entry & PAGE_HUGE == 0 {
                    let next = (entry & 0x000F_FFFF_FFFF_F000) as *const u64;
                    if !walk(next, level - 1, va, idx, count) {
                        return false;
                    }
                }
            }
            true
        }
    }
    // SAFETY: the caller guarantees the live tables are idx's.
    unsafe {
        let mut count = 0usize;
        let pml4 = core::ptr::addr_of!(USER_PML4.entries) as *const u64;
        if !walk(pml4, 4, 0, idx, &mut count) {
            return false;
        }
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        proc.page_count = count;
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        proc.fds = state.fds;
        proc.fd_cloexec = state.fd_cloexec;
        proc.cwd = state.cwd;
        proc.cwd_len = state.cwd_len;
        true
    }
}

/// Rebuild process `idx`'s address space from its snapshot and
/// install its descriptor table, directory and identity.
///
/// # Safety
/// Interrupts off and no user program running.
unsafe fn restore_process(idx: usize) -> bool {
    // SAFETY: the caller guarantees interrupts off; frames and
    // tables come from the loader pools, snapshot bytes from
    // PROC_FRAMES, both FerrumOS statics.
    unsafe {
        reset_user_address_space();
        let proc = *core::ptr::addr_of!(PROCESSES[idx]);
        for page in 0..proc.page_count {
            let Some(frame) = alloc_user_frame() else {
                return false;
            };
            let src = core::ptr::addr_of!(PROC_FRAMES[idx][page].0) as *const u8;
            core::ptr::copy_nonoverlapping(src, frame, 4096);
            if map_user_page(proc.pages[page].va, frame as u64, proc.pages[page].flags)
                .is_err()
            {
                return false;
            }
        }
        let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
        state.fds = proc.fds;
        state.fd_cloexec = proc.fd_cloexec;
        state.cwd = proc.cwd;
        state.cwd_len = proc.cwd_len;
        core::ptr::addr_of_mut!(CURRENT_PID).write_volatile(proc.pid);
        core::ptr::addr_of_mut!(CURRENT_PPID).write_volatile(proc.ppid);
        true
    }
}

/// Copy bytes out of the live user address space through its
/// page tables. The scheduler runs on kernel tables, so a user
/// virtual address must be translated, never dereferenced.
fn read_user_bytes(va: u64, out: &mut [u8]) -> bool {
    for (i, byte) in out.iter_mut().enumerate() {
        let at = va + i as u64;
        let Some(leaf) = user_leaf(at) else {
            return false;
        };
        if leaf & PAGE_USER == 0 {
            return false;
        }
        let frame = (leaf & 0x000F_FFFF_FFFF_F000) as *const u8;
        // SAFETY: the leaf names a loader-owned frame,
        // identity-mapped, and the offset is inside it.
        *byte = unsafe { frame.add((at & 0xFFF) as usize).read() };
    }
    true
}

/// Copy bytes into the live user address space, writable pages
/// only, through its page tables.
fn write_user_bytes(va: u64, bytes: &[u8]) -> bool {
    for (i, byte) in bytes.iter().enumerate() {
        let at = va + i as u64;
        let Some(leaf) = user_leaf(at) else {
            return false;
        };
        if leaf & PAGE_USER == 0 || leaf & PAGE_WRITABLE == 0 {
            return false;
        }
        let frame = (leaf & 0x000F_FFFF_FFFF_F000) as *mut u8;
        // SAFETY: the leaf names a writable loader-owned frame,
        // identity-mapped, and the offset is inside it.
        unsafe { frame.add((at & 0xFFF) as usize).write(*byte) };
    }
    true
}

/// Copy a NUL-terminated string out of user memory.
fn read_user_cstr(va: u64, out: &mut [u8]) -> Result<usize, i64> {
    if va == 0 {
        return Err(-EFAULT);
    }
    let mut len = 0;
    loop {
        let mut byte = [0u8; 1];
        if !read_user_bytes(va + len as u64, &mut byte) {
            return Err(-EFAULT);
        }
        if byte[0] == 0 {
            return Ok(len);
        }
        if len >= out.len() {
            return Err(-ENAMETOOLONG);
        }
        out[len] = byte[0];
        len += 1;
    }
}

/// Copy an execve argv/envp array (NULL-terminated pointers to
/// strings) out of user memory. A NULL array is an empty list,
/// as on Linux. At most eight strings of 63 bytes: more is
/// -E2BIG, a bad pointer is -EFAULT.
fn copy_string_array(
    array: u64,
    storage: &mut [[u8; 64]; 8],
    lens: &mut [usize; 8],
) -> Result<usize, i64> {
    if array == 0 {
        return Ok(0);
    }
    let mut count = 0;
    loop {
        let Some(ptr) = read_user_u64(array + (count as u64) * 8) else {
            return Err(-EFAULT);
        };
        if ptr == 0 {
            return Ok(count);
        }
        if count >= 8 {
            return Err(-E2BIG);
        }
        lens[count] = read_user_cstr(ptr, &mut storage[count][..63])
            .map_err(|err| if err == -ENAMETOOLONG { -E2BIG } else { err })?;
        count += 1;
    }
}

/// True when `child` is one the wait in `waiter` asks for:
/// pid > 0 that child, -1 any child, 0 the waiter's process
/// group, < -1 that process group, exactly as wait4 defines.
fn wait_matches(waiter: &Process, child: &Process) -> bool {
    if child.state == ProcState::Unused || child.ppid != waiter.pid {
        return false;
    }
    match waiter.wait_pid {
        -1 => true,
        0 => child.pgid == waiter.pgid,
        pid if pid > 0 => child.pid == pid as u64,
        pid => child.pgid == (-pid) as u64,
    }
}


/// Lowest pending signal that is not blocked, the order Linux
/// delivers standard signals in.
fn deliverable_signal(proc: &Process) -> Option<u64> {
    let ready = proc.pending & !proc.blocked;
    if ready == 0 {
        None
    } else {
        Some(u64::from(ready.trailing_zeros()) + 1)
    }
}

/// True when delivering `sig` would do something a blocked
/// wait/pause must wake for: a handler, termination or a stop.
/// Ignored and default-ignored signals never wake a sleeper.
fn signal_wakes(proc: &Process, sig: u64) -> bool {
    match proc.handlers[sig as usize] {
        SIG_IGN => false,
        SIG_DFL => sig_default_action(sig) != 1,
        _ => true,
    }
}

/// Send signal `sig` to process `idx`: set its pending bit
/// (keeping the first sender's siginfo while it stays
/// pending, as standard signals coalesce), move the
/// readiness generation of every signalfd whose mask
/// includes a newly pending signal, and wake it when Linux
/// would. Blocked readers and readiness waiters always
/// wake to re-try, because a blocked signal is exactly
/// what a signalfd read or poll is waiting for (unit-031);
/// a waiter whose condition is still unmet parks again.
/// SIGCONT also clears pending stop signals and resumes a
/// stopped process; SIGKILL and SIGSTOP act even on a
/// stopped or sleeping process.
///
/// # Safety
/// Interrupts off and no user program running.
unsafe fn send_signal(idx: usize, sig: u64, code: i32, pid: u64, status: i32) {
    // SAFETY: single-threaded kernel; the table is only touched
    // from the scheduler and its event handler.
    unsafe {
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        if proc.state == ProcState::Unused || proc.state == ProcState::Zombie {
            return;
        }
        if sig == SIGCONT {
            proc.pending &= !(sig_bit(19) | sig_bit(20) | sig_bit(21) | sig_bit(22));
            if proc.state == ProcState::Stopped {
                proc.state = ProcState::Runnable;
                proc.continued_pending = true;
                let pid = proc.pid;
                notify_parent(pid, 6, SIGCONT as i32, true);
            }
        }
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        if proc.pending & sig_bit(sig) == 0 {
            proc.sig_code[sig as usize] = code;
            proc.sig_pid[sig as usize] = pid;
            proc.sig_status[sig as usize] = status;
            // A newly pending signal in a signalfd's mask
            // is a new edge-triggered edge (unit-031).
            let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
            for signalfd in &mut state.signalfds {
                if signalfd.used && signalfd.mask & sig_bit(sig) != 0 {
                    signalfd.read_gen += 1;
                }
            }
        }
        proc.pending |= sig_bit(sig);
        wake_pipe_waiters();
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        if sig == SIGKILL || sig == SIGSTOP {
            if proc.state == ProcState::Stopped || proc.state == ProcState::Waiting {
                proc.state = ProcState::Runnable;
            }
        } else if proc.state == ProcState::Waiting
            && proc.blocked & sig_bit(sig) == 0
            && signal_wakes(proc, sig)
        {
            proc.state = ProcState::Runnable;
        }
    }
}

/// Tell the parent of `pid` its child changed state: wake a
/// waiting parent so its wait can report, and send SIGCHLD
/// unless the parent asked for SA_NOCLDSTOP on a stop/continue.
///
/// # Safety
/// Interrupts off and no user program running.
unsafe fn notify_parent(pid: u64, code: i32, status: i32, stop_or_continue: bool) {
    // SAFETY: single-threaded kernel, table touched only here
    // and in the scheduler.
    unsafe {
        let ppid = (0..MAX_PROCS)
            .map(|i| *core::ptr::addr_of!(PROCESSES[i]))
            .find(|proc| proc.pid == pid && proc.state != ProcState::Unused)
            .map_or(0, |proc| proc.ppid);
        if ppid == 0 {
            return;
        }
        let mut i = 0;
        while i < MAX_PROCS {
            let parent = *core::ptr::addr_of!(PROCESSES[i]);
            if parent.pid == ppid && parent.state != ProcState::Unused {
                if parent.state == ProcState::Waiting {
                    (*core::ptr::addr_of_mut!(PROCESSES[i])).state =
                        ProcState::Runnable;
                }
                let no_cld_stop =
                    parent.sa_flags[SIGCHLD as usize] & SA_NOCLDSTOP != 0;
                if !(stop_or_continue && no_cld_stop) {
                    send_signal(i, SIGCHLD, code, pid, status);
                }
                return;
            }
            i += 1;
        }
    }
}

/// End process `idx` with Linux wait `status`: close its
/// descriptors (its table must be installed), leave a zombie
/// for the parent unless the parent auto-reaps (SIGCHLD ignored
/// or SA_NOCLDWAIT), reparent orphans to pid 1 and notify the
/// parent. Returns true when pid 1 ended.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn terminate_process(idx: usize, status: i32) -> bool {
    // SAFETY: the caller guarantees idx's table is installed.
    unsafe {
        close_installed_fds();
        let pid = (*core::ptr::addr_of!(PROCESSES[idx])).pid;
        let ppid = (*core::ptr::addr_of!(PROCESSES[idx])).ppid;
        let auto_reap = pid != 1
            && (0..MAX_PROCS).any(|i| {
                let parent = *core::ptr::addr_of!(PROCESSES[i]);
                parent.pid == ppid
                    && parent.state != ProcState::Unused
                    && (parent.handlers[SIGCHLD as usize] == SIG_IGN
                        || parent.sa_flags[SIGCHLD as usize] & SA_NOCLDWAIT != 0)
            });
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        proc.state = if auto_reap {
            ProcState::Unused
        } else {
            ProcState::Zombie
        };
        proc.status = status;
        proc.pending = 0;
        proc.pending_wait = false;
        proc.pending_pause = false;
        proc.pending_io = false;
        proc.pending_ready = false;
        let mut i = 0;
        while i < MAX_PROCS {
            let other = &mut *core::ptr::addr_of_mut!(PROCESSES[i]);
            if other.state != ProcState::Unused && other.ppid == pid && pid != 1 {
                other.ppid = 1;
            }
            i += 1;
        }
        // The SIGCHLD siginfo (unit-031): CLD_EXITED with
        // the exit code, or CLD_KILLED with the signal.
        let (code, sig_status) = if status & 0x7F == 0 {
            (1, status >> 8)
        } else {
            (2, status & 0x7F)
        };
        notify_parent(pid, code, sig_status, false);
        pid == 1
    }
}

/// What delivering pending signals did to a process.
enum Delivery {
    /// Run the (possibly handler) context now.
    Run,
    /// The process stopped; do not run it.
    Stopped,
    /// The process terminated; true when it was pid 1.
    Terminated(bool),
}

/// Deliver process `idx`'s pending unblocked signals, lowest
/// first, until one needs user mode (a handler), stops or
/// terminates the process. A handler is entered the Linux way:
/// a frame below the red zone holding the restorer return
/// address, the old blocked mask and the interrupted context,
/// the signal number in rdi, and the signal blocked for the
/// duration unless SA_NODEFER. rt_sigreturn restores the frame.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn deliver_pending(idx: usize) -> Delivery {
    // SAFETY: the caller guarantees idx's space is live.
    unsafe {
        loop {
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            let Some(sig) = deliverable_signal(&proc) else {
                return Delivery::Run;
            };
            let slot = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
            slot.pending &= !sig_bit(sig);
            let handler = proc.handlers[sig as usize];
            if handler == SIG_IGN {
                continue;
            }
            if handler == SIG_DFL {
                match sig_default_action(sig) {
                    1 => continue,
                    2 => {
                        let slot = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.state = ProcState::Stopped;
                        slot.status = ((sig as i32) << 8) | 0x7F;
                        slot.stopped_reported = false;
                        notify_parent(proc.pid, 5, sig as i32, true);
                        return Delivery::Stopped;
                    }
                    _ => {
                        return Delivery::Terminated(terminate_process(
                            idx, sig as i32,
                        ));
                    }
                }
            }
            // Caught signal: build the frame on the user stack.
            let interrupted = proc.context;
            let frame_base = (interrupted.rsp.wrapping_sub(128 + 192) & !0xF) | 8;
            let words: [u64; 22] = [
                proc.sa_restorer[sig as usize],
                SIGNAL_FRAME_MAGIC,
                // A ppoll/pselect6 mask swap (unit-026) is
                // undone by rt_sigreturn restoring the mask
                // from before the call, as on Linux.
                if proc.ready_mask_swapped {
                    proc.ready_saved_mask
                } else {
                    proc.blocked
                },
                sig,
                interrupted.rip,
                interrupted.rsp,
                interrupted.rflags,
                interrupted.rax,
                interrupted.rbx,
                interrupted.rcx,
                interrupted.rdx,
                interrupted.rsi,
                interrupted.rdi,
                interrupted.rbp,
                interrupted.r8,
                interrupted.r9,
                interrupted.r10,
                interrupted.r11,
                interrupted.r12,
                interrupted.r13,
                interrupted.r14,
                interrupted.r15,
            ];
            let mut bytes = [0u8; 176];
            for (i, word) in words.iter().enumerate() {
                bytes[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
            }
            if !user_range_ok(frame_base, 176, true)
                || !write_user_bytes(frame_base, &bytes)
            {
                // No usable stack for the frame: Linux forces
                // SIGSEGV with the default disposition.
                return Delivery::Terminated(terminate_process(
                    idx, SIGSEGV,
                ));
            }
            let slot = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
            if proc.sa_flags[sig as usize] & SA_RESETHAND != 0 {
                slot.handlers[sig as usize] = SIG_DFL;
                slot.sa_flags[sig as usize] = 0;
                slot.sa_restorer[sig as usize] = 0;
                slot.sa_mask[sig as usize] = 0;
            }
            slot.ready_mask_swapped = false;
            slot.blocked |= proc.sa_mask[sig as usize];
            if proc.sa_flags[sig as usize] & SA_NODEFER == 0 {
                slot.blocked |= sig_bit(sig);
            }
            slot.blocked &= !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
            slot.context.rip = handler;
            slot.context.rsp = frame_base;
            slot.context.rdi = sig;
            slot.context.rsi = 0;
            slot.context.rdx = 0;
            return Delivery::Run;
        }
    }
}

/// Try to complete process `idx`'s wait now. Returns the wait4
/// result when it completes (a reaped pid, -ECHILD, -EFAULT) or
/// None when it would block. The waiter's address space must be
/// the live one, so the status and rusage land in its memory.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn try_reap(idx: usize) -> Option<i64> {
    // SAFETY: the caller guarantees idx's address space is live;
    // the process table is only touched here, single-threaded.
    unsafe {
        let waiter = *core::ptr::addr_of!(PROCESSES[idx]);
        let mut any_child = false;
        let mut reportable = None;
        let mut i = 0;
        while i < MAX_PROCS {
            let child = *core::ptr::addr_of!(PROCESSES[i]);
            if wait_matches(&waiter, &child) {
                any_child = true;
                // A zombie always reports; a stop reports once
                // to WUNTRACED, a continue once to WCONTINUED
                // (unit-024), with the Linux status encodings.
                let reports = child.state == ProcState::Zombie
                    || (child.state == ProcState::Stopped
                        && !child.stopped_reported
                        && waiter.wait_options & WUNTRACED != 0)
                    || (child.continued_pending
                        && waiter.wait_options & WCONTINUED != 0);
                if reports && reportable.is_none() {
                    reportable = Some(i);
                }
            }
            i += 1;
        }
        if !any_child {
            return Some(-ECHILD);
        }
        let child_idx = reportable?;
        let child = *core::ptr::addr_of!(PROCESSES[child_idx]);
        let status = if child.state == ProcState::Zombie
            || child.state == ProcState::Stopped
        {
            child.status
        } else {
            0xFFFF // WIFCONTINUED status.
        };
        // Write the results before reaping: a bad status or
        // rusage pointer is -EFAULT and the zombie stays, as on
        // Linux the child is not reaped by a faulting wait.
        if waiter.wait_status != 0
            && !write_user_bytes(waiter.wait_status, &status.to_le_bytes())
        {
            return Some(-EFAULT);
        }
        if waiter.wait_rusage != 0
            && !write_user_bytes(waiter.wait_rusage, &[0u8; 144])
        {
            return Some(-EFAULT);
        }
        let slot = &mut *core::ptr::addr_of_mut!(PROCESSES[child_idx]);
        if child.state == ProcState::Zombie {
            slot.state = ProcState::Unused;
            slot.pid = 0;
            slot.ppid = 0;
        } else if child.state == ProcState::Stopped {
            slot.stopped_reported = true;
        } else {
            slot.continued_pending = false;
        }
        Some(child.pid as i64)
    }
}

/// Close every descriptor of the process whose table is
/// installed, the do_exit half of leaving a process.
///
/// # Safety
/// Interrupts off and the exiting process's table installed.
unsafe fn close_installed_fds() {
    // SAFETY: single-threaded kernel; the descriptor table is
    // the exiting process's, installed by restore_process.
    unsafe {
        let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
        for fd in 0..SYS_MAX_FDS {
            if state.fds[fd] != -1 {
                state.close_fd(fd as u64);
            }
        }
    }
}


/// kill(2) target selection and delivery (unit-024): pid > 0
/// that process, 0 the sender's process group, -1 every process
/// except pid 1 and the sender, < -1 that process group.
/// Signal 0 only checks existence. -ESRCH when nothing matches,
/// -EINVAL for a signal outside 0..=31.
///
/// # Safety
/// Interrupts off and no user program running.
unsafe fn kill_targets(sender: usize, pid_arg: i64, sig: u64, code: i32) -> i64 {
    // SAFETY: single-threaded kernel, table touched only here
    // and in the scheduler.
    unsafe {
        if sig > 31 {
            return -EINVAL;
        }
        let sender_proc = *core::ptr::addr_of!(PROCESSES[sender]);
        let mut found = false;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            let matches = proc.state != ProcState::Unused
                && match pid_arg {
                    0 => proc.pgid == sender_proc.pgid,
                    -1 => proc.pid != 1 && proc.pid != sender_proc.pid,
                    pid if pid > 0 => proc.pid == pid as u64,
                    pid => proc.pgid == (-pid) as u64,
                };
            if matches {
                found = true;
                if sig != 0 {
                    send_signal(i, sig, code, sender_proc.pid, 0);
                }
            }
            i += 1;
        }
        if found {
            0
        } else {
            -ESRCH
        }
    }
}


/// Wake every process blocked in a pipe read or write, or in
/// a readiness call watching one (unit-026), so it re-tries
/// against the new state (data arrived, space freed, last
/// writer or reader closed). A waiter whose condition is
/// still unmet parks again in the scheduler; waking all of
/// them keeps the rule simple and cannot lose a wakeup.
///
/// # Safety
/// Single-threaded kernel; the process table is only touched
/// from the scheduler and syscall paths that cannot race it.
fn wake_pipe_waiters() {
    // SAFETY: see the contract above; entries are only read
    // and their state flipped Waiting -> Runnable.
    unsafe {
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[i]);
            if proc.state == ProcState::Waiting
                && (proc.pending_io || proc.pending_ready)
            {
                proc.state = ProcState::Runnable;
            }
            i += 1;
        }
    }
}

/// Wake every readiness waiter whose timeout has expired
/// (unit-026), so its call returns 0 against its own restored
/// address space in the scheduler. Timerfd expirations
/// (unit-030) accrue here too: a timer whose pending count
/// leaves zero wakes every blocked reader and readiness
/// waiter to re-try, exactly as a peer's write does.
///
/// # Safety
/// Single-threaded kernel; the process table is only touched
/// from the scheduler and syscall paths that cannot race it.
fn wake_expired_ready() {
    // SAFETY: see the contract above; entries are only read
    // and their state flipped Waiting -> Runnable, and the
    // syscall state is only touched from these same paths.
    unsafe {
        let now = ticks_now();
        let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
        let mut timer_woke = false;
        for timer in &mut state.timerfds {
            if timer.used && timer.accrue(now) {
                timer_woke = true;
            }
        }
        if timer_woke {
            wake_pipe_waiters();
        }
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[i]);
            if proc.state == ProcState::Waiting
                && proc.pending_ready
                && proc.ready_has_deadline
                && now >= proc.ready_deadline
            {
                proc.state = ProcState::Runnable;
            }
            i += 1;
        }
    }
}

/// The next tick at which a timerfd expires (unit-030), for
/// the scheduler to sleep until when nobody can run and a
/// waiter is parked on a timer with no timeout of its own.
/// Only future deadlines count: an expiry already due was
/// accrued and its waiters woken by wake_expired_ready.
///
/// # Safety
/// Single-threaded kernel; the syscall state is only touched
/// from the scheduler and syscall paths that cannot race it.
fn next_timer_deadline() -> Option<u64> {
    // SAFETY: see the contract above; entries are only read.
    unsafe {
        let now = ticks_now();
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        state
            .timerfds
            .iter()
            .filter(|timer| timer.used && timer.armed && timer.deadline_tick > now)
            .map(|timer| timer.deadline_tick)
            .min()
    }
}

/// Try to complete process `idx`'s pending read or write now,
/// against its restored address space and descriptor table.
/// Returns the syscall result, or None when it would block
/// (the caller parks the process). A large pipe write that
/// goes through in pieces keeps its progress in `io_done`, so
/// the final return is the whole count, and a signal or a
/// vanished reader after a partial write returns the partial
/// count, as on Linux. SIGPIPE is raised in the writer when
/// the last reader is gone; delivery (handler, ignore, block
/// or termination) happens on the way back to user mode.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn try_pipe_io(idx: usize) -> Option<i64> {
    // SAFETY: the caller guarantees idx's space is live; every
    // table touched is a FerrumOS static, single-threaded.
    unsafe {
        loop {
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
            if !proc.io_is_write {
                let buf = proc.io_buf;
                let mut out = |offset: usize, bytes: &[u8]| {
                    write_user_bytes(buf + offset as u64, bytes)
                };
                return match do_read(state, proc.io_fd, proc.io_count, &mut out, Some(idx)) {
                    IoOutcome::Done(result) => Some(result),
                    IoOutcome::WouldBlock => None,
                };
            }
            let remaining = proc.io_count - proc.io_done;
            let atomic = proc.io_count <= PIPE_BUF && proc.io_done == 0;
            let buf = proc.io_buf + proc.io_done as u64;
            let input = |offset: usize, bytes: &mut [u8]| {
                read_user_bytes(buf + offset as u64, bytes)
            };
            let (outcome, sigpipe) =
                do_write(state, proc.io_fd, remaining, atomic, &input);
            if sigpipe {
                send_signal(idx, 13, 0, proc.pid, 0); // SIGPIPE, SI_USER, self.
            }
            match outcome {
                IoOutcome::WouldBlock => return None,
                IoOutcome::Done(result) => {
                    if result < 0 {
                        // Partial progress beats the error.
                        return Some(if proc.io_done > 0 {
                            proc.io_done as i64
                        } else {
                            result
                        });
                    }
                    let done = proc.io_done + result as usize;
                    if done >= proc.io_count {
                        return Some(proc.io_count as i64);
                    }
                    // Part of a large write went through; try
                    // the rest at once, park only if it blocks.
                    (*core::ptr::addr_of_mut!(PROCESSES[idx])).io_done = done;
                }
            }
        }
    }
}

/// End process `idx`'s readiness call and clear the pending
/// state. The signal mask ppoll/pselect6 swapped in for the
/// wait (unit-026) is restored now, unless a signal that the
/// swapped mask unblocked is about to be delivered: Linux
/// delivers that signal before the call returns to user mode
/// and restores the original mask only afterwards, so in
/// that case the swap stays in place and deliver_pending
/// puts the saved mask in the handler frame, where
/// rt_sigreturn restores it. The caller sets the return
/// value and state.
///
/// # Safety
/// Interrupts off and no user program running.
unsafe fn finish_ready(idx: usize, ready: bool) {
    // SAFETY: single-threaded kernel; the table is only
    // touched from the scheduler and its event handler.
    unsafe {
        let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
        if proc.ready_mask_swapped {
            // A call that completed with readiness restores
            // the original mask even when a signal the swap
            // unblocked is pending: it stays pending for a
            // signalfd or a later unblock, and its handler
            // does not run, as on Linux (unit-031). Only an
            // interrupted call delivers it first.
            let delivering = !ready
                && deliverable_signal(proc)
                    .is_some_and(|sig| signal_wakes(proc, sig));
            if !delivering {
                proc.blocked = proc.ready_saved_mask;
                proc.ready_mask_swapped = false;
            }
        }
        proc.pending_ready = false;
    }
}

/// Try to complete process `idx`'s pending readiness call
/// now, against its restored address space and descriptor
/// table. Returns the syscall result when it completes (a
/// ready count, 0 on timeout, -EFAULT on a bad result
/// buffer), or None when it would block. Results and the
/// remaining timeout are written only on completion, so an
/// interrupted call leaves the caller's buffers untouched,
/// and the swapped signal mask is restored on every
/// completion path.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn try_ready(idx: usize) -> Option<i64> {
    // SAFETY: the caller guarantees idx's space is live; every
    // table touched is a FerrumOS static, single-threaded.
    unsafe {
        let proc = *core::ptr::addr_of!(PROCESSES[idx]);
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let expired =
            proc.ready_has_deadline && ticks_now() >= proc.ready_deadline;
        let mut write_failed = false;
        let result = if proc.ready_is_epoll {
            // Epoll (unit-027): collect, write the packed
            // 12-byte records, and commit the edge/one-shot
            // state only once the results are safely in the
            // caller's memory, so a faulting buffer is
            // -EFAULT and loses nothing.
            let mut out = [(0u32, 0u64); MAX_EPOLL_ENTRIES];
            let mut indices = [0usize; MAX_EPOLL_ENTRIES];
            let count = epoll_collect(
                state,
                proc.ready_epoll_inst,
                proc.ready_maxevents,
                &mut out,
                &mut indices,
                proc.pending,
            );
            if count == 0 && !expired {
                return None;
            }
            if count > 0 {
                let mut bytes = [0u8; MAX_EPOLL_ENTRIES * 12];
                let mut i = 0usize;
                while i < count {
                    bytes[i * 12..i * 12 + 4]
                        .copy_from_slice(&out[i].0.to_le_bytes());
                    bytes[i * 12 + 4..i * 12 + 12]
                        .copy_from_slice(&out[i].1.to_le_bytes());
                    i += 1;
                }
                if proc.ready_ptr == 0
                    || !write_user_bytes(proc.ready_ptr, &bytes[..count * 12])
                {
                    write_failed = true;
                } else {
                    let state =
                        &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                    epoll_commit(
                        state,
                        proc.ready_epoll_inst,
                        &indices[..count],
                        proc.pending,
                    );
                }
            }
            count as i64
        } else if proc.ready_is_select {
            let input = *core::ptr::addr_of!(READY_SELECT[idx]);
            match eval_select(state, proc.ready_nfds, input, proc.ready_bad_high, proc.pending)
            {
                Err(err) => err,
                Ok((ready, output)) => {
                    if ready == 0 && !expired {
                        return None;
                    }
                    let words = proc.ready_nfds.div_ceil(64) as usize;
                    for set in 0..3 {
                        let ptr = proc.ready_set_ptrs[set];
                        if ptr == 0 {
                            continue;
                        }
                        let mut bytes = [0u8; 128];
                        bytes[..8].copy_from_slice(&output[set].to_le_bytes());
                        if !write_user_bytes(ptr, &bytes[..words * 8]) {
                            write_failed = true;
                        }
                    }
                    ready
                }
            }
        } else {
            let entries = *core::ptr::addr_of!(READY_POLL[idx]);
            let mut revents = [0u16; MAX_POLL_FDS];
            let ready = eval_poll(
                state,
                &entries[..proc.ready_nfds as usize],
                &mut revents,
                proc.pending,
            );
            if ready == 0 && !expired {
                return None;
            }
            let mut i = 0usize;
            while i < proc.ready_nfds as usize {
                if !write_user_bytes(
                    proc.ready_ptr + (i as u64) * 8 + 6,
                    &revents[i].to_le_bytes(),
                ) {
                    write_failed = true;
                }
                i += 1;
            }
            ready
        };
        if proc.ready_timeout_ptr != 0 && proc.ready_has_deadline {
            let left = remaining_ns(proc.ready_deadline, proc.ready_original_ns);
            let fields = [
                (left / 1_000_000_000) as i64,
                if proc.ready_timeout_is_timeval {
                    ((left % 1_000_000_000) / 1_000) as i64
                } else {
                    (left % 1_000_000_000) as i64
                },
            ];
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&fields[0].to_le_bytes());
            bytes[8..].copy_from_slice(&fields[1].to_le_bytes());
            if !write_user_bytes(proc.ready_timeout_ptr, &bytes) {
                write_failed = true;
            }
        }
        finish_ready(idx, result > 0);
        Some(if write_failed { -EFAULT } else { result })
    }
}

/// Handle one process event (fork/execve/wait4, unit-023;
/// signals, unit-024) from process `idx`, whose
/// address space is live and whose saved context the entry stub
/// left in ferrum_saved_context. Returns false only on an
/// internal inconsistency the scheduler cannot continue from.
///
/// # Safety
/// Interrupts off, no user program running, `idx` restored.
unsafe fn handle_process_event(idx: usize) -> bool {
    // SAFETY: the caller guarantees idx's space is live; every
    // table touched is a FerrumOS static, single-threaded.
    unsafe {
        let event = core::ptr::addr_of!(ferrum_proc_event).read_volatile();
        let saved = core::ptr::addr_of!(ferrum_saved_context).read_volatile();
        if !capture_process(idx) {
            let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
            proc.context = saved;
            proc.context.rax = (-EAGAIN) as u64;
            proc.state = ProcState::Runnable;
            return true;
        }
        match event {
            SYS_FORK => {
                let parent = *core::ptr::addr_of!(PROCESSES[idx]);
                let child_idx = (0..MAX_PROCS).find(|&i| {
                    (*core::ptr::addr_of!(PROCESSES[i])).state == ProcState::Unused
                });
                let Some(child_idx) = child_idx else {
                    let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                    proc.context = saved;
                    proc.context.rax = (-EAGAIN) as u64;
                    proc.state = ProcState::Runnable;
                    return true;
                };
                let child_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
                core::ptr::addr_of_mut!(NEXT_PID).write_volatile(child_pid + 1);
                // The child is a copy of the parent: same pages,
                // descriptors, directory and context, new pid,
                // and 0 where the parent sees the child's pid.
                let mut child = parent;
                child.state = ProcState::Runnable;
                child.pid = child_pid;
                child.ppid = parent.pid;
                child.status = 0;
                child.context = saved;
                child.context.rax = 0;
                child.pending_wait = false;
                // Dispositions and the blocked mask are
                // inherited; pending signals are not (unit-024).
                child.pending = 0;
                child.pending_pause = false;
                child.pending_io = false;
                child.pending_ready = false;
                child.stopped_reported = true;
                child.continued_pending = false;
                child.yielded = false;
                *core::ptr::addr_of_mut!(PROCESSES[child_idx]) = child;
                for page in 0..parent.page_count {
                    let src = core::ptr::addr_of!(PROC_FRAMES[idx][page].0)
                        as *const u8;
                    let dest = core::ptr::addr_of_mut!(PROC_FRAMES[child_idx][page].0)
                        as *mut u8;
                    core::ptr::copy_nonoverlapping(src, dest, 4096);
                }
                // Duplicated descriptors reference the same open
                // file descriptions, so each takes a reference.
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                for fd in child.fds {
                    if fd >= 0 && (fd as usize) < SYS_MAX_FDS {
                        state.descs[fd as usize].refs += 1;
                    }
                }
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = child_pid;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_EXECVE => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                // Copy path, argv and envp out of the old image
                // before anything replaces it. Every failure
                // returns to the caller with its image intact:
                // the snapshot captured above is what the
                // scheduler restores before resuming it.
                let mut path_raw = [0u8; 128];
                let path_len = match read_user_cstr(saved.rdi, &mut path_raw) {
                    Ok(len) => len,
                    Err(err) => {
                        proc.context.rax = err as u64;
                        return true;
                    }
                };
                let mut argv_storage = [[0u8; 64]; 8];
                let mut argv_lens = [0usize; 8];
                let argc = match copy_string_array(
                    saved.rsi,
                    &mut argv_storage,
                    &mut argv_lens,
                ) {
                    Ok(count) => count,
                    Err(err) => {
                        proc.context.rax = err as u64;
                        return true;
                    }
                };
                let mut envp_storage = [[0u8; 64]; 8];
                let mut envp_lens = [0usize; 8];
                let envc = match copy_string_array(
                    saved.rdx,
                    &mut envp_storage,
                    &mut envp_lens,
                ) {
                    Ok(count) => count,
                    Err(err) => {
                        proc.context.rax = err as u64;
                        return true;
                    }
                };
                let state = &*core::ptr::addr_of!(SYSCALL_STATE);
                let mut path = [0u8; SYS_PATH_MAX];
                let path_len = match resolve_path_bytes(
                    state,
                    &path_raw[..path_len],
                    &mut path,
                ) {
                    Ok(len) => len,
                    Err(err) => {
                        proc.context.rax = err as u64;
                        return true;
                    }
                };
                let resolved = &path[..path_len];
                let (code, corrupt): (Option<&[u8]>, bool) = match resolved {
                    b"/bin/parent" => (Some(PARENT_CODE), false),
                    b"/bin/child" => (Some(CHILD_CODE), false),
                    b"/bin/hello" => (Some(HELLO_CODE), false),
                    b"/bin/badelf" => (Some(HELLO_CODE), true),
                    b"/bin/sigchild" => (Some(SIGCHILD_CODE), false),
                    b"/bin/pipeprog" => (Some(PIPE_CODE), false),
                    _ => (None, false),
                };
                let Some(code) = code else {
                    // Not in the registry: a directory is -EACCES,
                    // a regular file that is not a program is
                    // -ENOEXEC, anything else is -ENOENT.
                    proc.context.rax = match state.find(resolved) {
                        Some(file) if state.files[file].is_dir => (-EACCES) as u64,
                        Some(_) => (-ENOEXEC) as u64,
                        None => (-ENOENT) as u64,
                    };
                    return true;
                };
                let mut image = alloc::vec![0u8; 0x6000];
                if resolved == b"/bin/pipeprog" {
                    build_elf_image_layout(code, false, &mut image, 0x3000, 8192);
                } else {
                    build_elf_image(code, false, &mut image);
                }
                if corrupt {
                    image[0] = 0;
                }
                let argv: [&[u8]; 8] = core::array::from_fn(|i| {
                    &argv_storage[i][..argv_lens[i]]
                });
                let envp: [&[u8]; 8] = core::array::from_fn(|i| {
                    &envp_storage[i][..envp_lens[i]]
                });
                match load_elf_args(&image, &argv[..argc], &envp[..envc]) {
                    Ok(loaded) => {
                        // Close-on-exec descriptors close now
                        // (unit-025); the rest survive, as do
                        // the pid and directory, under a fresh
                        // image, stack and register file.
                        {
                            let state =
                                &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                            for fd in 0..SYS_MAX_FDS {
                                if state.fd_cloexec[fd]
                                    && state.fds[fd] != -1
                                {
                                    state.close_fd(fd as u64);
                                }
                            }
                        }
                        if !capture_process(idx) {
                            return false;
                        }
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context = UserContext::empty();
                        proc.context.rip = loaded.entry;
                        proc.context.rsp = loaded.stack_pointer;
                        proc.context.rflags = 0x202;
                        proc.state = ProcState::Runnable;
                        proc.pending_wait = false;
                        proc.pending_pause = false;
                        proc.pending_io = false;
                        proc.pending_ready = false;
                        // Caught handlers reset to the default
                        // across execve; ignored dispositions,
                        // the blocked mask and pending signals
                        // are preserved (unit-024).
                        let mut sig = 1usize;
                        while sig < 32 {
                            if proc.handlers[sig] > SIG_IGN {
                                proc.handlers[sig] = SIG_DFL;
                                proc.sa_flags[sig] = 0;
                                proc.sa_restorer[sig] = 0;
                                proc.sa_mask[sig] = 0;
                            }
                            sig += 1;
                        }
                        true
                    }
                    Err(err) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = err as u64;
                        proc.state = ProcState::Runnable;
                        true
                    }
                }
            }
            SYS_WAIT4 => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.wait_pid = saved.rdi as i64;
                proc.wait_status = saved.rsi;
                proc.wait_options = saved.rdx;
                proc.wait_rusage = saved.r10;
                if saved.rdx & !(WNOHANG | WUNTRACED | WCONTINUED) != 0 {
                    proc.context.rax = (-EINVAL) as u64;
                    proc.state = ProcState::Runnable;
                    return true;
                }
                if (saved.rsi != 0 && !user_range_ok(saved.rsi, 4, true))
                    || (saved.r10 != 0 && !user_range_ok(saved.r10, 144, true))
                {
                    proc.context.rax = (-EFAULT) as u64;
                    proc.state = ProcState::Runnable;
                    return true;
                }
                match try_reap(idx) {
                    Some(result) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = result as u64;
                        proc.state = ProcState::Runnable;
                        proc.pending_wait = false;
                    }
                    None if saved.rdx & WNOHANG != 0 => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = 0;
                        proc.state = ProcState::Runnable;
                        proc.pending_wait = false;
                    }
                    None => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.state = ProcState::Waiting;
                        proc.pending_wait = true;
                    }
                }
                true
            }
            SYS_RT_SIGACTION => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let sig = saved.rdi;
                // rt_sigaction(signum, act, oldact, sigsetsize):
                // the kernel sigaction is handler, flags,
                // restorer and an 8-byte mask; sigsetsize must
                // be 8. SIGKILL and SIGSTOP cannot be caught.
                if !(1..=31).contains(&sig) || sig == SIGKILL || sig == SIGSTOP {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                if saved.r10 != 8 {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                let mut act = [0u8; 32];
                if saved.rsi != 0 && !read_user_bytes(saved.rsi, &mut act) {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                let word = |bytes: &[u8; 32], at: usize| {
                    u64::from_le_bytes([
                        bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3],
                        bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7],
                    ])
                };
                if saved.rsi != 0
                    && word(&act, 0) > SIG_IGN
                    && word(&act, 8) & SA_RESTORER == 0
                {
                    // x86-64 requires a restorer trampoline.
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                if saved.rdx != 0 {
                    let mut old = [0u8; 32];
                    let fields = [
                        proc.handlers[sig as usize],
                        proc.sa_flags[sig as usize],
                        proc.sa_restorer[sig as usize],
                        proc.sa_mask[sig as usize],
                    ];
                    for (i, field) in fields.iter().enumerate() {
                        old[i * 8..i * 8 + 8]
                            .copy_from_slice(&field.to_le_bytes());
                    }
                    if !write_user_bytes(saved.rdx, &old) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                }
                if saved.rsi != 0 {
                    proc.handlers[sig as usize] = word(&act, 0);
                    proc.sa_flags[sig as usize] = word(&act, 8);
                    proc.sa_restorer[sig as usize] = word(&act, 16);
                    proc.sa_mask[sig as usize] =
                        word(&act, 24) & !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                }
                proc.context.rax = 0;
                true
            }
            SYS_RT_SIGPROCMASK => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                // rt_sigprocmask(how, set, oldset, sigsetsize):
                // how is SIG_BLOCK 0, SIG_UNBLOCK 1, SIG_SETMASK 2.
                if saved.r10 != 8 || (saved.rsi != 0 && saved.rdi > 2) {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                let mut set = [0u8; 8];
                if saved.rsi != 0 && !read_user_bytes(saved.rsi, &mut set) {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                if saved.rdx != 0
                    && !write_user_bytes(saved.rdx, &proc.blocked.to_le_bytes())
                {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                if saved.rsi != 0 {
                    let mask = u64::from_le_bytes(set);
                    proc.blocked = match saved.rdi {
                        0 => proc.blocked | mask,
                        1 => proc.blocked & !mask,
                        _ => mask,
                    };
                    // SIGKILL and SIGSTOP can never be blocked;
                    // asking is silently ignored, as on Linux.
                    proc.blocked &= !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                }
                proc.context.rax = 0;
                true
            }
            SYS_RT_SIGRETURN => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.state = ProcState::Runnable;
                // The restorer runs with rsp just past the
                // return-address slot of the frame deliver_pending
                // built; the frame holds the magic, the old
                // blocked mask and the interrupted context.
                let frame_base = saved.rsp.wrapping_sub(8);
                let mut frame = [0u8; 176];
                let frame_read = read_user_bytes(frame_base, &mut frame);
                let word = |at: usize| {
                    u64::from_le_bytes([
                        frame[at], frame[at + 1], frame[at + 2], frame[at + 3],
                        frame[at + 4], frame[at + 5], frame[at + 6], frame[at + 7],
                    ])
                };
                if !frame_read || word(8) != SIGNAL_FRAME_MAGIC
                {
                    // A forged sigreturn is a forced SIGSEGV.
                    proc.context = saved;
                    proc.handlers[SIGSEGV as usize] = SIG_DFL;
                    proc.blocked &= !sig_bit(SIGSEGV as u64);
                    proc.pending |= sig_bit(SIGSEGV as u64);
                    proc.sig_code[SIGSEGV as usize] = 1;
                    proc.sig_pid[SIGSEGV as usize] = 0;
                    proc.sig_status[SIGSEGV as usize] = 0;
                    return true;
                }
                proc.blocked =
                    word(16) & !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                proc.context = UserContext {
                    rip: word(32),
                    rsp: word(40),
                    rflags: word(48),
                    rax: word(56),
                    rbx: word(64),
                    rcx: word(72),
                    rdx: word(80),
                    rsi: word(88),
                    rdi: word(96),
                    rbp: word(104),
                    r8: word(112),
                    r9: word(120),
                    r10: word(128),
                    r11: word(136),
                    r12: word(144),
                    r13: word(152),
                    r14: word(160),
                    r15: word(168),
                };
                true
            }
            SYS_PAUSE => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                // pause only ever returns -EINTR, after a handler
                // has run; delivery happens before resuming.
                proc.context.rax = (-EINTR) as u64;
                if deliverable_signal(proc).is_some() {
                    proc.state = ProcState::Runnable;
                } else {
                    proc.state = ProcState::Waiting;
                    proc.pending_pause = true;
                }
                true
            }
            SYS_SCHED_YIELD => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = 0;
                proc.state = ProcState::Runnable;
                proc.yielded = true;
                true
            }
            SYS_KILL => {
                let result = kill_targets(idx, saved.rdi as i64, saved.rsi, 0);
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_TKILL => {
                // Single-threaded processes: tid is the pid.
                let result = if saved.rdi == 0 || saved.rdi > i64::MAX as u64 {
                    -ESRCH
                } else {
                    kill_targets(idx, saved.rdi as i64, saved.rsi, -6)
                };
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_TGKILL => {
                let (tgid, tid, sig) = (saved.rdi, saved.rsi, saved.rdx);
                let exists = (0..MAX_PROCS).any(|i| {
                    let proc = *core::ptr::addr_of!(PROCESSES[i]);
                    proc.state != ProcState::Unused
                        && proc.pid == tid
                        && proc.pid == tgid
                });
                let result = if sig > 31 {
                    -EINVAL
                } else if !exists {
                    -ESRCH
                } else {
                    kill_targets(idx, tid as i64, sig, -6)
                };
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_READ | SYS_WRITE => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                // Validate the buffer against the user page
                // tables first, so a kernel pointer is -EFAULT
                // and consumes nothing.
                let count = saved.rdx as usize;
                // An eventfd, timerfd or signalfd buffer is
                // validated by the core instead (unit-029,
                // unit-030, unit-031): -EINVAL/-EAGAIN before
                // the fault, counter, expirations or signal
                // taken on a faulting read.
                let counter_io = {
                    let state = &*core::ptr::addr_of!(SYSCALL_STATE);
                    fd_is_eventfd(state, saved.rdi)
                        || fd_is_timerfd(state, saved.rdi)
                        || fd_is_signalfd(state, saved.rdi)
                };
                if count > 0
                    && !counter_io
                    && !user_range_ok(saved.rsi, saved.rdx, event == SYS_READ)
                {
                    proc.context.rax = (-EFAULT) as u64;
                    proc.state = ProcState::Runnable;
                    return true;
                }
                proc.pending_io = true;
                proc.io_is_write = event == SYS_WRITE;
                proc.io_fd = saved.rdi;
                proc.io_buf = saved.rsi;
                proc.io_count = count;
                proc.io_done = 0;
                match try_pipe_io(idx) {
                    Some(result) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.pending_io = false;
                        proc.context.rax = result as u64;
                        proc.state = ProcState::Runnable;
                    }
                    None => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.state = ProcState::Waiting;
                    }
                }
                true
            }
            SYS_CLOSE => {
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = state.close_fd(saved.rdi);
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_DUP => {
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_dup(state, saved.rdi, 0, false);
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_DUP2 => {
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_dup2(state, saved.rdi, saved.rsi);
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_FCNTL => {
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_fcntl(state, saved.rdi, saved.rsi, saved.rdx);
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.context.rax = result as u64;
                proc.state = ProcState::Runnable;
                true
            }
            SYS_PIPE | SYS_PIPE2 => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                if !user_range_ok(saved.rdi, 8, true) {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                let flags = if event == SYS_PIPE { 0 } else { saved.rsi };
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                match do_pipe(state, flags) {
                    Ok((read_fd, write_fd)) => {
                        let mut bytes = [0u8; 8];
                        bytes[..4].copy_from_slice(&(read_fd as i32).to_le_bytes());
                        bytes[4..].copy_from_slice(&(write_fd as i32).to_le_bytes());
                        if write_user_bytes(saved.rdi, &bytes) {
                            proc.context.rax = 0;
                        } else {
                            proc.context.rax = (-EFAULT) as u64;
                        }
                    }
                    Err(err) => proc.context.rax = err as u64,
                }
                true
            }
            SYS_POLL | SYS_PPOLL => {
                // Readiness (unit-026): copy the poll array in,
                // swap the ppoll signal mask in for the wait,
                // then complete now, interrupt on a pending
                // handler signal, or park until a peer acts,
                // the timeout expires or a signal arrives.
                // SA_RESTART never restarts poll, as on Linux.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                if saved.rsi > MAX_POLL_FDS as u64 {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                let mut new_mask: Option<u64> = None;
                let timeout_ns: Option<u64> = if event == SYS_POLL {
                    let timeout_ms = saved.rdx as i32;
                    if timeout_ms < 0 {
                        None
                    } else {
                        Some(timeout_ms as u64 * 1_000_000)
                    }
                } else {
                    if saved.r10 != 0 && saved.r8 != 8 {
                        proc.context.rax = (-EINVAL) as u64;
                        return true;
                    }
                    if saved.r10 != 0 {
                        let mut bytes = [0u8; 8];
                        if !read_user_bytes(saved.r10, &mut bytes) {
                            proc.context.rax = (-EFAULT) as u64;
                            return true;
                        }
                        new_mask = Some(u64::from_le_bytes(bytes));
                    }
                    if saved.rdx == 0 {
                        None
                    } else {
                        let mut bytes = [0u8; 16];
                        if !read_user_bytes(saved.rdx, &mut bytes) {
                            proc.context.rax = (-EFAULT) as u64;
                            return true;
                        }
                        let word = |at: usize| {
                            i64::from_le_bytes([
                                bytes[at], bytes[at + 1], bytes[at + 2],
                                bytes[at + 3], bytes[at + 4], bytes[at + 5],
                                bytes[at + 6], bytes[at + 7],
                            ])
                        };
                        match timespec_ns(word(0), word(8)) {
                            Ok(ns) => Some(ns),
                            Err(err) => {
                                proc.context.rax = err as u64;
                                return true;
                            }
                        }
                    }
                };
                let mut raw = [0u8; MAX_POLL_FDS * 8];
                if saved.rsi > 0
                    && !read_user_bytes(
                        saved.rdi,
                        &mut raw[..saved.rsi as usize * 8],
                    )
                {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                let entries = &mut *core::ptr::addr_of_mut!(READY_POLL[idx]);
                let mut i = 0usize;
                while i < saved.rsi as usize {
                    entries[i].fd = i32::from_le_bytes([
                        raw[i * 8], raw[i * 8 + 1], raw[i * 8 + 2],
                        raw[i * 8 + 3],
                    ]);
                    entries[i].events =
                        u16::from_le_bytes([raw[i * 8 + 4], raw[i * 8 + 5]]);
                    i += 1;
                }
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.pending_ready = true;
                proc.ready_is_select = false;
                proc.ready_is_epoll = false;
                proc.ready_nfds = saved.rsi;
                proc.ready_ptr = saved.rdi;
                proc.ready_set_ptrs = [0; 3];
                proc.ready_bad_high = false;
                proc.ready_has_deadline = timeout_ns.is_some();
                proc.ready_deadline =
                    timeout_ns.map_or(0, deadline_after_ns);
                proc.ready_timeout_ptr =
                    if event == SYS_PPOLL { saved.rdx } else { 0 };
                proc.ready_timeout_is_timeval = false;
                proc.ready_original_ns = timeout_ns.unwrap_or(0);
                proc.ready_mask_swapped = new_mask.is_some();
                proc.ready_saved_mask = proc.blocked;
                if let Some(mask) = new_mask {
                    proc.blocked =
                        mask & !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                }
                match try_ready(idx) {
                    Some(result) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = result as u64;
                        proc.state = ProcState::Runnable;
                    }
                    None => {
                        let proc_now = *core::ptr::addr_of!(PROCESSES[idx]);
                        let interrupting = deliverable_signal(&proc_now)
                            .filter(|&sig| signal_wakes(&proc_now, sig));
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        match interrupting {
                            Some(sig)
                                if proc_now.handlers[sig as usize]
                                    > SIG_IGN =>
                            {
                                finish_ready(idx, false);
                                let proc = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            Some(_) => {
                                // Default stop/terminate: keep
                                // the call pending; delivery in
                                // the scheduler stops or ends it.
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            None => proc.state = ProcState::Waiting,
                        }
                    }
                }
                true
            }
            SYS_SELECT | SYS_PSELECT6 => {
                // The select half of unit-026, with the same
                // completion, interruption and parking rules
                // as poll above; an invalid descriptor in a
                // set is -EBADF before the call can block.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let nfds_arg = saved.rdi as i64;
                if nfds_arg < 0 || nfds_arg as u64 > FD_SETSIZE {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                let nfds = nfds_arg as u64;
                let mut new_mask: Option<u64> = None;
                if event == SYS_PSELECT6 && saved.r9 != 0 {
                    let mut raw = [0u8; 16];
                    if !read_user_bytes(saved.r9, &mut raw) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                    let word = |at: usize| {
                        u64::from_le_bytes([
                            raw[at], raw[at + 1], raw[at + 2], raw[at + 3],
                            raw[at + 4], raw[at + 5], raw[at + 6],
                            raw[at + 7],
                        ])
                    };
                    let (ss, ss_len) = (word(0), word(8));
                    if ss != 0 {
                        if ss_len != 8 {
                            proc.context.rax = (-EINVAL) as u64;
                            return true;
                        }
                        let mut bytes = [0u8; 8];
                        if !read_user_bytes(ss, &mut bytes) {
                            proc.context.rax = (-EFAULT) as u64;
                            return true;
                        }
                        new_mask = Some(u64::from_le_bytes(bytes));
                    }
                }
                let timeout_ns: Option<u64> = if saved.r8 == 0 {
                    None
                } else {
                    let mut bytes = [0u8; 16];
                    if !read_user_bytes(saved.r8, &mut bytes) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                    let word = |at: usize| {
                        i64::from_le_bytes([
                            bytes[at], bytes[at + 1], bytes[at + 2],
                            bytes[at + 3], bytes[at + 4], bytes[at + 5],
                            bytes[at + 6], bytes[at + 7],
                        ])
                    };
                    let parsed = if event == SYS_SELECT {
                        timeval_ns(word(0), word(8))
                    } else {
                        timespec_ns(word(0), word(8))
                    };
                    match parsed {
                        Ok(ns) => Some(ns),
                        Err(err) => {
                            proc.context.rax = err as u64;
                            return true;
                        }
                    }
                };
                // Copy the three sets in, ignoring bits at or
                // above nfds, as Linux does.
                let set_ptrs = [saved.rsi, saved.rdx, saved.r10];
                let words = nfds.div_ceil(64) as usize;
                let mut input = [0u64; 3];
                let mut bad_high = false;
                for set in 0..3 {
                    if set_ptrs[set] == 0 {
                        continue;
                    }
                    let mut raw = [0u8; 128];
                    if !read_user_bytes(
                        set_ptrs[set],
                        &mut raw[..words * 8],
                    ) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                    let mut word = 0usize;
                    while word < words {
                        let mut bits = u64::from_le_bytes([
                            raw[word * 8], raw[word * 8 + 1],
                            raw[word * 8 + 2], raw[word * 8 + 3],
                            raw[word * 8 + 4], raw[word * 8 + 5],
                            raw[word * 8 + 6], raw[word * 8 + 7],
                        ]);
                        let base = word as u64 * 64;
                        if base + 64 > nfds {
                            bits &= (1u64 << (nfds - base)) - 1;
                        }
                        if word == 0 {
                            input[set] = bits;
                        } else if bits != 0 {
                            bad_high = true;
                        }
                        word += 1;
                    }
                }
                {
                    let state = &*core::ptr::addr_of!(SYSCALL_STATE);
                    if let Err(err) = eval_select(state, nfds, input, bad_high, proc.pending)
                    {
                        proc.context.rax = err as u64;
                        return true;
                    }
                }
                *core::ptr::addr_of_mut!(READY_SELECT[idx]) = input;
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.pending_ready = true;
                proc.ready_is_select = true;
                proc.ready_is_epoll = false;
                proc.ready_nfds = nfds;
                proc.ready_ptr = 0;
                proc.ready_set_ptrs = set_ptrs;
                proc.ready_bad_high = bad_high;
                proc.ready_has_deadline = timeout_ns.is_some();
                proc.ready_deadline =
                    timeout_ns.map_or(0, deadline_after_ns);
                proc.ready_timeout_ptr = saved.r8;
                proc.ready_timeout_is_timeval = event == SYS_SELECT;
                proc.ready_original_ns = timeout_ns.unwrap_or(0);
                proc.ready_mask_swapped = new_mask.is_some();
                proc.ready_saved_mask = proc.blocked;
                if let Some(mask) = new_mask {
                    proc.blocked =
                        mask & !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                }
                match try_ready(idx) {
                    Some(result) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = result as u64;
                        proc.state = ProcState::Runnable;
                    }
                    None => {
                        let proc_now = *core::ptr::addr_of!(PROCESSES[idx]);
                        let interrupting = deliverable_signal(&proc_now)
                            .filter(|&sig| signal_wakes(&proc_now, sig));
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        match interrupting {
                            Some(sig)
                                if proc_now.handlers[sig as usize]
                                    > SIG_IGN =>
                            {
                                finish_ready(idx, false);
                                let proc = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            Some(_) => {
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            None => proc.state = ProcState::Waiting,
                        }
                    }
                }
                true
            }
            SYS_EPOLL_CREATE | SYS_EPOLL_CREATE1 => {
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let result = if event == SYS_EPOLL_CREATE {
                    if saved.rdi as i32 <= 0 {
                        -EINVAL
                    } else {
                        let state =
                            &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                        do_epoll_create(state, false)
                    }
                } else if saved.rdi & !O_CLOEXEC != 0 {
                    -EINVAL
                } else {
                    let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                    do_epoll_create(state, saved.rdi & O_CLOEXEC != 0)
                };
                proc.context.rax = result as u64;
                true
            }
            SYS_EVENTFD | SYS_EVENTFD2 => {
                // Creation (unit-029) in process context, so
                // the descriptor lands in the caller's table;
                // blocking reads and writes park through the
                // pending-io path above.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let flags = if event == SYS_EVENTFD { 0 } else { saved.rsi };
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result =
                    do_eventfd_create(state, saved.rdi as u32, flags);
                proc.context.rax = result as u64;
                true
            }
            SYS_TIMERFD_CREATE => {
                // Creation (unit-030) in process context, as
                // for eventfd; a blocking read parks through
                // the pending-io path above and the scheduler
                // wakes it when the timer expires.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_timerfd_create(
                    state,
                    saved.rdi as i32,
                    saved.rsi as u32,
                );
                proc.context.rax = result as u64;
                true
            }
            SYS_TIMERFD_SETTIME => {
                // The new value is copied in first, so a bad
                // pointer is -EFAULT before the flags or the
                // descriptor are checked, as on Linux; the
                // old value is copied out after the timer is
                // set, so its fault is -EFAULT with the new
                // setting already in place.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let mut raw = [0u8; 32];
                if !read_user_bytes(saved.rdx, &mut raw) {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                let field = |at: usize| {
                    i64::from_le_bytes([
                        raw[at], raw[at + 1], raw[at + 2], raw[at + 3],
                        raw[at + 4], raw[at + 5], raw[at + 6], raw[at + 7],
                    ])
                };
                let new_value =
                    [(field(0), field(8)), (field(16), field(24))];
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = match do_timerfd_settime(
                    state,
                    saved.rdi,
                    saved.rsi as u32,
                    new_value,
                ) {
                    Ok(old) => {
                        if saved.r10 != 0
                            && !write_user_bytes(
                                saved.r10,
                                &itimerspec_bytes(old),
                            )
                        {
                            -EFAULT
                        } else {
                            0
                        }
                    }
                    Err(err) => err,
                };
                proc.context.rax = result as u64;
                true
            }
            SYS_TIMERFD_GETTIME => {
                // The descriptor is checked before the
                // buffer, as on Linux.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = match do_timerfd_gettime(state, saved.rdi) {
                    Ok(pair) => {
                        if write_user_bytes(
                            saved.rsi,
                            &itimerspec_bytes(pair),
                        ) {
                            0
                        } else {
                            -EFAULT
                        }
                    }
                    Err(err) => err,
                };
                proc.context.rax = result as u64;
                true
            }
            SYS_SIGNALFD | SYS_SIGNALFD4 => {
                // Creation and mask update (unit-031) in
                // process context: the sigset size is
                // -EINVAL before the mask copy is -EFAULT,
                // then the core validates flags and the
                // descriptor, in the host kernel's order.
                // The old signalfd call takes no flags.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                if saved.rdx != 8 {
                    proc.context.rax = (-EINVAL) as u64;
                    return true;
                }
                let mut bytes = [0u8; 8];
                if !read_user_bytes(saved.rsi, &mut bytes) {
                    proc.context.rax = (-EFAULT) as u64;
                    return true;
                }
                let flags = if event == SYS_SIGNALFD { 0 } else { saved.r10 };
                let pending = proc.pending;
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_signalfd(
                    state,
                    saved.rdi as i32 as i64,
                    u64::from_le_bytes(bytes),
                    flags,
                    pending,
                );
                proc.context.rax = result as u64;
                true
            }
            SYS_EPOLL_CTL => {
                // Copy the event in first for ADD/MOD, so a bad
                // event pointer is -EFAULT before either
                // descriptor is checked, as on Linux.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let mut event_arg: Option<(u32, u64)> = None;
                if saved.rsi == EPOLL_CTL_ADD || saved.rsi == EPOLL_CTL_MOD {
                    let mut raw = [0u8; 12];
                    if !read_user_bytes(saved.r10, &mut raw) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                    event_arg = Some((
                        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                        u64::from_le_bytes([
                            raw[4], raw[5], raw[6], raw[7], raw[8], raw[9],
                            raw[10], raw[11],
                        ]),
                    ));
                }
                let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
                let result = do_epoll_ctl(
                    state,
                    saved.rdi,
                    saved.rsi,
                    saved.rdx,
                    event_arg,
                );
                proc.context.rax = result as u64;
                true
            }
            SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT => {
                // The wait half of unit-027, with the same
                // completion, interruption and parking rules
                // as poll: SA_RESTART never restarts epoll_wait,
                // and epoll_pwait swaps the signal mask
                // atomically for the wait.
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.context = saved;
                proc.state = ProcState::Runnable;
                let mut new_mask: Option<u64> = None;
                if event == SYS_EPOLL_PWAIT && saved.r8 != 0 {
                    if saved.r9 != 8 {
                        proc.context.rax = (-EINVAL) as u64;
                        return true;
                    }
                    let mut bytes = [0u8; 8];
                    if !read_user_bytes(saved.r8, &mut bytes) {
                        proc.context.rax = (-EFAULT) as u64;
                        return true;
                    }
                    new_mask = Some(u64::from_le_bytes(bytes));
                }
                let inst = {
                    let state = &*core::ptr::addr_of!(SYSCALL_STATE);
                    match epoll_wait_instance(
                        state,
                        saved.rdi,
                        saved.rdx as i32 as i64,
                    ) {
                        Ok(inst) => inst,
                        Err(err) => {
                            proc.context.rax = err as u64;
                            return true;
                        }
                    }
                };
                let timeout_ms = saved.r10 as i32;
                let timeout_ns: Option<u64> = if timeout_ms < 0 {
                    None
                } else {
                    Some(timeout_ms as u64 * 1_000_000)
                };
                let proc = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                proc.pending_ready = true;
                proc.ready_is_select = false;
                proc.ready_is_epoll = true;
                proc.ready_epoll_inst = inst;
                proc.ready_maxevents = saved.rdx as usize;
                proc.ready_nfds = 0;
                proc.ready_ptr = saved.rsi;
                proc.ready_set_ptrs = [0; 3];
                proc.ready_bad_high = false;
                proc.ready_has_deadline = timeout_ns.is_some();
                proc.ready_deadline =
                    timeout_ns.map_or(0, deadline_after_ns);
                proc.ready_timeout_ptr = 0;
                proc.ready_timeout_is_timeval = false;
                proc.ready_original_ns = timeout_ns.unwrap_or(0);
                proc.ready_mask_swapped = new_mask.is_some();
                proc.ready_saved_mask = proc.blocked;
                if let Some(mask) = new_mask {
                    proc.blocked =
                        mask & !(sig_bit(SIGKILL) | sig_bit(SIGSTOP));
                }
                match try_ready(idx) {
                    Some(result) => {
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        proc.context.rax = result as u64;
                        proc.state = ProcState::Runnable;
                    }
                    None => {
                        let proc_now = *core::ptr::addr_of!(PROCESSES[idx]);
                        let interrupting = deliverable_signal(&proc_now)
                            .filter(|&sig| signal_wakes(&proc_now, sig));
                        let proc =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        match interrupting {
                            Some(sig)
                                if proc_now.handlers[sig as usize]
                                    > SIG_IGN =>
                            {
                                finish_ready(idx, false);
                                let proc = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            Some(_) => {
                                proc.context.rax = (-EINTR) as u64;
                                proc.state = ProcState::Runnable;
                            }
                            None => proc.state = ProcState::Waiting,
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }
}

/// Run pid 1 (the given program) and its descendants until pid
/// 1 exits. Returns how pid 1 ended: the run_user_context kind
/// and its Linux wait status.
///
/// Scheduling stays cooperative and deterministic (unit-023):
/// the lowest runnable slot runs, a blocking wait or pause
/// switches away, and pending signals are delivered on the way
/// back to user mode (unit-024), interrupting a wait or pause
/// with -EINTR unless the handler has SA_RESTART.
///
/// # Safety
/// Interrupts off and ring-3 setup in place (unit-022).
unsafe fn process_scheduler(code: &[u8], argv0: &[u8]) -> Option<(u64, i32)> {
    // SAFETY: same contract as process_scheduler_layout.
    unsafe { process_scheduler_layout(code, argv0, 0x2000, 80) }
}

/// process_scheduler with an explicit data-segment layout, for
/// the unit-025 pipe program (see build_elf_image_layout).
///
/// # Safety
/// Interrupts off and ring-3 setup in place (unit-022).
unsafe fn process_scheduler_layout(
    code: &[u8],
    argv0: &[u8],
    data_at: usize,
    memsz: u64,
) -> Option<(u64, i32)> {
    // SAFETY: the caller guarantees ring-3 setup; the process
    // table, frames and syscall state are FerrumOS statics and
    // only this scheduler touches them while it runs.
    unsafe {
        let mut i = 0;
        while i < MAX_PROCS {
            *core::ptr::addr_of_mut!(PROCESSES[i]) = Process::empty();
            i += 1;
        }
        core::ptr::addr_of_mut!(NEXT_PID).write_volatile(2);
        let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
        state.fds = [-2, -3, -3, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1];
        state.fd_cloexec = [false; SYS_MAX_FDS];
        state.cwd = [0; SYS_PATH_MAX];
        state.cwd[0] = b'/';
        state.cwd_len = 1;

        let mut image = alloc::vec![0u8; 0x6000];
        build_elf_image_layout(code, false, &mut image, data_at, memsz);
        let loaded = load_elf_args(&image, &[argv0], &[]).ok()?;
        let init = &mut *core::ptr::addr_of_mut!(PROCESSES[0]);
        init.state = ProcState::Runnable;
        init.pid = 1;
        init.ppid = 0;
        init.pgid = 1;
        init.context = UserContext::empty();
        init.context.rip = loaded.entry;
        init.context.rsp = loaded.stack_pointer;
        init.context.rflags = 0x202;
        if !capture_process(0) {
            return None;
        }

        (core::ptr::addr_of!(ferrum_proc_mode) as *mut u8).write_volatile(1);
        let mut outcome = None;
        // A generous bound so a scheduler bug reports instead of
        // spinning forever; the test programs need ~50 rounds.
        for _ in 0..10_000 {
            // A readiness timeout may have expired while a
            // peer ran (unit-026); wake its waiter before
            // choosing who runs next.
            wake_expired_ready();
            let runnable = |i: usize| {
                (*core::ptr::addr_of!(PROCESSES[i])).state == ProcState::Runnable
            };
            let Some(idx) = (0..MAX_PROCS)
                .find(|&i| runnable(i) && !(*core::ptr::addr_of!(PROCESSES[i])).yielded)
                .or_else(|| (0..MAX_PROCS).find(|&i| runnable(i)))
            else {
                // Nobody can run: if a readiness waiter has a
                // timeout, sleep in the kernel until it
                // expires (unit-026), and likewise until the
                // next timerfd expiry (unit-030), which may
                // be what a blocked read or an untimed poll
                // or epoll wait is parked on; otherwise the
                // remaining processes are deadlocked and the
                // check reports it, as before.
                let earliest = (0..MAX_PROCS)
                    .map(|i| *core::ptr::addr_of!(PROCESSES[i]))
                    .filter(|proc| {
                        proc.state == ProcState::Waiting
                            && proc.pending_ready
                            && proc.ready_has_deadline
                    })
                    .map(|proc| proc.ready_deadline)
                    .chain(next_timer_deadline())
                    .min();
                match earliest {
                    Some(deadline) => {
                        wait_until_tick(deadline);
                        wake_expired_ready();
                        continue;
                    }
                    None => break,
                }
            };
            (*core::ptr::addr_of_mut!(PROCESSES[idx])).yielded = false;
            if !restore_process(idx) {
                break;
            }
            // Ignored signals are discarded, never delivered,
            // and must not keep a sleeper awake.
            {
                let slot = &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                let mut sig = 1u64;
                while sig <= 31 {
                    if slot.pending & sig_bit(sig) != 0
                        && slot.blocked & sig_bit(sig) == 0
                        && !signal_wakes(slot, sig)
                    {
                        slot.pending &= !sig_bit(sig);
                    }
                    sig += 1;
                }
            }
            // A woken waiter re-tries its wait against its own
            // restored address space before it resumes. A
            // deliverable signal that would act interrupts the
            // wait with -EINTR when there is nothing to report
            // and the handler does not restart it (unit-024).
            // A woken pipe reader or writer re-tries its
            // blocked call (unit-025). A deliverable signal
            // interrupts it with -EINTR (or the partial write
            // count) unless the handler restarts it; a default
            // stop or terminate keeps the call pending for
            // delivery below, so SIGSTOP/SIGCONT resume it.
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            if proc.pending_io {
                match try_pipe_io(idx) {
                    Some(result) => {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.pending_io = false;
                        slot.context.rax = result as u64;
                    }
                    None => {
                        let interrupting = deliverable_signal(&proc)
                            .filter(|&sig| signal_wakes(&proc, sig));
                        match interrupting {
                            Some(sig)
                                if proc.handlers[sig as usize] > SIG_IGN
                                    && proc.sa_flags[sig as usize]
                                        & SA_RESTART
                                        != 0 =>
                            {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.context.rax = (-EINTR) as u64;
                            }
                            Some(sig)
                                if proc.handlers[sig as usize] > SIG_IGN =>
                            {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.pending_io = false;
                                slot.context.rax = if proc.io_is_write
                                    && proc.io_done > 0
                                {
                                    proc.io_done as u64
                                } else {
                                    (-EINTR) as u64
                                };
                            }
                            Some(_) => {
                                // Default stop/terminate: keep
                                // the call pending; delivery
                                // below stops or ends it.
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.context.rax = (-EINTR) as u64;
                            }
                            None => {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.state = ProcState::Waiting;
                                continue;
                            }
                        }
                    }
                }
            }
            // A woken readiness waiter re-tries its call
            // (unit-026). A deliverable handler signal
            // interrupts it with -EINTR even when the handler
            // has SA_RESTART, as on Linux; a default stop or
            // terminate keeps the call pending for delivery
            // below, so SIGSTOP/SIGCONT resume it and its
            // swapped mask stays swapped while stopped.
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            if proc.pending_ready {
                match try_ready(idx) {
                    Some(result) => {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.context.rax = result as u64;
                    }
                    None => {
                        let interrupting = deliverable_signal(&proc)
                            .filter(|&sig| signal_wakes(&proc, sig));
                        match interrupting {
                            Some(sig)
                                if proc.handlers[sig as usize] > SIG_IGN =>
                            {
                                finish_ready(idx, false);
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.context.rax = (-EINTR) as u64;
                            }
                            Some(_) => {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.context.rax = (-EINTR) as u64;
                            }
                            None => {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.state = ProcState::Waiting;
                                continue;
                            }
                        }
                    }
                }
            }
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            if proc.pending_wait {
                match try_reap(idx) {
                    Some(result) => {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.pending_wait = false;
                        slot.context.rax = result as u64;
                    }
                    None => {
                        let interrupting = deliverable_signal(&proc)
                            .filter(|&sig| signal_wakes(&proc, sig));
                        match interrupting {
                            Some(sig)
                                if proc.handlers[sig as usize] > SIG_IGN
                                    && proc.sa_flags[sig as usize]
                                        & SA_RESTART
                                        != 0 =>
                            {
                                // Handler runs, wait restarts:
                                // deliver below, keep waiting
                                // afterwards via pending_wait.
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.context.rax = (-EINTR) as u64;
                            }
                            Some(_) => {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.pending_wait = false;
                                slot.context.rax = (-EINTR) as u64;
                            }
                            None => {
                                let slot = &mut *core::ptr::addr_of_mut!(
                                    PROCESSES[idx]
                                );
                                slot.state = ProcState::Waiting;
                                continue;
                            }
                        }
                    }
                }
            }
            // A woken pause returns -EINTR once a handler is
            // about to run; without a deliverable signal it
            // sleeps again.
            let proc = *core::ptr::addr_of!(PROCESSES[idx]);
            if proc.pending_pause {
                match deliverable_signal(&proc)
                    .filter(|&sig| signal_wakes(&proc, sig))
                {
                    Some(_) => {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.pending_pause = false;
                        slot.context.rax = (-EINTR) as u64;
                    }
                    None => {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.state = ProcState::Waiting;
                        continue;
                    }
                }
            }
            // Deliver pending signals on the way to user mode.
            // A restarted wait is re-entered after the handler
            // returns: rt_sigreturn restores this context, and
            // pending_wait makes the scheduler try the wait
            // again before resuming it.
            match deliver_pending(idx) {
                Delivery::Run => {}
                Delivery::Stopped => continue,
                Delivery::Terminated(was_pid1) => {
                    if was_pid1 {
                        let status =
                            (*core::ptr::addr_of!(PROCESSES[idx])).status;
                        outcome = Some((2, status));
                        break;
                    }
                    continue;
                }
            }
            let context = (*core::ptr::addr_of!(PROCESSES[idx])).context;
            let kind = run_user_context(&context);
            match kind {
                1 => {
                    let exit_code =
                        core::ptr::addr_of!(ferrum_user_exit_code).read_volatile();
                    let status = ((exit_code & 0xFF) << 8) as i32;
                    if terminate_process(idx, status) {
                        outcome = Some((kind, status));
                        break;
                    }
                }
                2 | 3 => {
                    // A user fault is SIGSEGV. With a handler it
                    // is delivered on the captured fault context
                    // (the handler decides what happens next);
                    // without one the process dies with the
                    // signal status, as before unit-024.
                    let proc = *core::ptr::addr_of!(PROCESSES[idx]);
                    if proc.handlers[SIGSEGV as usize] > SIG_IGN
                        && proc.blocked & sig_bit(SIGSEGV as u64) == 0
                        && capture_process(idx)
                    {
                        let slot =
                            &mut *core::ptr::addr_of_mut!(PROCESSES[idx]);
                        slot.context =
                            core::ptr::addr_of!(ferrum_saved_context)
                                .read_volatile();
                        slot.pending |= sig_bit(SIGSEGV as u64);
                        slot.sig_code[SIGSEGV as usize] = 1;
                        slot.sig_pid[SIGSEGV as usize] = 0;
                        slot.sig_status[SIGSEGV as usize] = 0;
                        slot.state = ProcState::Runnable;
                    } else if terminate_process(idx, SIGSEGV) {
                        outcome = Some((kind, SIGSEGV));
                        break;
                    }
                }
                4 => {
                    if !handle_process_event(idx) {
                        break;
                    }
                    // The event may have written user memory
                    // (wait status, old sigaction, old mask);
                    // snapshot it so the next restore does not
                    // roll those writes back.
                    if !capture_process(idx) {
                        break;
                    }
                }
                _ => break,
            }
        }
        (core::ptr::addr_of!(ferrum_proc_mode) as *mut u8).write_volatile(0);
        core::ptr::addr_of_mut!(CURRENT_PID).write_volatile(1);
        core::ptr::addr_of_mut!(CURRENT_PPID).write_volatile(0);
        let state = &mut *core::ptr::addr_of_mut!(SYSCALL_STATE);
        state.fds = [-2, -3, -3, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1];
        state.fd_cloexec = [false; SYS_MAX_FDS];
        state.cwd = [0; SYS_PATH_MAX];
        state.cwd[0] = b'/';
        state.cwd_len = 1;
        outcome
    }
}

/// Unit-023 check: run the parent program as pid 1. Its own
/// checks gate its exit code: fork copy isolation and the
/// child's execve to /bin/child with argv/envp, wait4 reaping
/// exit 42, -ECHILD, failed execve (-ENOENT, -ENOEXEC, -EFAULT)
/// preserving the caller, a SIGSEGV child's signal status, and
/// WNOHANG, a bad status pointer, rusage and the final reap.
/// The kernel then verifies the table is clean: every child
/// reaped, pids 2, 3 and 4 allocated, identity back to pid 1.
fn process_model_check() -> bool {
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) = process_scheduler(PARENT_CODE, b"parent") else {
            serial_write("FerrumOS: process scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: parent program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        if next_pid != 5 || live != 0 || sys(SYS_GETPID, 0, 0, 0) != 1 {
            serial_write("FerrumOS: process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: process table clean OK\n");
        serial_write("FerrumOS: unit-023 verified\n");
        true
    }
}


/// Unit-024 check: run the signal program as pid 1. Its own
/// checks gate its exit code (handler delivery, masks, ignore,
/// pause and wait interruption, stop/continue/terminate
/// statuses, execve disposition rules, fault delivery,
/// SIGKILL, tkill/tgkill and process-group kill); the kernel
/// then verifies the table is clean with pids 2-7 allocated.
fn signals_check() -> bool {
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) = process_scheduler(SIGNAL_CODE, b"signal")
        else {
            serial_write("FerrumOS: signal scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: signal program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        if next_pid != 8 || live != 0 || sys(SYS_GETPID, 0, 0, 0) != 1 {
            serial_write("FerrumOS: signal process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: unit-024 verified\n");
        true
    }
}


/// Unit-025 check: run the pipe program as pid 1. Its own
/// checks gate its exit code (pipe/pipe2/fcntl semantics,
/// blocking read and atomic/large writes between parent and
/// child, EOF, SIGPIPE in every disposition, -EINTR and
/// SA_RESTART, O_CLOEXEC across execve, -EMFILE); the kernel
/// then verifies the table is clean with pids 2-9 allocated
/// and no pipe or description left open.
fn pipes_check() -> bool {
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(PIPE_CODE, b"pipe", 0x3000, 8192)
        else {
            serial_write("FerrumOS: pipe scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: pipe program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_pipe_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        if next_pid != 10
            || live != 0
            || open_pipes != 0
            || open_pipe_descs != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: pipe process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: unit-025 verified\n");
        true
    }
}

/// Unit-026 check: readiness (poll, ppoll, select, pselect6).
/// The direct dispatch is checked first for exact revents and
/// set masks (negative and invalid descriptors, a regular
/// file, stdin at EOF, the console, pipe data, EOF and the
/// no-reader error), finite timeouts elapsing against the
/// tick clock with the remaining time written back, and exact
/// validation errors. Then the ring-3 readiness program runs
/// as pid 1: blocking wakeups from a peer, -EINTR with
/// SA_RESTART, atomic ppoll/pselect6 signal-mask swap and
/// restore, a full pipe, and process-context validation. The
/// kernel then verifies the table is clean with pids 2-4
/// allocated and no pipe or description left open.
fn readiness_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PollFd {
        fd: i32,
        events: u16,
        revents: u16,
    }
    fn now_ms() -> i64 {
        let mut ts = [0i64; 2];
        if sys(SYS_CLOCK_GETTIME, 1, ts.as_mut_ptr() as u64, 0) != 0 {
            return -1;
        }
        ts[0] * 1000 + ts[1] / 1_000_000
    }

    // A regular file and a pipe, for immediate readiness.
    let file_fd = sys(
        SYS_OPEN,
        c"/ready.txt".as_ptr() as u64,
        O_RDWR | O_CREAT | O_TRUNC,
        0o644,
    );
    check!(file_fd >= 3, "FerrumOS: readiness open failed\n");
    check!(
        sys(SYS_WRITE, file_fd as u64, b"ready".as_ptr() as u64, 5) == 5,
        "FerrumOS: readiness write failed\n"
    );
    let mut pipe_fds = [0i32; 2];
    check!(
        sys(SYS_PIPE, pipe_fds.as_mut_ptr() as u64, 0, 0) == 0,
        "FerrumOS: readiness pipe failed\n"
    );
    let (pipe_r, pipe_w) = (pipe_fds[0], pipe_fds[1]);

    // Exact revents: ignored, invalid, empty pipe, writable
    // pipe, regular file, stdin EOF, console, no events.
    let mut entries = [
        PollFd { fd: -1, events: POLLIN, revents: 0x1234 },
        PollFd { fd: 999, events: POLLIN, revents: 0 },
        PollFd { fd: pipe_r, events: POLLIN, revents: 0x1234 },
        PollFd { fd: pipe_w, events: POLLOUT | POLLWRNORM, revents: 0 },
        PollFd {
            fd: file_fd as i32,
            events: POLLIN | POLLOUT | POLLRDNORM | POLLWRNORM,
            revents: 0,
        },
        PollFd { fd: 0, events: POLLIN, revents: 0 },
        PollFd { fd: 1, events: POLLOUT, revents: 0 },
        PollFd { fd: pipe_r, events: 0, revents: 0x1234 },
    ];
    check!(
        sys(SYS_POLL, entries.as_mut_ptr() as u64, 8, 0) == 5,
        "FerrumOS: poll immediate count mismatch\n"
    );
    check!(
        entries[0].revents == 0
            && entries[1].revents == POLLNVAL
            && entries[2].revents == 0
            && entries[3].revents == POLLOUT | POLLWRNORM
            && entries[4].revents
                == POLLIN | POLLOUT | POLLRDNORM | POLLWRNORM
            && entries[5].revents == POLLHUP
            && entries[6].revents == POLLOUT
            && entries[7].revents == 0,
        "FerrumOS: poll immediate revents mismatch\n"
    );

    // Pipe data, then select over the same descriptors.
    check!(
        sys(SYS_WRITE, pipe_w as u64, b"x".as_ptr() as u64, 1) == 1,
        "FerrumOS: readiness pipe write failed\n"
    );
    let mut one = [PollFd {
        fd: pipe_r,
        events: POLLIN | POLLRDNORM,
        revents: 0,
    }];
    check!(
        sys(SYS_POLL, one.as_mut_ptr() as u64, 1, 0) == 1
            && one[0].revents == POLLIN | POLLRDNORM,
        "FerrumOS: poll pipe data mismatch\n"
    );
    let nfds = (pipe_w + 1) as u64;
    let mut rset: u64 =
        (1u64 << pipe_r) | (1u64 << file_fd) | 1;
    let mut wset: u64 =
        (1u64 << pipe_w) | (1u64 << file_fd) | (1u64 << 1);
    let mut eset: u64 = 1u64 << pipe_r;
    let mut tv = [1i64, 0];
    check!(
        syscall(
            SYS_SELECT,
            [
                nfds,
                core::ptr::addr_of_mut!(rset) as u64,
                core::ptr::addr_of_mut!(wset) as u64,
                core::ptr::addr_of_mut!(eset) as u64,
                tv.as_mut_ptr() as u64,
                0,
            ],
        ) == 6,
        "FerrumOS: select immediate count mismatch\n"
    );
    check!(
        rset == (1u64 << pipe_r) | (1u64 << file_fd) | 1
            && wset == (1u64 << pipe_w) | (1u64 << file_fd) | (1u64 << 1)
            && eset == 0,
        "FerrumOS: select immediate masks mismatch\n"
    );
    let remaining_us = tv[0] * 1_000_000 + tv[1];
    check!(
        (900_000..=1_000_000).contains(&remaining_us),
        "FerrumOS: select remaining timeval mismatch\n"
    );

    // EOF: data plus hangup, then hangup alone.
    check!(sys(SYS_CLOSE, pipe_w as u64, 0, 0) == 0,
        "FerrumOS: readiness close writer failed\n");
    one[0].events = POLLIN;
    one[0].revents = 0;
    check!(
        sys(SYS_POLL, one.as_mut_ptr() as u64, 1, 0) == 1
            && one[0].revents == POLLIN | POLLHUP,
        "FerrumOS: poll data hangup mismatch\n"
    );
    let mut byte = [0u8; 1];
    check!(
        sys(SYS_READ, pipe_r as u64, byte.as_mut_ptr() as u64, 1) == 1
            && byte[0] == b'x',
        "FerrumOS: readiness pipe read failed\n"
    );
    one[0].revents = 0;
    check!(
        sys(SYS_POLL, one.as_mut_ptr() as u64, 1, 0) == 1
            && one[0].revents == POLLHUP,
        "FerrumOS: poll hangup mismatch\n"
    );
    check!(sys(SYS_CLOSE, pipe_r as u64, 0, 0) == 0,
        "FerrumOS: readiness close reader failed\n");

    // No reader: POLLERR with POLLOUT, and select reports the
    // write end ready for both reading and writing.
    check!(
        sys(SYS_PIPE, pipe_fds.as_mut_ptr() as u64, 0, 0) == 0,
        "FerrumOS: readiness second pipe failed\n"
    );
    let (pipe_r, pipe_w) = (pipe_fds[0], pipe_fds[1]);
    check!(sys(SYS_CLOSE, pipe_r as u64, 0, 0) == 0,
        "FerrumOS: readiness close second reader failed\n");
    one[0] = PollFd { fd: pipe_w, events: POLLOUT, revents: 0 };
    check!(
        sys(SYS_POLL, one.as_mut_ptr() as u64, 1, 0) == 1
            && one[0].revents == POLLERR | POLLOUT,
        "FerrumOS: poll no-reader mismatch\n"
    );
    rset = 1u64 << pipe_w;
    wset = 1u64 << pipe_w;
    tv = [0, 0];
    check!(
        syscall(
            SYS_SELECT,
            [
                (pipe_w + 1) as u64,
                core::ptr::addr_of_mut!(rset) as u64,
                core::ptr::addr_of_mut!(wset) as u64,
                0,
                tv.as_mut_ptr() as u64,
                0,
            ],
        ) == 2
            && rset == 1u64 << pipe_w
            && wset == 1u64 << pipe_w,
        "FerrumOS: select no-reader mismatch\n"
    );
    check!(sys(SYS_CLOSE, pipe_w as u64, 0, 0) == 0,
        "FerrumOS: readiness close second writer failed\n");
    serial_write("FerrumOS: poll select immediate OK\n");

    // Finite timeouts elapse, with remaining time written back.
    check!(
        sys(SYS_PIPE, pipe_fds.as_mut_ptr() as u64, 0, 0) == 0,
        "FerrumOS: readiness third pipe failed\n"
    );
    let (pipe_r, pipe_w) = (pipe_fds[0], pipe_fds[1]);
    one[0] = PollFd { fd: pipe_r, events: POLLIN, revents: 0x1234 };
    let start = now_ms();
    check!(
        sys(SYS_POLL, one.as_mut_ptr() as u64, 1, 30) == 0
            && one[0].revents == 0
            && now_ms() - start >= 30,
        "FerrumOS: poll timeout mismatch\n"
    );
    rset = 1u64 << pipe_r;
    tv = [0, 40_000];
    let start = now_ms();
    check!(
        syscall(
            SYS_SELECT,
            [
                (pipe_r + 1) as u64,
                core::ptr::addr_of_mut!(rset) as u64,
                0,
                0,
                tv.as_mut_ptr() as u64,
                0,
            ],
        ) == 0
            && rset == 0
            && tv == [0, 0]
            && now_ms() - start >= 40,
        "FerrumOS: select timeout mismatch\n"
    );
    let mut ts = [0i64, 20_000_000];
    check!(
        syscall(
            SYS_PPOLL,
            [one.as_mut_ptr() as u64, 1, ts.as_mut_ptr() as u64, 0, 8, 0],
        ) == 0
            && ts == [0, 0],
        "FerrumOS: ppoll timeout mismatch\n"
    );
    rset = 1u64 << pipe_r;
    ts = [0, 20_000_000];
    check!(
        syscall(
            SYS_PSELECT6,
            [
                (pipe_r + 1) as u64,
                core::ptr::addr_of_mut!(rset) as u64,
                0,
                0,
                ts.as_mut_ptr() as u64,
                0,
            ],
        ) == 0
            && rset == 0
            && ts == [0, 0],
        "FerrumOS: pselect timeout mismatch\n"
    );
    check!(
        sys(SYS_CLOSE, pipe_r as u64, 0, 0) == 0
            && sys(SYS_CLOSE, pipe_w as u64, 0, 0) == 0,
        "FerrumOS: readiness close third pipe failed\n"
    );
    serial_write("FerrumOS: poll select timeout OK\n");

    // Exact validation errors on the direct dispatch.
    check!(sys(SYS_POLL, 0, 65, 0) == -EINVAL,
        "FerrumOS: poll nfds EINVAL mismatch\n");
    check!(sys(SYS_POLL, 0, 1, 0) == -EFAULT,
        "FerrumOS: poll array EFAULT mismatch\n");
    check!(
        syscall(SYS_SELECT, [u64::MAX, 0, 0, 0, 0, 0]) == -EINVAL,
        "FerrumOS: select nfds EINVAL mismatch\n"
    );
    check!(
        syscall(SYS_SELECT, [1025, 0, 0, 0, 0, 0]) == -EINVAL,
        "FerrumOS: select nfds cap mismatch\n"
    );
    rset = 1u64 << 9;
    tv = [0, 0];
    check!(
        syscall(
            SYS_SELECT,
            [
                10,
                core::ptr::addr_of_mut!(rset) as u64,
                0,
                0,
                tv.as_mut_ptr() as u64,
                0,
            ],
        ) == -EBADF,
        "FerrumOS: select EBADF mismatch\n"
    );
    tv = [0, -1];
    check!(
        syscall(SYS_SELECT, [0, 0, 0, 0, tv.as_mut_ptr() as u64, 0])
            == -EINVAL,
        "FerrumOS: select timeval EINVAL mismatch\n"
    );
    ts = [0, 1_000_000_000];
    check!(
        syscall(SYS_PPOLL, [0, 0, ts.as_mut_ptr() as u64, 0, 8, 0])
            == -EINVAL,
        "FerrumOS: ppoll timespec EINVAL mismatch\n"
    );
    let mask: u64 = 0;
    check!(
        syscall(
            SYS_PPOLL,
            [0, 0, 0, core::ptr::addr_of!(mask) as u64, 7, 0],
        ) == -EINVAL,
        "FerrumOS: ppoll sigsetsize EINVAL mismatch\n"
    );
    ts = [-1, 0];
    check!(
        syscall(SYS_PSELECT6, [0, 0, 0, 0, ts.as_mut_ptr() as u64, 0])
            == -EINVAL,
        "FerrumOS: pselect timespec EINVAL mismatch\n"
    );
    let sigmask_arg = [core::ptr::addr_of!(mask) as u64, 7];
    ts = [0, 0];
    check!(
        syscall(
            SYS_PSELECT6,
            [0, 0, 0, 0, ts.as_mut_ptr() as u64, sigmask_arg.as_ptr() as u64],
        ) == -EINVAL,
        "FerrumOS: pselect sigmask EINVAL mismatch\n"
    );
    serial_write("FerrumOS: readiness direct validation OK\n");

    check!(sys(SYS_CLOSE, file_fd as u64, 0, 0) == 0,
        "FerrumOS: readiness close file failed\n");
    check!(
        sys(SYS_UNLINK, c"/ready.txt".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: readiness unlink failed\n"
    );

    // The ring-3 program: blocking, signals and mask swap.
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(READY_CODE, b"ready", 0x3000, 8192)
        else {
            serial_write("FerrumOS: readiness scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: readiness program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_pipe_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        if next_pid != 5
            || live != 0
            || open_pipes != 0
            || open_pipe_descs != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: readiness process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: unit-026 verified\n");
        true
    }
}


/// Unit-027 epoll program: a ring-3 program that checks a
/// blocking epoll_wait waking on a child's write with the
/// registered data value, an instance shared across fork (the
/// child registers and writes, the parent's wait completes),
/// -EINTR from a SA_RESTART handler, epoll_pwait's atomic
/// signal-mask swap and restore, and exact timeout and
/// validation results. The same program passes unchanged on
/// host Linux. Each mismatch exits with its own code
/// (210-240). Its data segment sits at 0x404000 with an 8 KiB
/// BSS; the handler flag lives in that BSS.
const EPOLL_CODE: &[u8] = &[
    0xf3, 0x0f, 0x1e, 0xfa, 0x41, 0x57, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x41, 0x56, 0x45, 0x31, 0xc9, 0xb8, 0x16, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xd6, 0x41, 0x55, 0x41, 0x54, 0x55, 0x53, 0x48, 0x81, 0xec,
    0xa8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x34, 0x0f, 0x05, 0x41,
    0xbe, 0xd2, 0x00, 0x00, 0x00, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x1a, 0x06,
    0x00, 0x00, 0x48, 0x89, 0xc2, 0xbf, 0x00, 0x00, 0x08, 0x00, 0xb8, 0x23,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x41, 0xbe, 0xd3, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x8e, 0xf5,
    0x05, 0x00, 0x00, 0xbb, 0x01, 0x00, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x44,
    0x01, 0x00, 0x00, 0x00, 0x48, 0x63, 0x54, 0x24, 0x34, 0x48, 0x89, 0xef,
    0x4c, 0x8d, 0x54, 0x24, 0x44, 0xb8, 0xe9, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xde, 0x48, 0xc7, 0x44, 0x24, 0x48, 0xa1, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x89, 0xc2, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xdc, 0x05, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x0f, 0x88,
    0xc8, 0x05, 0x00, 0x00, 0x75, 0x22, 0x48, 0x63, 0x7c, 0x24, 0x38, 0xbe,
    0xf0, 0x17, 0x40, 0x00, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xda, 0x0f, 0x05,
    0xb8, 0xe7, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xe6, 0x4c,
    0x89, 0xe2, 0x0f, 0x05, 0x48, 0x8d, 0x5c, 0x24, 0x70, 0x49, 0x83, 0xca,
    0xff, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe8, 0x00, 0x00, 0x00,
    0xba, 0x04, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f,
    0x05, 0x49, 0x89, 0xc6, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x66, 0x05,
    0x00, 0x00, 0x83, 0x7c, 0x24, 0x70, 0x01, 0x0f, 0x85, 0x5b, 0x05, 0x00,
    0x00, 0x48, 0x81, 0x7c, 0x24, 0x74, 0xa1, 0x00, 0x00, 0x00, 0x0f, 0x85,
    0x4c, 0x05, 0x00, 0x00, 0x31, 0xc0, 0x48, 0x8d, 0x6c, 0x24, 0x14, 0x45,
    0x31, 0xed, 0x45, 0x31, 0xd2, 0x89, 0x44, 0x24, 0x14, 0x4c, 0x89, 0xe7,
    0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xee, 0x4c, 0x89, 0xea, 0x0f,
    0x05, 0x49, 0x39, 0xc4, 0x0f, 0x85, 0x3a, 0x05, 0x00, 0x00, 0x83, 0x7c,
    0x24, 0x14, 0x00, 0x0f, 0x85, 0x2f, 0x05, 0x00, 0x00, 0x4c, 0x8d, 0x64,
    0x24, 0x13, 0xc6, 0x44, 0x24, 0x13, 0x00, 0x4c, 0x89, 0xe8, 0x4c, 0x89,
    0xf2, 0x48, 0x63, 0x7c, 0x24, 0x34, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48,
    0x83, 0xe8, 0x01, 0x41, 0xbe, 0xd8, 0x00, 0x00, 0x00, 0x0f, 0x85, 0xd5,
    0x04, 0x00, 0x00, 0x80, 0x7c, 0x24, 0x13, 0x78, 0x0f, 0x85, 0xca, 0x04,
    0x00, 0x00, 0xbf, 0xf8, 0x17, 0x40, 0x00, 0xe8, 0xe8, 0x05, 0x00, 0x00,
    0x48, 0x8d, 0x7c, 0x24, 0x3c, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xee, 0x4c, 0x89,
    0xea, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xd9,
    0x04, 0x00, 0x00, 0xb8, 0x23, 0x01, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x49, 0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02, 0x0f,
    0x8e, 0xc7, 0x04, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x49, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0xbc, 0x04, 0x00, 0x00,
    0x75, 0x70, 0xc7, 0x44, 0x24, 0x50, 0x01, 0x00, 0x00, 0x00, 0x48, 0x63,
    0x54, 0x24, 0x3c, 0x4c, 0x8d, 0x54, 0x24, 0x50, 0x4c, 0x89, 0xef, 0x48,
    0xc7, 0x44, 0x24, 0x54, 0xb2, 0x00, 0x00, 0x00, 0xb8, 0xe9, 0x00, 0x00,
    0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74,
    0x15, 0x45, 0x31, 0xd2, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0x4c, 0x89, 0xf6, 0x4c, 0x89, 0xf2, 0x0f, 0x05, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24, 0x40, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0xf2, 0x17, 0x40, 0x00, 0x48, 0x89,
    0xc2, 0x0f, 0x05, 0x31, 0xd2, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x41, 0xba, 0x88, 0x13, 0x00, 0x00,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xef, 0xb8, 0xe8, 0x00,
    0x00, 0x00, 0xba, 0x04, 0x00, 0x00, 0x00, 0x48, 0x89, 0xde, 0x0f, 0x05,
    0x49, 0x89, 0xc7, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x07, 0x04, 0x00,
    0x00, 0x83, 0x7c, 0x24, 0x70, 0x01, 0x0f, 0x85, 0xfc, 0x03, 0x00, 0x00,
    0x48, 0x81, 0x7c, 0x24, 0x74, 0xb2, 0x00, 0x00, 0x00, 0x0f, 0x85, 0xed,
    0x03, 0x00, 0x00, 0x31, 0xc0, 0x45, 0x31, 0xd2, 0x31, 0xd2, 0x4c, 0x89,
    0xf7, 0x89, 0x44, 0x24, 0x14, 0x48, 0x89, 0xee, 0xb8, 0x3d, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x49, 0x39, 0xc6, 0x0f, 0x85, 0xec, 0x03, 0x00, 0x00,
    0x83, 0x7c, 0x24, 0x14, 0x00, 0x0f, 0x85, 0xe1, 0x03, 0x00, 0x00, 0xbf,
    0x20, 0x18, 0x40, 0x00, 0x45, 0x31, 0xf6, 0xe8, 0xa4, 0x04, 0x00, 0x00,
    0x4c, 0x89, 0x74, 0x24, 0x68, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48,
    0xc7, 0x44, 0x24, 0x50, 0xc0, 0x17, 0x40, 0x00, 0x48, 0x8d, 0x74, 0x24,
    0x50, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x31, 0xd2, 0x48, 0xc7, 0x44,
    0x24, 0x58, 0x00, 0x00, 0x00, 0x14, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0xbf,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x60, 0xe0, 0x17, 0x40,
    0x00, 0x0f, 0x05, 0x49, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x99,
    0x03, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24, 0x3c, 0x45, 0x31, 0xd2, 0x4c,
    0x89, 0xe6, 0x4c, 0x89, 0xfa, 0x0f, 0x05, 0x48, 0x83, 0xe8, 0x01, 0x0f,
    0x85, 0x77, 0x03, 0x00, 0x00, 0x45, 0x31, 0xdb, 0xb8, 0x39, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xf7, 0x4c, 0x89, 0xf6, 0x44, 0x89, 0x1d, 0xaa, 0x2d,
    0x00, 0x00, 0x4c, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x89, 0x44, 0x24, 0x08,
    0x48, 0x89, 0xc7, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0x61,
    0x03, 0x00, 0x00, 0x75, 0x51, 0xb8, 0x6e, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xfa, 0x0f, 0x05, 0x48, 0x89, 0x04, 0x24, 0x41, 0xbc, 0xc8, 0x00, 0x00,
    0x00, 0x41, 0xbf, 0x3e, 0x00, 0x00, 0x00, 0x41, 0xbe, 0x0a, 0x00, 0x00,
    0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x31, 0xd2, 0x4c, 0x89, 0xf8, 0x4c, 0x89, 0xf6, 0x0f, 0x05,
    0xb8, 0x18, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x41, 0x83, 0xec, 0x01, 0x75, 0xd6, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x41, 0xba, 0x88, 0x13, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x4c, 0x89, 0xef, 0xb8, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xde, 0xba, 0x04, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfc,
    0x0f, 0x85, 0xde, 0x02, 0x00, 0x00, 0x8b, 0x05, 0x10, 0x2d, 0x00, 0x00,
    0x85, 0xc0, 0x0f, 0x8e, 0xd0, 0x02, 0x00, 0x00, 0x31, 0xff, 0x45, 0x31,
    0xe4, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x89, 0x7c, 0x24,
    0x14, 0x48, 0x89, 0xee, 0x48, 0x8b, 0x7c, 0x24, 0x08, 0x4c, 0x89, 0xe2,
    0x0f, 0x05, 0x48, 0x39, 0xc7, 0x0f, 0x85, 0xb9, 0x02, 0x00, 0x00, 0x44,
    0x8b, 0x74, 0x24, 0x14, 0x45, 0x85, 0xf6, 0x0f, 0x85, 0xab, 0x02, 0x00,
    0x00, 0xbf, 0x50, 0x18, 0x40, 0x00, 0x4c, 0x8d, 0x7c, 0x24, 0x18, 0xbd,
    0x0e, 0x00, 0x00, 0x00, 0xe8, 0x3f, 0x03, 0x00, 0x00, 0x31, 0xf6, 0x41,
    0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x48, 0x89, 0x74, 0x24,
    0x20, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xe7, 0x48, 0x89,
    0x74, 0x24, 0x28, 0x4c, 0x89, 0xe2, 0x4c, 0x89, 0xfe, 0x48, 0xc7, 0x44,
    0x24, 0x18, 0x00, 0x02, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0x72, 0x02, 0x00, 0x00, 0x31, 0xc9, 0x45, 0x31,
    0xd2, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x89, 0x0d, 0x71,
    0x2c, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbe, 0x0a, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xc7, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x49,
    0x89, 0xc4, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x34, 0x02, 0x00, 0x00, 0x49,
    0x83, 0xca, 0xff, 0x4c, 0x8d, 0x44, 0x24, 0x20, 0x4c, 0x89, 0xef, 0x48,
    0x89, 0xde, 0x41, 0xb9, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x19, 0x01, 0x00,
    0x00, 0xba, 0x04, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xfc,
    0x0f, 0x85, 0x40, 0x02, 0x00, 0x00, 0x8b, 0x05, 0x20, 0x2c, 0x00, 0x00,
    0x83, 0xe8, 0x01, 0x0f, 0x85, 0x31, 0x02, 0x00, 0x00, 0x31, 0xc0, 0x48,
    0x8d, 0x54, 0x24, 0x28, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xc0, 0x48, 0x89, 0x44, 0x24, 0x28, 0x45, 0x31, 0xc9, 0xbf, 0x02, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48, 0x85,
    0xc0, 0x0f, 0x85, 0xf8, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x28,
    0x48, 0x23, 0x44, 0x24, 0x18, 0x0f, 0x84, 0xdd, 0x01, 0x00, 0x00, 0x41,
    0xbc, 0x01, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x31, 0xd2,
    0x4c, 0x89, 0xfe, 0x4c, 0x89, 0xe7, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0xb4, 0x01, 0x00, 0x00, 0xbf, 0x80, 0x18, 0x40, 0x00, 0xbd, 0xe8,
    0x00, 0x00, 0x00, 0xe8, 0x2c, 0x02, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x48, 0x89, 0xe8, 0x41, 0xba, 0x1e, 0x00, 0x00, 0x00, 0x4c,
    0x89, 0xef, 0x48, 0x89, 0xde, 0xba, 0x04, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x49, 0x89, 0xc7, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xf6, 0x01, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xfa, 0x0f, 0x05, 0x48,
    0x83, 0xf8, 0xea, 0x0f, 0x85, 0xd6, 0x01, 0x00, 0x00, 0xbf, 0xe7, 0x03,
    0x00, 0x00, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xf7, 0x0f, 0x85, 0xb4, 0x01, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24,
    0x3c, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x0f, 0x85,
    0x95, 0x01, 0x00, 0x00, 0x48, 0x63, 0x54, 0x24, 0x3c, 0xb8, 0xe9, 0x00,
    0x00, 0x00, 0x4c, 0x89, 0xef, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xf2, 0x0f, 0x85, 0x6e, 0x01, 0x00, 0x00, 0x4c, 0x8d, 0x44, 0x24,
    0x20, 0xb8, 0x19, 0x01, 0x00, 0x00, 0x48, 0x89, 0xde, 0x4c, 0x89, 0xe2,
    0x41, 0xb9, 0x04, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea,
    0x0f, 0x85, 0x41, 0x01, 0x00, 0x00, 0x48, 0x63, 0x7c, 0x24, 0x40, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0xf4, 0x17, 0x40, 0x00, 0x4c, 0x89,
    0xe0, 0x0f, 0x05, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xef, 0x4c, 0x89, 0xfe,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf2, 0x0f, 0x85, 0x0c, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xe8, 0x48, 0x89, 0xde, 0xba, 0x04, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xe8, 0x01, 0x0f, 0x85, 0xea, 0x00, 0x00, 0x00, 0x48,
    0x81, 0x7c, 0x24, 0x74, 0xb2, 0x00, 0x00, 0x00, 0x0f, 0x85, 0xdb, 0x00,
    0x00, 0x00, 0xbf, 0xa8, 0x18, 0x40, 0x00, 0xe8, 0x2c, 0x01, 0x00, 0x00,
    0x0f, 0x1f, 0x40, 0x00, 0x31, 0xd2, 0x49, 0x63, 0xfe, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x41, 0xbe, 0xd6, 0x00, 0x00, 0x00, 0xeb, 0xe0,
    0x41, 0xbe, 0xd4, 0x00, 0x00, 0x00, 0xeb, 0xd8, 0x41, 0xbe, 0xd5, 0x00,
    0x00, 0x00, 0xeb, 0xd0, 0x41, 0xbe, 0xd7, 0x00, 0x00, 0x00, 0xeb, 0xc8,
    0x41, 0xbe, 0xdc, 0x00, 0x00, 0x00, 0xeb, 0xc0, 0x41, 0xbe, 0xd9, 0x00,
    0x00, 0x00, 0xeb, 0xb8, 0x41, 0xbe, 0xda, 0x00, 0x00, 0x00, 0xeb, 0xb0,
    0x41, 0xbe, 0xdb, 0x00, 0x00, 0x00, 0xeb, 0xa8, 0x41, 0xbe, 0xdd, 0x00,
    0x00, 0x00, 0xeb, 0xa0, 0x41, 0xbe, 0xdf, 0x00, 0x00, 0x00, 0xeb, 0x98,
    0x41, 0xbe, 0xde, 0x00, 0x00, 0x00, 0xeb, 0x90, 0x41, 0xbe, 0xe1, 0x00,
    0x00, 0x00, 0xeb, 0x88, 0x41, 0xbe, 0xe0, 0x00, 0x00, 0x00, 0xeb, 0x80,
    0x41, 0xbe, 0xe2, 0x00, 0x00, 0x00, 0xe9, 0x75, 0xff, 0xff, 0xff, 0x41,
    0xbe, 0xe4, 0x00, 0x00, 0x00, 0xe9, 0x6a, 0xff, 0xff, 0xff, 0x41, 0xbe,
    0xe3, 0x00, 0x00, 0x00, 0xe9, 0x5f, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xe8,
    0x00, 0x00, 0x00, 0xe9, 0x54, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xe7, 0x00,
    0x00, 0x00, 0xe9, 0x49, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xe6, 0x00, 0x00,
    0x00, 0xe9, 0x3e, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xe5, 0x00, 0x00, 0x00,
    0xe9, 0x33, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xf0, 0x00, 0x00, 0x00, 0xe9,
    0x28, 0xff, 0xff, 0xff, 0x41, 0xbe, 0xef, 0x00, 0x00, 0x00, 0xe9, 0x1d,
    0xff, 0xff, 0xff, 0x41, 0xbe, 0xee, 0x00, 0x00, 0x00, 0xe9, 0x12, 0xff,
    0xff, 0xff, 0x41, 0xbe, 0xed, 0x00, 0x00, 0x00, 0xe9, 0x07, 0xff, 0xff,
    0xff, 0x41, 0xbe, 0xec, 0x00, 0x00, 0x00, 0xe9, 0xfc, 0xfe, 0xff, 0xff,
    0x41, 0xbe, 0xeb, 0x00, 0x00, 0x00, 0xe9, 0xf1, 0xfe, 0xff, 0xff, 0x41,
    0xbe, 0xea, 0x00, 0x00, 0x00, 0xe9, 0xe6, 0xfe, 0xff, 0xff, 0x41, 0xbe,
    0xe9, 0x00, 0x00, 0x00, 0xe9, 0xdb, 0xfe, 0xff, 0xff, 0x0f, 0x1f, 0x00,
    0x80, 0x3f, 0x00, 0x48, 0x89, 0xfe, 0x74, 0x2d, 0xb8, 0x01, 0x00, 0x00,
    0x00, 0x0f, 0x1f, 0x00, 0x48, 0x89, 0xc2, 0x48, 0x83, 0xc0, 0x01, 0x80,
    0x7c, 0x06, 0xff, 0x00, 0x75, 0xf2, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48,
    0x63, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48,
    0x89, 0xc7, 0x0f, 0x05, 0xc3, 0x31, 0xd2, 0xeb, 0xe5, 0x0f, 0x1f, 0x80,
    0x00, 0x00, 0x00, 0x00, 0xf3, 0x0f, 0x1e, 0xfa, 0x8b, 0x05, 0x36, 0x29,
    0x00, 0x00, 0x83, 0xc0, 0x01, 0x89, 0x05, 0x2d, 0x29, 0x00, 0x00, 0xc3,
    0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x90,
    0xf3, 0x0f, 0x1e, 0xfa, 0x48, 0xc7, 0xc0, 0x0f, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x0f, 0x0b, 0x00, 0x78, 0x00, 0x79, 0x00, 0x7a, 0x00, 0x00, 0x00,
    0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x65, 0x70,
    0x6f, 0x6c, 0x6c, 0x20, 0x62, 0x6c, 0x6f, 0x63, 0x6b, 0x69, 0x6e, 0x67,
    0x20, 0x77, 0x61, 0x6b, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x65, 0x70, 0x6f, 0x6c, 0x6c, 0x20, 0x66, 0x6f, 0x72, 0x6b,
    0x20, 0x73, 0x68, 0x61, 0x72, 0x65, 0x64, 0x20, 0x69, 0x6e, 0x73, 0x74,
    0x61, 0x6e, 0x63, 0x65, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x65, 0x70, 0x6f, 0x6c, 0x6c, 0x20, 0x73, 0x69, 0x67, 0x6e,
    0x61, 0x6c, 0x20, 0x45, 0x49, 0x4e, 0x54, 0x52, 0x20, 0x72, 0x65, 0x73,
    0x74, 0x61, 0x72, 0x74, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x65, 0x72, 0x72, 0x75, 0x6d, 0x4f, 0x53,
    0x3a, 0x20, 0x65, 0x70, 0x6f, 0x6c, 0x6c, 0x20, 0x70, 0x77, 0x61, 0x69,
    0x74, 0x20, 0x73, 0x69, 0x67, 0x6d, 0x61, 0x73, 0x6b, 0x20, 0x45, 0x49,
    0x4e, 0x54, 0x52, 0x20, 0x4f, 0x4b, 0x0a, 0x00, 0x46, 0x65, 0x72, 0x72,
    0x75, 0x6d, 0x4f, 0x53, 0x3a, 0x20, 0x65, 0x70, 0x6f, 0x6c, 0x6c, 0x20,
    0x74, 0x69, 0x6d, 0x65, 0x6f, 0x75, 0x74, 0x20, 0x76, 0x61, 0x6c, 0x69,
    0x64, 0x61, 0x74, 0x69, 0x6f, 0x6e, 0x20, 0x4f, 0x4b, 0x0a, 0x00,
];

/// Unit-027 check: epoll (epoll_create, epoll_create1,
/// epoll_ctl, epoll_wait, epoll_pwait). The direct dispatch
/// is checked first: creation flags and descriptor shape,
/// exact ctl errors, level-triggered, edge-triggered (quiet
/// until a new write) and one-shot delivery with re-arm by
/// MOD, DEL, wait validation and timeouts, EPOLLHUP/EPOLLERR
/// reported unasked, stdin/stdout interests, nesting with
/// -ELOOP on a loop and past the depth of five, EPOLLEXCLUSIVE
/// claiming an edge for one instance, maxevents truncation
/// keeping the rest deliverable, and a dup keeping an
/// interest alive after the registered number closes. Then
/// the ring-3 program runs as pid 1 for blocking, fork
/// sharing, -EINTR and the pwait mask swap. Every expectation
/// was verified against the host Linux kernel first.
fn epoll_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct EpollEvent {
        events: u32,
        data: u64,
    }
    fn ctl(ep: i64, op: u64, fd: i64, events: u32, data: u64) -> i64 {
        let event = EpollEvent { events, data };
        syscall(
            SYS_EPOLL_CTL,
            [ep as u64, op, fd as u64, core::ptr::addr_of!(event) as u64, 0, 0],
        )
    }
    fn wait(ep: i64, maxevents: i64, timeout_ms: i64) -> (i64, [EpollEvent; 4]) {
        let mut out = [EpollEvent { events: 0, data: 0 }; 4];
        let n = syscall(
            SYS_EPOLL_WAIT,
            [
                ep as u64,
                out.as_mut_ptr() as u64,
                maxevents as u64,
                timeout_ms as u64,
                0,
                0,
            ],
        );
        (n, out)
    }
    fn now_ms() -> i64 {
        let mut ts = [0i64; 2];
        if sys(SYS_CLOCK_GETTIME, 1, ts.as_mut_ptr() as u64, 0) != 0 {
            return -1;
        }
        ts[0] * 1000 + ts[1] / 1_000_000
    }
    fn pipe_pair() -> Option<(i64, i64)> {
        let mut fds = [0i32; 2];
        if sys(SYS_PIPE, fds.as_mut_ptr() as u64, 0, 0) != 0 {
            return None;
        }
        Some((i64::from(fds[0]), i64::from(fds[1])))
    }
    fn close(fd: i64) -> bool {
        sys(SYS_CLOSE, fd as u64, 0, 0) == 0
    }
    fn write_byte(fd: i64, byte: u8) -> bool {
        sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(byte) as u64, 1) == 1
    }
    fn drain(fd: i64, count: usize) -> bool {
        let mut buf = [0u8; 16];
        sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, count as u64)
            == count as i64
    }

    // Creation and descriptor shape.
    check!(
        syscall(SYS_EPOLL_CREATE1, [0x1234, 0, 0, 0, 0, 0]) == -EINVAL,
        "FerrumOS: epoll_create1 flags mismatch\n"
    );
    check!(
        syscall(SYS_EPOLL_CREATE, [0, 0, 0, 0, 0, 0]) == -EINVAL,
        "FerrumOS: epoll_create size mismatch\n"
    );
    let ep = syscall(SYS_EPOLL_CREATE1, [O_CLOEXEC, 0, 0, 0, 0, 0]);
    check!(ep >= 3, "FerrumOS: epoll_create1 failed\n");
    check!(
        sys(SYS_FCNTL, ep as u64, 1, 0) == 1,
        "FerrumOS: epoll cloexec mismatch\n"
    );
    check!(
        sys(SYS_FCNTL, ep as u64, 3, 0) == O_RDWR as i64,
        "FerrumOS: epoll getfl mismatch\n"
    );
    let mut stat = [0u8; 144];
    check!(
        sys(SYS_FSTAT, ep as u64, stat.as_mut_ptr() as u64, 0) == 0
            && u32::from_le_bytes([stat[24], stat[25], stat[26], stat[27]])
                == 0o600,
        "FerrumOS: epoll fstat mismatch\n"
    );
    let mut byte = 0u8;
    check!(
        sys(SYS_READ, ep as u64, core::ptr::addr_of_mut!(byte) as u64, 1)
            == -EINVAL
            && sys(SYS_WRITE, ep as u64, b"x".as_ptr() as u64, 1) == -EINVAL
            && sys(SYS_LSEEK, ep as u64, 0, 0) == 0,
        "FerrumOS: epoll read write lseek mismatch\n"
    );

    let Some((pipe_r, pipe_w)) = pipe_pair() else {
        serial_write("FerrumOS: epoll pipe failed\n");
        return false;
    };
    let file_fd = sys(
        SYS_OPEN,
        c"/epoll.txt".as_ptr() as u64,
        O_RDWR | O_CREAT | O_TRUNC,
        0o644,
    );
    check!(file_fd >= 3, "FerrumOS: epoll open failed\n");

    // Exact ctl errors, in Linux's order.
    check!(ctl(999, EPOLL_CTL_ADD, pipe_r, EPOLLIN, 0) == -EBADF,
        "FerrumOS: epoll ctl bad epfd mismatch\n");
    check!(ctl(ep, EPOLL_CTL_ADD, 999, EPOLLIN, 0) == -EBADF,
        "FerrumOS: epoll ctl bad fd mismatch\n");
    check!(ctl(pipe_r, EPOLL_CTL_ADD, pipe_r, EPOLLIN, 0) == -EINVAL,
        "FerrumOS: epoll ctl not epoll mismatch\n");
    check!(ctl(ep, EPOLL_CTL_ADD, ep, EPOLLIN, 0) == -EINVAL,
        "FerrumOS: epoll ctl self mismatch\n");
    check!(ctl(ep, 99, pipe_r, EPOLLIN, 0) == -EINVAL,
        "FerrumOS: epoll ctl bad op mismatch\n");
    check!(ctl(ep, EPOLL_CTL_ADD, file_fd, EPOLLIN, 0) == -EPERM,
        "FerrumOS: epoll ctl regular file mismatch\n");
    check!(
        syscall(SYS_EPOLL_CTL, [ep as u64, EPOLL_CTL_ADD, pipe_r as u64, 0, 0, 0])
            == -EFAULT,
        "FerrumOS: epoll ctl null event mismatch\n"
    );
    check!(ctl(ep, EPOLL_CTL_ADD, pipe_r, EPOLLIN, 0x1111) == 0,
        "FerrumOS: epoll ctl add failed\n");
    check!(ctl(ep, EPOLL_CTL_ADD, pipe_r, EPOLLIN, 0) == -EEXIST,
        "FerrumOS: epoll ctl EEXIST mismatch\n");
    check!(
        ctl(ep, EPOLL_CTL_ADD, pipe_w, EPOLLIN | EPOLLEXCLUSIVE | EPOLLONESHOT, 0)
            == -EINVAL,
        "FerrumOS: epoll ctl exclusive oneshot mismatch\n"
    );
    check!(
        ctl(ep, EPOLL_CTL_MOD, pipe_r, EPOLLIN | EPOLLEXCLUSIVE, 0) == -EINVAL,
        "FerrumOS: epoll ctl mod exclusive mismatch\n"
    );
    check!(close(file_fd), "FerrumOS: epoll close file failed\n");
    serial_write("FerrumOS: epoll create ctl errors OK\n");

    // Level-triggered: reported while data remains.
    let (n, _) = wait(ep, 4, 0);
    check!(n == 0, "FerrumOS: epoll empty wait mismatch\n");
    check!(write_byte(pipe_w, b'x'), "FerrumOS: epoll write failed\n");
    let (n, out) = wait(ep, 4, 0);
    check!(
        n == 1 && out[0].events == EPOLLIN && out[0].data == 0x1111,
        "FerrumOS: epoll level first mismatch\n"
    );
    let (n, _) = wait(ep, 4, 0);
    check!(n == 1, "FerrumOS: epoll level repeat mismatch\n");

    // Edge-triggered: MOD re-arms, then quiet until a new
    // write even though the pipe is undrained, as on Linux.
    check!(
        ctl(ep, EPOLL_CTL_MOD, pipe_r, EPOLLIN | EPOLLET, 0x2222) == 0,
        "FerrumOS: epoll mod ET failed\n"
    );
    let (n, out) = wait(ep, 4, 0);
    check!(n == 1 && out[0].data == 0x2222, "FerrumOS: epoll ET rearm mismatch\n");
    let (n, _) = wait(ep, 4, 0);
    check!(n == 0, "FerrumOS: epoll ET quiet mismatch\n");
    check!(write_byte(pipe_w, b'y'), "FerrumOS: epoll ET write failed\n");
    let (n, _) = wait(ep, 4, 0);
    check!(n == 1, "FerrumOS: epoll ET new write mismatch\n");
    check!(drain(pipe_r, 2), "FerrumOS: epoll drain failed\n");
    let (n, _) = wait(ep, 4, 0);
    check!(n == 0, "FerrumOS: epoll ET drained mismatch\n");

    // One-shot: fires once, MOD re-arms it.
    check!(
        ctl(ep, EPOLL_CTL_MOD, pipe_r, EPOLLIN | EPOLLONESHOT, 0x3333) == 0,
        "FerrumOS: epoll mod oneshot failed\n"
    );
    check!(write_byte(pipe_w, b'a'), "FerrumOS: epoll oneshot write failed\n");
    let (n, out) = wait(ep, 4, 0);
    check!(n == 1 && out[0].data == 0x3333, "FerrumOS: epoll oneshot first mismatch\n");
    let (n, _) = wait(ep, 4, 0);
    check!(n == 0, "FerrumOS: epoll oneshot latched mismatch\n");
    check!(
        ctl(ep, EPOLL_CTL_MOD, pipe_r, EPOLLIN | EPOLLONESHOT, 0x3333) == 0,
        "FerrumOS: epoll oneshot rearm failed\n"
    );
    let (n, _) = wait(ep, 4, 0);
    check!(n == 1, "FerrumOS: epoll oneshot rearmed mismatch\n");
    check!(drain(pipe_r, 1), "FerrumOS: epoll oneshot drain failed\n");

    // DEL removes the interest; MOD/DEL of a missing one is
    // -ENOENT, and DEL ignores a null event.
    check!(
        syscall(SYS_EPOLL_CTL, [ep as u64, EPOLL_CTL_DEL, pipe_r as u64, 0, 0, 0])
            == 0,
        "FerrumOS: epoll del failed\n"
    );
    check!(write_byte(pipe_w, b'b'), "FerrumOS: epoll del write failed\n");
    let (n, _) = wait(ep, 4, 0);
    check!(n == 0, "FerrumOS: epoll del still reports mismatch\n");
    check!(drain(pipe_r, 1), "FerrumOS: epoll del drain failed\n");
    check!(ctl(ep, EPOLL_CTL_DEL, pipe_r, 0, 0) == -ENOENT,
        "FerrumOS: epoll del ENOENT mismatch\n");
    check!(ctl(ep, EPOLL_CTL_MOD, pipe_r, EPOLLIN, 0) == -ENOENT,
        "FerrumOS: epoll mod ENOENT mismatch\n");
    serial_write("FerrumOS: epoll level edge oneshot OK\n");

    // Wait validation and timeout, with the edge preserved
    // across a faulting result buffer.
    check!(ctl(ep, EPOLL_CTL_ADD, pipe_r, EPOLLIN, 0x4444) == 0,
        "FerrumOS: epoll re-add failed\n");
    check!(wait(ep, 0, 0).0 == -EINVAL, "FerrumOS: epoll maxevents 0 mismatch\n");
    check!(wait(ep, -1, 0).0 == -EINVAL, "FerrumOS: epoll maxevents -1 mismatch\n");
    check!(
        wait(ep, EPOLL_MAX_EVENTS + 1, 0).0 == -EINVAL,
        "FerrumOS: epoll maxevents cap mismatch\n"
    );
    check!(wait(999, 1, 0).0 == -EBADF, "FerrumOS: epoll wait EBADF mismatch\n");
    check!(wait(pipe_r, 1, 0).0 == -EINVAL,
        "FerrumOS: epoll wait not epoll mismatch\n");
    let mask: u64 = 0;
    check!(
        syscall(
            SYS_EPOLL_PWAIT,
            [ep as u64, 0, 1, 0, core::ptr::addr_of!(mask) as u64, 4],
        ) == -EINVAL,
        "FerrumOS: epoll pwait sigsetsize mismatch\n"
    );
    check!(
        syscall(SYS_EPOLL_WAIT, [ep as u64, 0, 1, 0, 0, 0]) == 0,
        "FerrumOS: epoll wait null empty mismatch\n"
    );
    let start = now_ms();
    check!(wait(ep, 4, 30).0 == 0 && now_ms() - start >= 20,
        "FerrumOS: epoll wait timeout mismatch\n");
    check!(write_byte(pipe_w, b'c'), "FerrumOS: epoll validation write failed\n");
    check!(
        syscall(SYS_EPOLL_WAIT, [ep as u64, 0, 1, 0, 0, 0]) == -EFAULT,
        "FerrumOS: epoll wait null ready mismatch\n"
    );
    let (n, out) = wait(ep, 4, 0);
    check!(n == 1 && out[0].data == 0x4444,
        "FerrumOS: epoll wait after EFAULT mismatch\n");
    check!(drain(pipe_r, 1), "FerrumOS: epoll validation drain failed\n");

    // EPOLLHUP unasked at EOF, then the interest is gone
    // with the last reader.
    check!(close(pipe_w), "FerrumOS: epoll close writer failed\n");
    let (n, out) = wait(ep, 4, 0);
    check!(n == 1 && out[0].events == EPOLLHUP,
        "FerrumOS: epoll HUP mismatch\n");
    check!(close(pipe_r) && close(ep), "FerrumOS: epoll close first set failed\n");

    // EPOLLERR|EPOLLOUT for a writer with no reader, stdin
    // at EOF and the console writable, in one wait.
    let ep2 = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let Some((r2, w2)) = pipe_pair() else {
        serial_write("FerrumOS: epoll second pipe failed\n");
        return false;
    };
    check!(ep2 >= 3, "FerrumOS: epoll second create failed\n");
    check!(ctl(ep2, EPOLL_CTL_ADD, w2, EPOLLOUT, 0x51) == 0,
        "FerrumOS: epoll add writer failed\n");
    check!(ctl(ep2, EPOLL_CTL_ADD, 0, EPOLLIN | EPOLLPRI | EPOLLRDHUP, 0x52) == 0,
        "FerrumOS: epoll add stdin failed\n");
    check!(ctl(ep2, EPOLL_CTL_ADD, 1, EPOLLOUT | EPOLLWRNORM | EPOLLWAKEUP, 0x53) == 0,
        "FerrumOS: epoll add stdout failed\n");
    check!(close(r2), "FerrumOS: epoll close reader failed\n");
    let (n, out) = wait(ep2, 4, 0);
    let mut seen = 0u64;
    let mut i = 0usize;
    while i < n as usize {
        seen |= match (out[i].data, out[i].events) {
            (0x51, e) if e == EPOLLERR | EPOLLOUT => 1,
            (0x52, e) if e == EPOLLHUP => 2,
            (0x53, e) if e == EPOLLOUT | EPOLLWRNORM => 4,
            _ => 8,
        };
        i += 1;
    }
    check!(n == 3 && seen == 7, "FerrumOS: epoll ERR HUP console mismatch\n");
    check!(close(w2) && close(ep2), "FerrumOS: epoll close second set failed\n");
    serial_write("FerrumOS: epoll wait validation OK\n");

    // Nesting: the outer instance reports the inner one's
    // readiness, and closing the loop is -ELOOP.
    let inner = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let outer = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let Some((r3, w3)) = pipe_pair() else {
        serial_write("FerrumOS: epoll third pipe failed\n");
        return false;
    };
    check!(inner >= 3 && outer >= 3, "FerrumOS: epoll nested create failed\n");
    check!(ctl(inner, EPOLL_CTL_ADD, r3, EPOLLIN, 0x61) == 0,
        "FerrumOS: epoll inner add failed\n");
    check!(ctl(outer, EPOLL_CTL_ADD, inner, EPOLLIN, 0x62) == 0,
        "FerrumOS: epoll outer add failed\n");
    check!(wait(outer, 4, 0).0 == 0, "FerrumOS: epoll nested empty mismatch\n");
    check!(write_byte(w3, b'n'), "FerrumOS: epoll nested write failed\n");
    let (n, out) = wait(outer, 4, 0);
    check!(n == 1 && out[0].events == EPOLLIN && out[0].data == 0x62,
        "FerrumOS: epoll nested ready mismatch\n");
    check!(ctl(inner, EPOLL_CTL_ADD, outer, EPOLLIN, 0) == -ELOOP,
        "FerrumOS: epoll loop mismatch\n");
    check!(drain(r3, 1), "FerrumOS: epoll nested drain failed\n");

    // EPOLLEXCLUSIVE: one instance claims each edge.
    let ep_a = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let ep_b = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    check!(ep_a >= 3 && ep_b >= 3, "FerrumOS: epoll exclusive create failed\n");
    check!(ctl(ep_a, EPOLL_CTL_ADD, r3, EPOLLIN | EPOLLEXCLUSIVE, 0x71) == 0,
        "FerrumOS: epoll exclusive add A failed\n");
    check!(ctl(ep_b, EPOLL_CTL_ADD, r3, EPOLLIN | EPOLLEXCLUSIVE, 0x72) == 0,
        "FerrumOS: epoll exclusive add B failed\n");
    check!(write_byte(w3, b'e'), "FerrumOS: epoll exclusive write failed\n");
    check!(wait(ep_a, 4, 0).0 == 1, "FerrumOS: epoll exclusive A mismatch\n");
    check!(wait(ep_b, 4, 0).0 == 0, "FerrumOS: epoll exclusive B claimed mismatch\n");
    check!(drain(r3, 1) && write_byte(w3, b'f'),
        "FerrumOS: epoll exclusive rewrite failed\n");
    check!(wait(ep_b, 4, 0).0 == 1, "FerrumOS: epoll exclusive B next mismatch\n");
    check!(wait(ep_a, 4, 0).0 == 0, "FerrumOS: epoll exclusive A claimed mismatch\n");
    check!(drain(r3, 1), "FerrumOS: epoll exclusive drain failed\n");
    check!(close(ep_a) && close(ep_b), "FerrumOS: epoll exclusive close failed\n");

    // maxevents truncation keeps the rest deliverable.
    let ep_t = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let Some((r4, w4)) = pipe_pair() else {
        serial_write("FerrumOS: epoll fourth pipe failed\n");
        return false;
    };
    check!(ep_t >= 3, "FerrumOS: epoll truncate create failed\n");
    check!(ctl(ep_t, EPOLL_CTL_ADD, r3, EPOLLIN, 0x81) == 0
        && ctl(ep_t, EPOLL_CTL_ADD, r4, EPOLLIN, 0x82) == 0,
        "FerrumOS: epoll truncate add failed\n");
    check!(write_byte(w3, b'g') && write_byte(w4, b'h'),
        "FerrumOS: epoll truncate write failed\n");
    // One at a time: the level-triggered first interest is
    // reported again until drained, then the second one is,
    // exactly as on Linux; neither is lost to truncation.
    let (n1, out1) = wait(ep_t, 1, 0);
    check!(n1 == 1, "FerrumOS: epoll truncate first mismatch\n");
    // Ready interests rotate: the next maxevents=1 wait
    // returns the other one, as on Linux.
    let (nr, outr) = wait(ep_t, 1, 0);
    check!(
        nr == 1 && outr[0].data != out1[0].data,
        "FerrumOS: epoll truncate rotation mismatch\n"
    );
    check!(wait(ep_t, 4, 0).0 == 2, "FerrumOS: epoll truncate level mismatch\n");
    let first_fd = if out1[0].data == 0x81 { r3 } else { r4 };
    let second_data = if out1[0].data == 0x81 { 0x82 } else { 0x81 };
    check!(drain(first_fd, 1), "FerrumOS: epoll truncate drain first failed\n");
    let (n2, out2) = wait(ep_t, 1, 0);
    check!(
        n2 == 1 && out2[0].data == second_data,
        "FerrumOS: epoll truncate second mismatch\n"
    );
    check!(
        drain(if first_fd == r3 { r4 } else { r3 }, 1),
        "FerrumOS: epoll truncate drain failed\n"
    );
    check!(close(ep_t) && close(r4) && close(w4),
        "FerrumOS: epoll truncate close failed\n");

    // A dup keeps the interest alive after the registered
    // number closes; the last close removes it.
    let ep_d = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    check!(ep_d >= 3, "FerrumOS: epoll dup create failed\n");
    check!(ctl(ep_d, EPOLL_CTL_ADD, r3, EPOLLIN, 0x91) == 0,
        "FerrumOS: epoll dup add failed\n");
    let r3_dup = sys(SYS_DUP, r3 as u64, 0, 0);
    check!(r3_dup >= 3, "FerrumOS: epoll dup failed\n");
    check!(close(r3), "FerrumOS: epoll dup close original failed\n");
    check!(write_byte(w3, b'd'), "FerrumOS: epoll dup write failed\n");
    let (n, out) = wait(ep_d, 4, 0);
    check!(n == 1 && out[0].data == 0x91, "FerrumOS: epoll dup still reports mismatch\n");
    check!(close(r3_dup), "FerrumOS: epoll dup close last failed\n");
    check!(wait(ep_d, 4, 0).0 == 0, "FerrumOS: epoll dup removed mismatch\n");
    check!(close(w3) && close(ep_d) && close(inner) && close(outer),
        "FerrumOS: epoll nested close failed\n");

    // Nesting depth: five instances chain, the sixth is
    // -ELOOP, and readiness reaches the top.
    let Some((r5, w5)) = pipe_pair() else {
        serial_write("FerrumOS: epoll fifth pipe failed\n");
        return false;
    };
    let mut chain = [0i64; 6];
    let mut i = 0usize;
    while i < 6 {
        chain[i] = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
        check!(chain[i] >= 3, "FerrumOS: epoll chain create failed\n");
        i += 1;
    }
    check!(ctl(chain[0], EPOLL_CTL_ADD, r5, EPOLLIN, 0xA0) == 0,
        "FerrumOS: epoll chain add pipe failed\n");
    i = 1;
    while i < 5 {
        check!(
            ctl(chain[i], EPOLL_CTL_ADD, chain[i - 1], EPOLLIN, 0xA0 + i as u64)
                == 0,
            "FerrumOS: epoll chain nest failed\n"
        );
        i += 1;
    }
    check!(
        ctl(chain[5], EPOLL_CTL_ADD, chain[4], EPOLLIN, 0) == -ELOOP,
        "FerrumOS: epoll chain depth mismatch\n"
    );
    check!(write_byte(w5, b'k'), "FerrumOS: epoll chain write failed\n");
    let (n, out) = wait(chain[4], 4, 0);
    check!(n == 1 && out[0].data == 0xA4, "FerrumOS: epoll chain ready mismatch\n");
    i = 0;
    while i < 6 {
        check!(close(chain[i]), "FerrumOS: epoll chain close failed\n");
        i += 1;
    }
    check!(close(r5) && close(w5), "FerrumOS: epoll chain pipe close failed\n");
    check!(
        sys(SYS_UNLINK, c"/epoll.txt".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: epoll unlink failed\n"
    );
    serial_write("FerrumOS: epoll nested exclusive dup close OK\n");

    // The ring-3 program: blocking, fork sharing, signals.
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(EPOLL_CODE, b"epoll", 0x4000, 8192)
        else {
            serial_write("FerrumOS: epoll scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: epoll program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        let open_epolls =
            state.epolls.iter().filter(|inst| inst.used).count();
        if next_pid != 5
            || live != 0
            || open_pipes != 0
            || open_descs != 0
            || open_epolls != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: epoll process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: unit-027 verified\n");
        true
    }
}

/// Unit-028 check: pipe capacity. A new pipe holds the Linux
/// default 64 KiB and F_GETPIPE_SZ says so on both ends;
/// F_SETPIPE_SZ rounds up to a power of two with a one-page
/// minimum, refuses above pipe-max-size with -EPERM and above
/// 2^31 with -EINVAL, and refuses to shrink below the queued
/// bytes with -EBUSY; a resize preserves the queued sequence
/// (and packet boundaries) even when the ring has wrapped; a
/// full default pipe refuses further writes with -EAGAIN and
/// reports not-writable to poll until space frees; and the
/// size commands on a non-pipe are -EBADF. Every expectation
/// was verified against the host Linux kernel first.
fn pipe_capacity_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    const F_SETPIPE_SZ: u64 = 1031;
    const F_GETPIPE_SZ: u64 = 1032;
    fn fcntl(fd: i32, cmd: u64, arg: u64) -> i64 {
        sys(SYS_FCNTL, fd as u64, cmd, arg)
    }
    // Write `count` pattern bytes starting at sequence offset
    // `start` (byte value is the offset modulo 251), in chunks.
    fn write_pattern(fd: i32, start: usize, count: usize) -> bool {
        let mut done = 0;
        while done < count {
            let mut chunk = [0u8; 4096];
            let n = core::cmp::min(count - done, chunk.len());
            for (i, byte) in chunk[..n].iter_mut().enumerate() {
                *byte = ((start + done + i) % 251) as u8;
            }
            if sys(SYS_WRITE, fd as u64, chunk.as_ptr() as u64, n as u64)
                != n as i64
            {
                return false;
            }
            done += n;
        }
        true
    }
    // Read `count` bytes and verify the same pattern sequence.
    fn read_pattern(fd: i32, start: usize, count: usize) -> bool {
        let mut done = 0;
        while done < count {
            let mut chunk = [0u8; 4096];
            let n = core::cmp::min(count - done, chunk.len());
            if sys(
                SYS_READ,
                fd as u64,
                chunk.as_mut_ptr() as u64,
                n as u64,
            ) != n as i64
            {
                return false;
            }
            for (i, &byte) in chunk[..n].iter().enumerate() {
                if byte != ((start + done + i) % 251) as u8 {
                    return false;
                }
            }
            done += n;
        }
        true
    }

    // Default capacity and resize rounding, on both ends.
    let mut fds = [0i32; 2];
    check!(
        syscall(
            SYS_PIPE2,
            [fds.as_mut_ptr() as u64, O_NONBLOCK, 0, 0, 0, 0]
        ) == 0,
        "FerrumOS: pipe capacity pipe failed\n"
    );
    let (r, w) = (fds[0], fds[1]);
    check!(
        fcntl(r, F_GETPIPE_SZ, 0) == 65_536
            && fcntl(w, F_GETPIPE_SZ, 0) == 65_536,
        "FerrumOS: pipe default capacity mismatch\n"
    );
    for (arg, want) in [
        (0u64, 4096i64),
        (1, 4096),
        (4095, 4096),
        (4096, 4096),
        (4097, 8192),
        (8193, 16_384),
        (65_537, 131_072),
        (1_048_576, 1_048_576),
    ] {
        check!(
            fcntl(w, F_SETPIPE_SZ, arg) == want
                && fcntl(r, F_GETPIPE_SZ, 0) == want,
            "FerrumOS: pipe resize rounding mismatch\n"
        );
    }
    serial_write("FerrumOS: pipe capacity resize rounding OK\n");

    // Errors leave the capacity unchanged.
    check!(
        fcntl(w, F_SETPIPE_SZ, 1_048_577) == -EPERM
            && fcntl(w, F_SETPIPE_SZ, 0x8000_0000) == -EPERM
            && fcntl(w, F_SETPIPE_SZ, u64::MAX) == -EINVAL
            && fcntl(r, F_GETPIPE_SZ, 0) == 1_048_576,
        "FerrumOS: pipe resize error mismatch\n"
    );
    check!(
        fcntl(0, F_GETPIPE_SZ, 0) == -EBADF
            && fcntl(1, F_SETPIPE_SZ, 4096) == -EBADF
            && fcntl(15, F_GETPIPE_SZ, 0) == -EBADF,
        "FerrumOS: pipe size non-pipe mismatch\n"
    );
    let file_fd = sys(
        SYS_OPEN,
        c"/pipecap.txt".as_ptr() as u64,
        O_RDWR | O_CREAT | O_TRUNC,
        0o644,
    );
    check!(file_fd >= 3, "FerrumOS: pipe capacity open failed\n");
    check!(
        fcntl(file_fd as i32, F_GETPIPE_SZ, 0) == -EBADF
            && fcntl(file_fd as i32, F_SETPIPE_SZ, u64::MAX) == -EBADF,
        "FerrumOS: pipe size file mismatch\n"
    );
    check!(
        sys(SYS_CLOSE, file_fd as u64, 0, 0) == 0
            && sys(SYS_UNLINK, c"/pipecap.txt".as_ptr() as u64, 0, 0) == 0,
        "FerrumOS: pipe capacity file cleanup failed\n"
    );
    serial_write("FerrumOS: pipe capacity errors OK\n");

    // Resize with a wrapped ring: queued bytes keep their
    // order, shrinking below them is -EBUSY.
    check!(
        fcntl(w, F_SETPIPE_SZ, 8192) == 8192,
        "FerrumOS: pipe shrink to 8192 failed\n"
    );
    check!(
        write_pattern(w, 0, 6000) && read_pattern(r, 0, 4000),
        "FerrumOS: pipe wrapped write/read failed\n"
    );
    check!(
        write_pattern(w, 6000, 5000),
        "FerrumOS: pipe wrapped refill failed\n"
    );
    check!(
        fcntl(w, F_SETPIPE_SZ, 4096) == -EBUSY
            && fcntl(r, F_GETPIPE_SZ, 0) == 8192,
        "FerrumOS: pipe shrink busy mismatch\n"
    );
    check!(
        fcntl(w, F_SETPIPE_SZ, 16_384) == 16_384
            && read_pattern(r, 4000, 7000),
        "FerrumOS: pipe resize data mismatch\n"
    );
    let mut byte = [0u8; 1];
    check!(
        sys(SYS_READ, r as u64, byte.as_mut_ptr() as u64, 1) == -EAGAIN,
        "FerrumOS: pipe resize empty mismatch\n"
    );
    check!(
        sys(SYS_CLOSE, r as u64, 0, 0) == 0
            && sys(SYS_CLOSE, w as u64, 0, 0) == 0,
        "FerrumOS: pipe capacity close failed\n"
    );

    // Packet boundaries survive a resize too.
    check!(
        syscall(
            SYS_PIPE2,
            [
                fds.as_mut_ptr() as u64,
                O_NONBLOCK | O_DIRECT,
                0,
                0,
                0,
                0
            ]
        ) == 0,
        "FerrumOS: pipe packet pipe failed\n"
    );
    let (r, w) = (fds[0], fds[1]);
    let packet_a = [b'a'; 100];
    let packet_b = [b'b'; 100];
    check!(
        sys(SYS_WRITE, w as u64, packet_a.as_ptr() as u64, 100) == 100
            && sys(SYS_WRITE, w as u64, packet_b.as_ptr() as u64, 100)
                == 100,
        "FerrumOS: pipe packet write failed\n"
    );
    let mut small = [0u8; 10];
    check!(
        sys(SYS_READ, r as u64, small.as_mut_ptr() as u64, 10) == 10
            && small == [b'a'; 10],
        "FerrumOS: pipe packet first read mismatch\n"
    );
    check!(
        fcntl(w, F_SETPIPE_SZ, 4096) == 4096,
        "FerrumOS: pipe packet resize failed\n"
    );
    let mut packet = [0u8; 100];
    check!(
        sys(SYS_READ, r as u64, packet.as_mut_ptr() as u64, 100) == 100
            && packet == packet_b,
        "FerrumOS: pipe packet resize mismatch\n"
    );
    check!(
        sys(SYS_CLOSE, r as u64, 0, 0) == 0
            && sys(SYS_CLOSE, w as u64, 0, 0) == 0,
        "FerrumOS: pipe packet close failed\n"
    );
    serial_write("FerrumOS: pipe capacity data preserved OK\n");

    // A default pipe really holds 64 KiB: full means -EAGAIN
    // for a single byte and for an atomic write alike, poll
    // reports not-writable, and freeing 200 bytes lets an
    // atomic 200-byte write in whole.
    check!(
        syscall(
            SYS_PIPE2,
            [fds.as_mut_ptr() as u64, O_NONBLOCK, 0, 0, 0, 0]
        ) == 0,
        "FerrumOS: pipe default pipe failed\n"
    );
    let (r, w) = (fds[0], fds[1]);
    check!(
        write_pattern(w, 0, 65_536),
        "FerrumOS: pipe default fill failed\n"
    );
    check!(
        sys(SYS_WRITE, w as u64, b"x".as_ptr() as u64, 1) == -EAGAIN,
        "FerrumOS: pipe default full mismatch\n"
    );
    let atomic = [b'y'; 200];
    check!(
        sys(SYS_WRITE, w as u64, atomic.as_ptr() as u64, 200) == -EAGAIN,
        "FerrumOS: pipe default atomic full mismatch\n"
    );
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: u16,
        revents: u16,
    }
    let mut entry = PollFd { fd: w, events: POLLOUT, revents: 0x1234 };
    check!(
        sys(SYS_POLL, core::ptr::addr_of_mut!(entry) as u64, 1, 0) == 0
            && entry.revents == 0,
        "FerrumOS: pipe default full poll mismatch\n"
    );
    check!(
        read_pattern(r, 0, 200),
        "FerrumOS: pipe default drain failed\n"
    );
    entry.revents = 0;
    check!(
        sys(SYS_POLL, core::ptr::addr_of_mut!(entry) as u64, 1, 0) == 1
            && entry.revents == POLLOUT,
        "FerrumOS: pipe default space poll mismatch\n"
    );
    check!(
        sys(SYS_WRITE, w as u64, atomic.as_ptr() as u64, 200) == 200,
        "FerrumOS: pipe default atomic refill failed\n"
    );
    check!(
        read_pattern(r, 200, 65_336),
        "FerrumOS: pipe default sequence mismatch\n"
    );
    let mut tail = [0u8; 200];
    check!(
        sys(SYS_READ, r as u64, tail.as_mut_ptr() as u64, 200) == 200
            && tail == atomic,
        "FerrumOS: pipe default tail mismatch\n"
    );
    check!(
        sys(SYS_CLOSE, w as u64, 0, 0) == 0
            && sys(SYS_READ, r as u64, byte.as_mut_ptr() as u64, 1) == 0
            && sys(SYS_CLOSE, r as u64, 0, 0) == 0,
        "FerrumOS: pipe default EOF mismatch\n"
    );
    serial_write("FerrumOS: pipe capacity default 65536 OK\n");

    // Nothing left open behind the check.
    // SAFETY: single-threaded kernel; no other reference to
    // the syscall state is live here.
    let state = unsafe { &*core::ptr::addr_of!(SYSCALL_STATE) };
    let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
    let open_pipe_descs = state
        .descs
        .iter()
        .filter(|desc| desc.used && desc.kind != DESC_FILE)
        .count();
    check!(
        open_pipes == 0 && open_pipe_descs == 0,
        "FerrumOS: pipe capacity table not clean\n"
    );
    serial_write("FerrumOS: unit-028 verified\n");
    true
}

/// Unit-029 eventfd program: a ring-3 program that checks
/// creation flags and descriptor shape, counter accumulation
/// and reset, semaphore reads, poll readiness, a child's
/// write waking a blocking read, a blocking overflow write
/// completing once a child drains the counter, -EINTR from a
/// handler without SA_RESTART, and a restarted read
/// completing on the child's write. The same program passes
/// unchanged on host Linux. Each mismatch exits with its own
/// code (1-37, children 60-63). Its data segment sits at
/// 0x404000 with an 8 KiB BSS; the handler flag lives there.
const EVENTFD_CODE: &[u8] = &[
    0xf3, 0x0f, 0x1e, 0xfa, 0x41, 0x57, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x41, 0x56, 0x45, 0x31, 0xc9, 0xb8, 0x22, 0x01, 0x00, 0x00,
    0xbe, 0x02, 0x00, 0x00, 0x00, 0x41, 0x55, 0x48, 0x89, 0xd7, 0x41, 0x54,
    0x55, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0xc7, 0x04, 0x24, 0x00, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x74, 0x0f, 0xb8, 0xe7,
    0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x22, 0x01, 0x00, 0x00, 0xbe, 0x00, 0x08, 0x08, 0x00, 0x48, 0x89,
    0xd7, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x83, 0xf8, 0x02, 0x7f, 0x0f, 0xb8,
    0xe7, 0x00, 0x00, 0x00, 0xbf, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6,
    0x0f, 0x05, 0x49, 0x63, 0xec, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x74,
    0x0f, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x48, 0x3d, 0x02, 0x08, 0x00, 0x00,
    0x74, 0x0f, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x04, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xe3, 0x45, 0x31, 0xed, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xe8, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xf5, 0x74, 0x12, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf,
    0x05, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xea, 0x0f, 0x05,
    0x44, 0x89, 0x64, 0x24, 0x08, 0x4c, 0x8d, 0x64, 0x24, 0x08, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0xc7, 0x44, 0x24, 0x0c, 0x05, 0x00, 0x00, 0x00,
    0x45, 0x31, 0xc9, 0x31, 0xd2, 0x4c, 0x89, 0xe7, 0xb8, 0x07, 0x00, 0x00,
    0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01,
    0x0f, 0x84, 0x16, 0x09, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x06,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x4c, 0x8d, 0x6c, 0x24,
    0x10, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x01,
    0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x4c,
    0x89, 0xee, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x05, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0x08, 0x74, 0x11, 0x31, 0xd2, 0xb8, 0xe7, 0x00,
    0x00, 0x00, 0xbf, 0x07, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05,
    0x41, 0xbe, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x4c,
    0x89, 0xee, 0x4c, 0x89, 0xf2, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x07, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x74, 0x0f, 0x31, 0xd2,
    0xb8, 0xe7, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf7, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x31, 0xc0, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0x66, 0x89, 0x44, 0x24, 0x0e, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x31, 0xd2,
    0x4c, 0x89, 0xe7, 0xb8, 0x07, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x01, 0x0f, 0x84, 0x3c, 0x08, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x09, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x08, 0x0f, 0x84, 0xd8, 0x07, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31,
    0xe4, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x08,
    0x00, 0x00, 0x00, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x12, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe6, 0x4c, 0x89, 0xe2,
    0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xd6,
    0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74, 0x0c, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x31, 0xd2, 0xb8, 0x22, 0x01, 0x00, 0x00, 0xbf,
    0x03, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x08, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x89, 0xc5, 0x83, 0xf8, 0x02, 0x7f, 0x0f, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x0d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x63,
    0xed, 0x41, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x41, 0xbe, 0x08, 0x00, 0x00,
    0x00, 0x41, 0xbf, 0xe7, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x31, 0xc0, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde,
    0x4c, 0x89, 0xf2, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x84, 0x19,
    0x06, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x4c, 0x89, 0xf8, 0xbf, 0x0e, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd6, 0x0f, 0x05, 0x41, 0x83, 0xec, 0x01, 0x75, 0xc2, 0x45, 0x31, 0xe4,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x08, 0x00,
    0x00, 0x00, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x12, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x0f, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe6, 0x4c, 0x89, 0xe2, 0x0f,
    0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x48, 0x85, 0xc0, 0x74, 0x0c, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf,
    0x10, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x1c, 0x01, 0x00, 0x00, 0x48, 0x89,
    0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x89, 0xc5, 0x83, 0xf8, 0x02,
    0x7f, 0x0c, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x11, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x63, 0xed, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x31, 0xd2, 0xb8, 0x48, 0x00, 0x00, 0x00, 0xbe, 0x03, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x02, 0x74,
    0x0f, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x12, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48,
    0x89, 0xd6, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x0f, 0x88,
    0x44, 0x05, 0x00, 0x00, 0x75, 0x54, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24,
    0x10, 0x2a, 0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x74, 0x12,
    0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x3c, 0x00, 0x00, 0x00, 0x4c, 0x89,
    0xe6, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x84,
    0x74, 0x05, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x14, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbf, 0x15, 0x00, 0x00, 0x00, 0xe8,
    0xf0, 0x05, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xef, 0x4c, 0x89, 0xee, 0x48, 0xc7, 0x44, 0x24, 0x10, 0xfe, 0xff,
    0xff, 0xff, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x74, 0x11, 0x31, 0xd2,
    0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x16, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd6, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48, 0x89,
    0xd6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0x34, 0x04, 0x00, 0x00,
    0x75, 0x5b, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba,
    0x08, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x08, 0x0f, 0x84, 0x31, 0x05, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf,
    0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x31, 0xd2, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x44, 0x24, 0x10, 0x05, 0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x08, 0x74, 0x11, 0x31, 0xd2, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x18,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbf, 0x19, 0x00, 0x00,
    0x00, 0xe8, 0xf2, 0x04, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x84,
    0x20, 0x04, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x1a, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x90,
    0x1a, 0x40, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x31, 0xd2, 0x41,
    0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0xbf, 0x0a,
    0x00, 0x00, 0x00, 0x4c, 0x89, 0xee, 0x48, 0xc7, 0x44, 0x24, 0x18, 0x00,
    0x00, 0x00, 0x04, 0x48, 0xc7, 0x44, 0x24, 0x20, 0xa0, 0x1a, 0x40, 0x00,
    0x48, 0xc7, 0x44, 0x24, 0x28, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x85, 0xc0, 0x74, 0x12, 0x45, 0x31, 0xd2, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0xbf, 0x1e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x31, 0xf6,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xc7, 0x05, 0x99,
    0x29, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb8, 0x27, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xf7, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0xb8,
    0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48, 0x85, 0xc0,
    0x0f, 0x88, 0xf6, 0x02, 0x00, 0x00, 0x75, 0x25, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe, 0x0a,
    0x00, 0x00, 0x00, 0x4c, 0x89, 0xe7, 0x0f, 0x05, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xfc, 0x0f, 0x84, 0x5d, 0x03, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf,
    0x1c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbf, 0x1d, 0x00,
    0x00, 0x00, 0xe8, 0xb9, 0x03, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x49, 0x89, 0xc6, 0x48, 0x85,
    0xc0, 0x0f, 0x88, 0x7d, 0x02, 0x00, 0x00, 0x75, 0x54, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x44, 0x24, 0x10, 0x09, 0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x08, 0x74, 0x12, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x3e, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xf6, 0x4c, 0x89, 0xf2, 0x0f, 0x05, 0x31, 0xd2, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0x08, 0x0f, 0x84, 0x5d, 0x02, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf,
    0x20, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbf, 0x21, 0x00,
    0x00, 0x00, 0xe8, 0xf9, 0x02, 0x00, 0x00, 0x41, 0xba, 0x08, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xc0, 0x31, 0xd2, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x90,
    0x1a, 0x40, 0x00, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xee, 0xb8, 0x0d, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x18, 0x00, 0x00, 0x00, 0x14, 0xbf,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x20, 0xa0, 0x1a, 0x40,
    0x00, 0x48, 0xc7, 0x44, 0x24, 0x28, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x85, 0xc0, 0x74, 0x12, 0x45, 0x31, 0xd2, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x1e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x31,
    0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xc7, 0x05,
    0xdc, 0x27, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb8, 0x39, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x49, 0x89, 0xc6,
    0x48, 0x85, 0xc0, 0x0f, 0x88, 0x73, 0x01, 0x00, 0x00, 0x75, 0x66, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00,
    0x00, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xf2,
    0x0f, 0x05, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xba, 0x08, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xef, 0x4c, 0x89, 0xee, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x0a,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x74, 0x12, 0xb8,
    0xe7, 0x00, 0x00, 0x00, 0xbf, 0x3f, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf6,
    0x4c, 0x89, 0xf2, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd7,
    0x48, 0x89, 0xd6, 0x0f, 0x05, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x31, 0xc0, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef,
    0x48, 0x89, 0xde, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x84, 0x01,
    0x01, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0xbf, 0x23, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbf, 0x24, 0x00, 0x00, 0x00, 0xe8, 0xc5,
    0x01, 0x00, 0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89,
    0xd6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74, 0x0c, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x25, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x83, 0xc4, 0x38,
    0x5b, 0x5d, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3, 0x0f,
    0x1f, 0x44, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x24, 0x01, 0x0f, 0x85, 0xdc,
    0xf9, 0xff, 0xff, 0xe9, 0xef, 0xf9, 0xff, 0xff, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x17, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xe9, 0x18, 0xfc, 0xff,
    0xff, 0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x13, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xe9, 0x01, 0xfb, 0xff,
    0xff, 0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x1b, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf2, 0x0f, 0x05, 0xe9,
    0x1d, 0xfd, 0xff, 0xff, 0x0f, 0x1f, 0x40, 0x00, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x1f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xe9, 0xc8, 0xfd, 0xff,
    0xff, 0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe7, 0x00, 0x00,
    0x00, 0xbf, 0x22, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xe9, 0xe4, 0xfe, 0xff,
    0xff, 0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, 0x48, 0x83, 0x3c, 0x24,
    0x0a, 0x0f, 0x85, 0xf4, 0xfe, 0xff, 0xff, 0x8b, 0x05, 0x27, 0x26, 0x00,
    0x00, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0xe5, 0xfe, 0xff, 0xff, 0xe9, 0xfa,
    0xfe, 0xff, 0xff, 0x66, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0x83, 0x3c, 0x24, 0x09, 0x0f, 0x85, 0x98, 0xfd, 0xff, 0xff, 0xe9,
    0xad, 0xfd, 0xff, 0xff, 0x48, 0x83, 0x3c, 0x24, 0x05, 0x0f, 0x85, 0xd5,
    0xfb, 0xff, 0xff, 0xe9, 0xea, 0xfb, 0xff, 0xff, 0x48, 0x83, 0x3c, 0x24,
    0x2a, 0x0f, 0x85, 0x81, 0xfa, 0xff, 0xff, 0xe9, 0x96, 0xfa, 0xff, 0xff,
    0x48, 0x83, 0x3c, 0x24, 0x0c, 0x0f, 0x85, 0x1d, 0xf8, 0xff, 0xff, 0xe9,
    0x32, 0xf8, 0xff, 0xff, 0x8b, 0x05, 0xca, 0x25, 0x00, 0x00, 0x83, 0xf8,
    0x01, 0x0f, 0x85, 0x94, 0xfc, 0xff, 0xff, 0xe9, 0xa9, 0xfc, 0xff, 0xff,
    0x0f, 0x1f, 0x40, 0x00, 0x66, 0x83, 0x7c, 0x24, 0x0e, 0x05, 0x0f, 0x85,
    0xb8, 0xf7, 0xff, 0xff, 0xe9, 0xcd, 0xf7, 0xff, 0xff, 0x0f, 0x1f, 0x80,
    0x00, 0x00, 0x00, 0x00, 0x66, 0x83, 0x7c, 0x24, 0x0e, 0x04, 0x0f, 0x85,
    0xde, 0xf6, 0xff, 0xff, 0xe9, 0xf3, 0xf6, 0xff, 0xff, 0x0f, 0x1f, 0x80,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x83, 0x7c, 0x24, 0x10, 0xfe, 0x0f, 0x85,
    0xc3, 0xfa, 0xff, 0xff, 0xe9, 0xd8, 0xfa, 0xff, 0xff, 0x0f, 0x1f, 0x80,
    0x00, 0x00, 0x00, 0x00, 0xf3, 0x0f, 0x1e, 0xfa, 0xc7, 0x05, 0x62, 0x25,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xc3, 0x90, 0xf3, 0x0f, 0x1e, 0xfa,
    0x48, 0xc7, 0xc0, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b, 0x90,
    0x53, 0x45, 0x31, 0xd2, 0x89, 0xfb, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff,
    0x31, 0xd2, 0xc7, 0x44, 0x24, 0xfc, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d,
    0x74, 0x24, 0xfc, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x7e, 0x10, 0x8b, 0x44,
    0x24, 0xfc, 0x89, 0xc2, 0xc1, 0xf8, 0x08, 0x83, 0xe2, 0x7f, 0x09, 0xc2,
    0x74, 0x18, 0x31, 0xd2, 0x48, 0x63, 0xfb, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd6,
    0x0f, 0x05, 0x5b, 0xc3,
];

/// Unit-029 check: eventfd. Creation flags and the truncated
/// unsigned-int initial value, descriptor shape (cloexec,
/// O_RDWR status flags, anonymous-inode fstat, lseek, pipe
/// size commands -EBADF), counter accumulation and reset,
/// exact read/write size and fault errors in Linux's order
/// (a faulting read still takes the counter, an empty
/// nonblocking read is -EAGAIN before the fault), semaphore
/// mode, the EVENTFD_MAX ceiling with -EINVAL for 2^64 - 1
/// and -EAGAIN past it, dup sharing the counter, F_SETFL
/// toggling O_NONBLOCK, poll/select readiness, and
/// edge-triggered epoll in both directions (a second write
/// to an undrained counter and a write of zero are new
/// readable edges, a partial semaphore drain is not; a
/// drain is a new writable edge, a small write is not).
/// Then the ring-3 program runs as pid 1 for blocking,
/// overflow, -EINTR and SA_RESTART. Every expectation was
/// verified against the host Linux kernel first.
fn eventfd_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct EpollEvent {
        events: u32,
        data: u64,
    }
    fn create(initval: u64, flags: u64) -> i64 {
        syscall(SYS_EVENTFD2, [initval, flags, 0, 0, 0, 0])
    }
    fn read_val(fd: i64) -> (i64, u64) {
        let mut value = 0u64;
        let n = sys(
            SYS_READ,
            fd as u64,
            core::ptr::addr_of_mut!(value) as u64,
            8,
        );
        (n, value)
    }
    fn write_val(fd: i64, value: u64) -> i64 {
        sys(
            SYS_WRITE,
            fd as u64,
            core::ptr::addr_of!(value) as u64,
            8,
        )
    }
    fn close(fd: i64) -> bool {
        sys(SYS_CLOSE, fd as u64, 0, 0) == 0
    }
    fn poll_revents(fd: i64) -> (i64, u16) {
        // struct pollfd: fd, events, revents.
        let mut entry = [0u8; 8];
        entry[0..4].copy_from_slice(&(fd as i32).to_le_bytes());
        entry[4..6].copy_from_slice(&(POLLIN | POLLOUT).to_le_bytes());
        let n = syscall(
            SYS_POLL,
            [entry.as_mut_ptr() as u64, 1, 0, 0, 0, 0],
        );
        (n, u16::from_le_bytes([entry[6], entry[7]]))
    }

    // Creation flags, truncated initial value, shape.
    check!(
        create(0, 2) == -EINVAL
            && create(0, 0x4000) == -EINVAL
            && create(0, u64::MAX) == -EINVAL,
        "FerrumOS: eventfd flags mismatch\n"
    );
    let fd = create(0x1_0000_0005, O_NONBLOCK | O_CLOEXEC);
    check!(fd >= 3, "FerrumOS: eventfd create failed\n");
    check!(
        sys(SYS_FCNTL, fd as u64, 1, 0) == 1,
        "FerrumOS: eventfd cloexec mismatch\n"
    );
    check!(
        sys(SYS_FCNTL, fd as u64, 3, 0) == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: eventfd getfl mismatch\n"
    );
    let mut stat = [0u8; 144];
    check!(
        sys(SYS_FSTAT, fd as u64, stat.as_mut_ptr() as u64, 0) == 0
            && u32::from_le_bytes([stat[24], stat[25], stat[26], stat[27]])
                == 0o600,
        "FerrumOS: eventfd fstat mismatch\n"
    );
    check!(
        sys(SYS_LSEEK, fd as u64, 0, 0) == 0
            && sys(SYS_FCNTL, fd as u64, 1032, 0) == -EBADF
            && sys(SYS_FCNTL, fd as u64, 1031, 4096) == -EBADF,
        "FerrumOS: eventfd lseek pipe-size mismatch\n"
    );
    // The initial value kept only its low 32 bits.
    check!(
        read_val(fd) == (8, 5),
        "FerrumOS: eventfd initval truncation mismatch\n"
    );
    check!(
        read_val(fd).0 == -EAGAIN,
        "FerrumOS: eventfd empty read mismatch\n"
    );
    check!(
        poll_revents(fd) == (1, POLLOUT),
        "FerrumOS: eventfd poll empty mismatch\n"
    );
    check!(
        write_val(fd, 5) == 8 && write_val(fd, 7) == 8,
        "FerrumOS: eventfd write failed\n"
    );
    check!(
        poll_revents(fd) == (1, POLLIN | POLLOUT),
        "FerrumOS: eventfd poll ready mismatch\n"
    );
    // A read larger than 8 returns exactly 8 and the sum.
    let mut wide = [0u64; 2];
    check!(
        sys(SYS_READ, fd as u64, wide.as_mut_ptr() as u64, 16) == 8
            && wide[0] == 12,
        "FerrumOS: eventfd wide read mismatch\n"
    );
    serial_write("FerrumOS: eventfd create counter OK\n");

    // Exact size and fault errors, in Linux's order.
    let mut value = 1u64;
    check!(
        sys(SYS_READ, fd as u64, core::ptr::addr_of_mut!(value) as u64, 7)
            == -EINVAL
            && sys(SYS_READ, fd as u64, core::ptr::addr_of_mut!(value) as u64, 0)
                == -EINVAL
            && sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(value) as u64, 7)
                == -EINVAL
            && sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(value) as u64, 0)
                == -EINVAL
            && sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(value) as u64, 16)
                == -EINVAL,
        "FerrumOS: eventfd size mismatch\n"
    );
    check!(
        sys(SYS_READ, 999, core::ptr::addr_of_mut!(value) as u64, 7) == -EBADF
            && sys(SYS_WRITE, 999, core::ptr::addr_of!(value) as u64, 7)
                == -EBADF,
        "FerrumOS: eventfd badfd mismatch\n"
    );
    check!(
        sys(SYS_READ, fd as u64, 0, 8) == -EAGAIN
            && sys(SYS_READ, fd as u64, 0, 7) == -EINVAL
            && sys(SYS_WRITE, fd as u64, 0, 8) == -EFAULT
            && sys(SYS_WRITE, fd as u64, 0, 7) == -EINVAL,
        "FerrumOS: eventfd fault order mismatch\n"
    );
    check!(write_val(fd, 2) == 8, "FerrumOS: eventfd rewrite failed\n");
    check!(
        sys(SYS_READ, fd as u64, 0, 8) == -EFAULT
            && read_val(fd).0 == -EAGAIN,
        "FerrumOS: eventfd faulting read kept counter\n"
    );

    // Semaphore mode, including the faulting-read decrement.
    let sem = create(3, EFD_SEMAPHORE | O_NONBLOCK);
    check!(sem >= 3, "FerrumOS: eventfd semaphore create failed\n");
    check!(
        sys(SYS_FCNTL, sem as u64, 3, 0) == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: eventfd semaphore getfl mismatch\n"
    );
    check!(
        sys(SYS_READ, sem as u64, 0, 8) == -EFAULT
            && read_val(sem) == (8, 1)
            && read_val(sem) == (8, 1)
            && read_val(sem).0 == -EAGAIN,
        "FerrumOS: eventfd semaphore read mismatch\n"
    );
    check!(close(sem), "FerrumOS: eventfd semaphore close failed\n");

    // The counter ceiling.
    check!(
        write_val(fd, u64::MAX) == -EINVAL,
        "FerrumOS: eventfd write max mismatch\n"
    );
    check!(
        write_val(fd, EVENTFD_MAX) == 8
            && poll_revents(fd) == (1, POLLIN)
            && write_val(fd, 1) == -EAGAIN
            && write_val(fd, 0) == 8
            && read_val(fd) == (8, EVENTFD_MAX),
        "FerrumOS: eventfd ceiling mismatch\n"
    );
    check!(
        write_val(fd, EVENTFD_MAX - 1) == 8
            && poll_revents(fd) == (1, POLLIN | POLLOUT)
            && write_val(fd, 1) == 8
            && write_val(fd, 1) == -EAGAIN
            && read_val(fd) == (8, EVENTFD_MAX),
        "FerrumOS: eventfd ceiling approach mismatch\n"
    );
    serial_write("FerrumOS: eventfd semaphore overflow OK\n");

    // dup shares the counter; closing one name keeps it.
    let dup_fd = sys(SYS_DUP, fd as u64, 0, 0);
    check!(dup_fd >= 3, "FerrumOS: eventfd dup failed\n");
    check!(
        write_val(dup_fd, 9) == 8 && read_val(fd) == (8, 9),
        "FerrumOS: eventfd dup sharing mismatch\n"
    );
    check!(close(fd), "FerrumOS: eventfd close failed\n");
    check!(
        write_val(dup_fd, 4) == 8 && read_val(dup_fd) == (8, 4),
        "FerrumOS: eventfd dup after close mismatch\n"
    );
    check!(close(dup_fd), "FerrumOS: eventfd dup close failed\n");

    // F_SETFL toggles O_NONBLOCK on a blocking eventfd.
    let blk = syscall(SYS_EVENTFD, [0, 0, 0, 0, 0, 0]);
    check!(
        blk >= 3 && sys(SYS_FCNTL, blk as u64, 3, 0) == O_RDWR as i64,
        "FerrumOS: eventfd old syscall mismatch\n"
    );
    check!(
        sys(SYS_FCNTL, blk as u64, 4, O_NONBLOCK) == 0
            && read_val(blk).0 == -EAGAIN
            && sys(SYS_FCNTL, blk as u64, 4, 0) == 0
            && sys(SYS_FCNTL, blk as u64, 3, 0) == O_RDWR as i64,
        "FerrumOS: eventfd setfl mismatch\n"
    );
    check!(close(blk), "FerrumOS: eventfd blocking close failed\n");

    // The instance limit is -ENFILE, and closing frees slots.
    let mut many = [0i64; MAX_EVENTFDS];
    let mut i = 0;
    while i < MAX_EVENTFDS {
        many[i] = create(0, O_NONBLOCK);
        check!(many[i] >= 3, "FerrumOS: eventfd limit create failed\n");
        i += 1;
    }
    check!(
        create(0, O_NONBLOCK) == -ENFILE,
        "FerrumOS: eventfd limit mismatch\n"
    );
    i = 0;
    while i < MAX_EVENTFDS {
        check!(close(many[i]), "FerrumOS: eventfd limit close failed\n");
        i += 1;
    }

    // Edge-triggered epoll in both directions, and select.
    let ep = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let ev_fd = create(0, O_NONBLOCK);
    check!(ep >= 3 && ev_fd >= 3, "FerrumOS: eventfd epoll setup failed\n");
    let mut event = EpollEvent {
        events: EPOLLIN | EPOLLET,
        data: 0xE1,
    };
    check!(
        syscall(
            SYS_EPOLL_CTL,
            [ep as u64, EPOLL_CTL_ADD, ev_fd as u64,
             core::ptr::addr_of!(event) as u64, 0, 0],
        ) == 0,
        "FerrumOS: eventfd epoll add failed\n"
    );
    let wait = |ep: i64| -> (i64, [EpollEvent; 2]) {
        let mut out = [EpollEvent { events: 0, data: 0 }; 2];
        let n = syscall(
            SYS_EPOLL_WAIT,
            [ep as u64, out.as_mut_ptr() as u64, 2, 0, 0, 0],
        );
        (n, out)
    };
    check!(wait(ep).0 == 0, "FerrumOS: eventfd epoll empty mismatch\n");
    check!(write_val(ev_fd, 5) == 8, "FerrumOS: eventfd epoll write failed\n");
    let (n, out) = wait(ep);
    check!(
        n == 1 && out[0].events == EPOLLIN && out[0].data == 0xE1,
        "FerrumOS: eventfd epoll edge mismatch\n"
    );
    check!(wait(ep).0 == 0, "FerrumOS: eventfd epoll repeat mismatch\n");
    check!(
        write_val(ev_fd, 0) == 8 && wait(ep).0 == 1 && wait(ep).0 == 0,
        "FerrumOS: eventfd epoll write-zero edge mismatch\n"
    );
    check!(
        read_val(ev_fd) == (8, 5) && wait(ep).0 == 0,
        "FerrumOS: eventfd epoll drained mismatch\n"
    );
    // select sees the same readiness.
    let mut read_set = 1u64 << ev_fd;
    let mut zero = [0i64; 2];
    check!(
        syscall(
            SYS_SELECT,
            [16, core::ptr::addr_of_mut!(read_set) as u64, 0, 0,
             zero.as_mut_ptr() as u64, 0],
        ) == 0 && read_set == 0,
        "FerrumOS: eventfd select empty mismatch\n"
    );
    check!(write_val(ev_fd, 1) == 8, "FerrumOS: eventfd select write failed\n");
    read_set = 1u64 << ev_fd;
    check!(
        syscall(
            SYS_SELECT,
            [16, core::ptr::addr_of_mut!(read_set) as u64, 0, 0,
             zero.as_mut_ptr() as u64, 0],
        ) == 1 && read_set == 1u64 << ev_fd,
        "FerrumOS: eventfd select ready mismatch\n"
    );
    check!(read_val(ev_fd) == (8, 1), "FerrumOS: eventfd select drain failed\n");
    check!(
        close(ev_fd) && close(ep),
        "FerrumOS: eventfd epoll close failed\n"
    );

    // A partial semaphore drain is no new readable edge.
    let ep2 = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let sem2 = create(3, EFD_SEMAPHORE | O_NONBLOCK);
    check!(ep2 >= 3 && sem2 >= 3, "FerrumOS: eventfd sem epoll setup failed\n");
    event = EpollEvent {
        events: EPOLLIN | EPOLLET,
        data: 0xE2,
    };
    check!(
        syscall(
            SYS_EPOLL_CTL,
            [ep2 as u64, EPOLL_CTL_ADD, sem2 as u64,
             core::ptr::addr_of!(event) as u64, 0, 0],
        ) == 0
            && wait(ep2).0 == 1
            && read_val(sem2) == (8, 1)
            && wait(ep2).0 == 0
            && write_val(sem2, 1) == 8
            && wait(ep2).0 == 1,
        "FerrumOS: eventfd semaphore edge mismatch\n"
    );
    check!(
        close(sem2) && close(ep2),
        "FerrumOS: eventfd sem epoll close failed\n"
    );

    // A drain is a new writable edge; a small write is not.
    let ep3 = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    let out_fd = create(0, O_NONBLOCK);
    check!(ep3 >= 3 && out_fd >= 3, "FerrumOS: eventfd out setup failed\n");
    event = EpollEvent {
        events: EPOLLOUT | EPOLLET,
        data: 0xE3,
    };
    check!(
        syscall(
            SYS_EPOLL_CTL,
            [ep3 as u64, EPOLL_CTL_ADD, out_fd as u64,
             core::ptr::addr_of!(event) as u64, 0, 0],
        ) == 0
            && wait(ep3).0 == 1
            && wait(ep3).0 == 0
            && write_val(out_fd, 1) == 8
            && wait(ep3).0 == 0
            && write_val(out_fd, EVENTFD_MAX - 1) == 8
            && wait(ep3).0 == 0
            && read_val(out_fd) == (8, EVENTFD_MAX)
            && wait(ep3).0 == 1
            && wait(ep3).0 == 0,
        "FerrumOS: eventfd writable edge mismatch\n"
    );
    check!(
        close(out_fd) && close(ep3),
        "FerrumOS: eventfd out close failed\n"
    );
    serial_write("FerrumOS: eventfd poll epoll OK\n");

    // The ring-3 program: blocking, overflow, signals.
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(EVENTFD_CODE, b"eventfd", 0x4000, 8192)
        else {
            serial_write("FerrumOS: eventfd scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: eventfd program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        let open_epolls =
            state.epolls.iter().filter(|inst| inst.used).count();
        let open_eventfds =
            state.eventfds.iter().filter(|efd| efd.used).count();
        if next_pid != 7
            || live != 0
            || open_pipes != 0
            || open_descs != 0
            || open_epolls != 0
            || open_eventfds != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: eventfd process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: eventfd ring3 blocking OK\n");
        serial_write("FerrumOS: unit-029 verified\n");
        true
    }
}

/// Unit-030 timerfd program: a ring-3 program that checks
/// creation clock and flag validation, descriptor shape,
/// settime/gettime validation in Linux's order, a relative
/// expiry, periodic abstime expirations in the past, the
/// old value (including a faulting old value still setting
/// the timer), dup sharing, edge-triggered epoll (one edge
/// while undrained, a new edge after draining), a blocking
/// read, a child's settime waking a blocked read, untimed
/// poll and epoll waits waking on expiry, -EINTR from a
/// handler without SA_RESTART, and a restarted read
/// completing on expiry. The same program passes unchanged
/// on host Linux. Each mismatch exits with its own code
/// (1-90, children 60-63). Its data segment sits at
/// 0x404000 with an 8 KiB BSS; the handler flag lives there.
const TIMERFD_CODE: &[u8] = &[
    0xf3, 0x0f, 0x1e, 0xfa, 0x50, 0x58, 0x48, 0x83, 0xec, 0x08, 0xe8, 0x8d,
    0x01, 0x00, 0x00, 0x48, 0x63, 0xf0, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0xe7, 0x00, 0x00, 0x00, 0xe8, 0x0b, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0xc0, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f,
    0x0b, 0x48, 0x89, 0xf8, 0x48, 0x89, 0xf7, 0x48, 0x89, 0xd6, 0x48, 0x89,
    0xca, 0x41, 0xba, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb8, 0x00, 0x00, 0x00,
    0x00, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0xf3, 0x0f,
    0x1e, 0xfa, 0xc7, 0x05, 0xa0, 0x2f, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0xc3, 0x48, 0x89, 0xf2, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xfe,
    0xbf, 0x1b, 0x01, 0x00, 0x00, 0xe8, 0xbb, 0xff, 0xff, 0xff, 0xc3, 0x48,
    0x89, 0xf2, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xfe, 0xbf, 0x1f,
    0x01, 0x00, 0x00, 0xe8, 0xa5, 0xff, 0xff, 0xff, 0xc3, 0x48, 0x89, 0xf2,
    0x48, 0xc7, 0x06, 0x00, 0x00, 0x00, 0x00, 0xb9, 0x08, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xfe, 0xbf, 0x00, 0x00, 0x00, 0x00, 0xe8, 0x88, 0xff, 0xff,
    0xff, 0xc3, 0x53, 0x48, 0x83, 0xec, 0x10, 0x48, 0x89, 0xcb, 0x89, 0x7c,
    0x24, 0x08, 0x66, 0x89, 0x74, 0x24, 0x0c, 0x66, 0xc7, 0x44, 0x24, 0x0e,
    0x00, 0x00, 0x48, 0x89, 0xd1, 0xba, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x74, 0x24, 0x08, 0xbf, 0x07, 0x00, 0x00, 0x00, 0xe8, 0x58, 0xff, 0xff,
    0xff, 0x0f, 0xb7, 0x54, 0x24, 0x0e, 0x66, 0x89, 0x13, 0x48, 0x83, 0xc4,
    0x10, 0x5b, 0xc3, 0x53, 0x89, 0xf3, 0xc7, 0x44, 0x24, 0xfc, 0xff, 0xff,
    0xff, 0xff, 0x48, 0x8d, 0x74, 0x24, 0xfc, 0x41, 0xba, 0x00, 0x00, 0x00,
    0x00, 0x41, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x39, 0xc7, 0x75, 0x16, 0x8b, 0x44, 0x24, 0xfc, 0xa8, 0x7f,
    0x75, 0x0b, 0x0f, 0xb6, 0xc4, 0x39, 0xd8, 0x0f, 0x94, 0xc2, 0x0f, 0xb6,
    0xd2, 0x48, 0x63, 0xd2, 0x48, 0x89, 0xd0, 0x5b, 0xc3, 0x49, 0x89, 0xca,
    0x41, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x00,
    0xb8, 0x1e, 0x01, 0x00, 0x00, 0x0f, 0x05, 0xc3, 0x48, 0xc7, 0x44, 0x24,
    0xd8, 0x52, 0x10, 0x40, 0x00, 0x48, 0x81, 0xcf, 0x00, 0x00, 0x00, 0x04,
    0x48, 0x89, 0x7c, 0x24, 0xe0, 0x48, 0xc7, 0x44, 0x24, 0xe8, 0x26, 0x10,
    0x40, 0x00, 0x48, 0xc7, 0x44, 0x24, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x48,
    0x8d, 0x74, 0x24, 0xd8, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x41, 0xb8,
    0x00, 0x00, 0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xb8, 0x0d,
    0x00, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0xc3, 0x41, 0x54, 0x55, 0x53, 0x48, 0x81, 0xec, 0xa0,
    0x01, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x63, 0x00, 0x00,
    0x00, 0xe8, 0xab, 0xfe, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x01, 0x00,
    0x00, 0x00, 0x48, 0x83, 0xfa, 0xea, 0x74, 0x0c, 0x48, 0x81, 0xc4, 0xa0,
    0x01, 0x00, 0x00, 0x5b, 0x5d, 0x41, 0x5c, 0xc3, 0xbe, 0x00, 0x00, 0x00,
    0x00, 0xbf, 0x08, 0x00, 0x00, 0x00, 0xe8, 0x82, 0xfe, 0xff, 0xff, 0x48,
    0x89, 0xc2, 0xb8, 0x02, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xff, 0x75,
    0xd7, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe8,
    0x65, 0xfe, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x03, 0x00, 0x00, 0x00,
    0x48, 0x83, 0xfa, 0xea, 0x75, 0xba, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xbf,
    0x08, 0x00, 0x00, 0x00, 0xe8, 0x48, 0xfe, 0xff, 0xff, 0x48, 0x89, 0xc2,
    0xb8, 0x04, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xea, 0x75, 0x9d, 0xbe,
    0x00, 0x08, 0x08, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe8, 0x2b, 0xfe,
    0xff, 0xff, 0x48, 0x89, 0xc3, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x8e, 0xae,
    0x11, 0x00, 0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xc6, 0xbf, 0x48, 0x00, 0x00, 0x00, 0xe8, 0xd7, 0xfd,
    0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x06, 0x00, 0x00, 0x00, 0x48, 0x83,
    0xfa, 0x01, 0x0f, 0x85, 0x58, 0xff, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xba, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x48, 0x00,
    0x00, 0x00, 0xe8, 0xae, 0xfd, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x07,
    0x00, 0x00, 0x00, 0x48, 0x81, 0xfa, 0x02, 0x08, 0x00, 0x00, 0x0f, 0x85,
    0x2c, 0xff, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94,
    0x24, 0x10, 0x01, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x05, 0x00, 0x00,
    0x00, 0xe8, 0x7f, 0xfd, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x40,
    0x11, 0x00, 0x00, 0x0f, 0xb6, 0x94, 0x24, 0x29, 0x01, 0x00, 0x00, 0xc1,
    0xe2, 0x08, 0x0f, 0xb6, 0x84, 0x24, 0x2a, 0x01, 0x00, 0x00, 0xc1, 0xe0,
    0x10, 0x09, 0xc2, 0x0f, 0xb6, 0x84, 0x24, 0x28, 0x01, 0x00, 0x00, 0x09,
    0xc2, 0x0f, 0xb6, 0x84, 0x24, 0x2b, 0x01, 0x00, 0x00, 0xc1, 0xe0, 0x18,
    0x09, 0xc2, 0xb8, 0x09, 0x00, 0x00, 0x00, 0x81, 0xfa, 0x80, 0x01, 0x00,
    0x00, 0x0f, 0x85, 0xc9, 0xfe, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00,
    0xba, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x08, 0x00, 0x00,
    0x00, 0xe8, 0x1f, 0xfd, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xea,
    0x10, 0x00, 0x00, 0xb9, 0x63, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xde, 0xbf, 0x08, 0x00, 0x00, 0x00, 0xe8, 0xff, 0xfc,
    0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x0b, 0x00, 0x00, 0x00, 0x48, 0x83,
    0xfa, 0xea, 0x0f, 0x85, 0x80, 0xfe, 0xff, 0xff, 0x48, 0xc7, 0x84, 0x24,
    0x08, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb9, 0x08, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x94, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xde,
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xe8, 0xc7, 0xfc, 0xff, 0xff, 0x48, 0x89,
    0xc2, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xea, 0x0f, 0x85,
    0x48, 0xfe, 0xff, 0xff, 0xb9, 0x07, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94,
    0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x00, 0x00, 0x00,
    0x00, 0xe8, 0x9b, 0xfc, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x0d, 0x00,
    0x00, 0x00, 0x48, 0x83, 0xfa, 0xea, 0x0f, 0x85, 0x1c, 0xfe, 0xff, 0xff,
    0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8,
    0xd5, 0xfc, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x0e, 0x00, 0x00, 0x00,
    0x48, 0x83, 0xfa, 0xf5, 0x0f, 0x85, 0xfa, 0xfd, 0xff, 0xff, 0x48, 0x8d,
    0xb4, 0x24, 0xe0, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x9d, 0xfc,
    0xff, 0xff, 0x48, 0x89, 0xc2, 0x48, 0x8b, 0x84, 0x24, 0xe0, 0x00, 0x00,
    0x00, 0x48, 0x0b, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x0b, 0x84,
    0x24, 0xf0, 0x00, 0x00, 0x00, 0x48, 0x0b, 0x84, 0x24, 0xf8, 0x00, 0x00,
    0x00, 0x48, 0x09, 0xd0, 0x0f, 0x85, 0x09, 0x10, 0x00, 0x00, 0x48, 0x8d,
    0x8c, 0x24, 0xde, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbe,
    0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x8a, 0xfc, 0xff, 0xff,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xf0, 0x0f, 0x00, 0x00, 0x66, 0x83, 0xbc,
    0x24, 0xde, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x85, 0xeb, 0x0f, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x80, 0xc3, 0xc9, 0x01,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbe, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xb6, 0xfc, 0xff, 0xff, 0x48,
    0x89, 0xc2, 0xb8, 0x11, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xf2, 0x0f,
    0x85, 0x33, 0xfd, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d,
    0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf,
    0x63, 0x00, 0x00, 0x00, 0xe8, 0x88, 0xfc, 0xff, 0xff, 0x48, 0x89, 0xc2,
    0xb8, 0x12, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xf7, 0x0f, 0x85, 0x05,
    0xfd, 0xff, 0xff, 0x48, 0xc7, 0x84, 0x24, 0x90, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0x98, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xa0, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xa8, 0x00, 0x00, 0x00, 0x00,
    0xca, 0x9a, 0x3b, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24,
    0x90, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0xe8, 0x2c, 0xfc, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x13, 0x00, 0x00,
    0x00, 0x48, 0x83, 0xfa, 0xea, 0x0f, 0x85, 0xa9, 0xfc, 0xff, 0xff, 0xb9,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0x90, 0x00, 0x00, 0x00,
    0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xe8, 0xfe,
    0xfb, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x14, 0x00, 0x00, 0x00, 0x48,
    0x83, 0xfa, 0xea, 0x0f, 0x85, 0x7b, 0xfc, 0xff, 0xff, 0xb9, 0x00, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe, 0x04,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xd2, 0xfb, 0xff, 0xff, 0x48,
    0x89, 0xc2, 0xb8, 0x15, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xea, 0x0f,
    0x85, 0x4f, 0xfc, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0xb4, 0x24, 0x88, 0x00, 0x00, 0x00, 0xbf,
    0x25, 0x01, 0x00, 0x00, 0xe8, 0xa0, 0xfa, 0xff, 0xff, 0x48, 0x85, 0xc0,
    0x0f, 0x85, 0x93, 0x0e, 0x00, 0x00, 0x48, 0x63, 0xbc, 0x24, 0x88, 0x00,
    0x00, 0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0,
    0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xe8, 0x7c, 0xfb, 0xff,
    0xff, 0x48, 0x89, 0xc2, 0xb8, 0x17, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa,
    0xea, 0x0f, 0x85, 0xf9, 0xfb, 0xff, 0xff, 0x48, 0x63, 0xbc, 0x24, 0x88,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0xb4, 0x24, 0xe0, 0x00, 0x00, 0x00, 0xe8,
    0x97, 0xfa, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x18, 0x00, 0x00, 0x00,
    0x48, 0x83, 0xfa, 0xea, 0x0f, 0x85, 0xd2, 0xfb, 0xff, 0xff, 0xbe, 0x00,
    0x00, 0x00, 0x00, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xe8, 0x76, 0xfa, 0xff,
    0xff, 0x48, 0x89, 0xc2, 0xb8, 0x19, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa,
    0xf7, 0x0f, 0x85, 0xb1, 0xfb, 0xff, 0xff, 0xbe, 0x00, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xdf, 0xe8, 0x57, 0xfa, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8,
    0x1a, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xf2, 0x0f, 0x85, 0x92, 0xfb,
    0xff, 0xff, 0x48, 0x63, 0xb4, 0x24, 0x88, 0x00, 0x00, 0x00, 0xb9, 0x00,
    0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x03, 0x00, 0x00,
    0x00, 0xe8, 0xe3, 0xf9, 0xff, 0xff, 0x48, 0x63, 0xb4, 0x24, 0x8c, 0x00,
    0x00, 0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8, 0xc7, 0xf9, 0xff, 0xff, 0xb9, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xb1, 0xfa, 0xff, 0xff,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xaa, 0x0d, 0x00, 0x00, 0x48, 0x8d, 0xb4,
    0x24, 0xe0, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xda, 0xf9, 0xff,
    0xff, 0x48, 0x89, 0xc2, 0x48, 0x8b, 0x84, 0x24, 0xe0, 0x00, 0x00, 0x00,
    0x48, 0x0b, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48, 0x0b, 0x84, 0x24,
    0xf0, 0x00, 0x00, 0x00, 0x48, 0x09, 0xd0, 0x0f, 0x85, 0x80, 0x0d, 0x00,
    0x00, 0x48, 0x8b, 0x84, 0x24, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x83, 0xe8,
    0x01, 0x48, 0x3d, 0x7f, 0xc3, 0xc9, 0x01, 0x0f, 0x87, 0x72, 0x0d, 0x00,
    0x00, 0x48, 0x8d, 0x8c, 0x24, 0xde, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00,
    0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xb7,
    0xf9, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x59, 0x0d, 0x00, 0x00,
    0x48, 0x8d, 0x8c, 0x24, 0xde, 0x00, 0x00, 0x00, 0xba, 0xc8, 0x00, 0x00,
    0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x94, 0xf9,
    0xff, 0xff, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x3f, 0x0d, 0x00, 0x00,
    0xb8, 0x1e, 0x00, 0x00, 0x00, 0x66, 0x83, 0xbc, 0x24, 0xde, 0x00, 0x00,
    0x00, 0x01, 0x0f, 0x85, 0x90, 0xfa, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24,
    0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x49, 0xf9, 0xff, 0xff,
    0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85, 0x1b, 0x0d, 0x00, 0x00, 0xb8, 0x1f,
    0x00, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08, 0x01, 0x00, 0x00, 0x01,
    0x0f, 0x85, 0x62, 0xfa, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01,
    0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x1b, 0xf9, 0xff, 0xff, 0x48, 0x89,
    0xc2, 0xb8, 0x20, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xf5, 0x0f, 0x85,
    0x40, 0xfa, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x54,
    0x24, 0x70, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xbf, 0xe4, 0x00, 0x00, 0x00,
    0xe8, 0x94, 0xf8, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xcd, 0x0c,
    0x00, 0x00, 0x48, 0x69, 0x44, 0x24, 0x70, 0x00, 0xca, 0x9a, 0x3b, 0x48,
    0x03, 0x44, 0x24, 0x78, 0x48, 0x2d, 0xc0, 0x3b, 0x47, 0x03, 0x48, 0xc7,
    0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x31, 0x01, 0xb9, 0x00,
    0xca, 0x9a, 0x3b, 0x48, 0x99, 0x48, 0xf7, 0xf9, 0x48, 0x89, 0x84, 0x24,
    0xc0, 0x00, 0x00, 0x00, 0x48, 0x89, 0x94, 0x24, 0xc8, 0x00, 0x00, 0x00,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00,
    0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x2f, 0xf9,
    0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x6e, 0x0c, 0x00, 0x00, 0x48,
    0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x6e,
    0xf8, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85, 0x5e, 0x0c, 0x00,
    0x00, 0xb8, 0x23, 0x00, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08, 0x01,
    0x00, 0x00, 0x03, 0x0f, 0x85, 0x87, 0xf9, 0xff, 0xff, 0x48, 0x8d, 0xb4,
    0x24, 0xe0, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x2a, 0xf8, 0xff,
    0xff, 0x48, 0x81, 0xbc, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x31,
    0x01, 0x0f, 0x85, 0x32, 0x0c, 0x00, 0x00, 0x48, 0x0b, 0x84, 0x24, 0xf0,
    0x00, 0x00, 0x00, 0x0f, 0x85, 0x2e, 0x0c, 0x00, 0x00, 0x48, 0x8b, 0x84,
    0x24, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x83, 0xe8, 0x01, 0x48, 0x3d, 0xff,
    0x2c, 0x31, 0x01, 0x0f, 0x87, 0x20, 0x0c, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb9, 0x00, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x66, 0xf8, 0xff, 0xff, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0xd7, 0x0b, 0x00, 0x00, 0x48, 0x8d, 0xb4, 0x24,
    0xe0, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x8f, 0xf7, 0xff, 0xff,
    0x48, 0x89, 0xc2, 0x48, 0x8b, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x48,
    0x0b, 0x84, 0x24, 0xf0, 0x00, 0x00, 0x00, 0x48, 0x0b, 0x84, 0x24, 0xf8,
    0x00, 0x00, 0x00, 0x48, 0x09, 0xd0, 0x0f, 0x85, 0xad, 0x0b, 0x00, 0x00,
    0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8,
    0x71, 0xf7, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x27, 0x00, 0x00, 0x00,
    0x48, 0x83, 0xfa, 0xf5, 0x0f, 0x85, 0x96, 0xf8, 0xff, 0xff, 0x48, 0xc7,
    0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x31, 0x01, 0x48, 0xc7,
    0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x31, 0x01, 0xb9, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xbd, 0xf7, 0xff, 0xff,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x42, 0x0b, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xc0, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x84,
    0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x4c,
    0x24, 0x50, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x6a, 0xf7, 0xff, 0xff, 0x48,
    0x81, 0x7c, 0x24, 0x58, 0x00, 0x2d, 0x31, 0x01, 0x0f, 0x85, 0xf3, 0x0a,
    0x00, 0x00, 0x48, 0x0b, 0x44, 0x24, 0x60, 0x0f, 0x85, 0xf2, 0x0a, 0x00,
    0x00, 0x48, 0x8b, 0x44, 0x24, 0x68, 0x48, 0x83, 0xe8, 0x01, 0x48, 0x3d,
    0xff, 0x2c, 0x31, 0x01, 0x0f, 0x87, 0xe7, 0x0a, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7,
    0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x31, 0x01, 0xb9, 0x01,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xf1, 0xf6, 0xff, 0xff,
    0x48, 0x89, 0xc2, 0xb8, 0x2a, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0xf2,
    0x0f, 0x85, 0x6e, 0xf7, 0xff, 0xff, 0x48, 0x8d, 0x8c, 0x24, 0xde, 0x00,
    0x00, 0x00, 0xba, 0xc8, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xdf, 0xe8, 0x3a, 0xf6, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8,
    0x2b, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0x01, 0x0f, 0x85, 0x42, 0xf7,
    0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89,
    0xdf, 0xe8, 0xfb, 0xf5, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85,
    0x4f, 0x0a, 0x00, 0x00, 0xb8, 0x2c, 0x00, 0x00, 0x00, 0x48, 0x83, 0xbc,
    0x24, 0x08, 0x01, 0x00, 0x00, 0x01, 0x0f, 0x85, 0x14, 0xf7, 0xff, 0xff,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xde, 0xbf, 0x20, 0x00, 0x00, 0x00, 0xe8, 0x6a, 0xf5, 0xff, 0xff, 0x48,
    0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x8e, 0x21, 0x0a, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x80, 0x96, 0x98, 0x00,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00,
    0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc7, 0xe8, 0x17, 0xf6,
    0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xd8, 0x09, 0x00, 0x00, 0x48,
    0x8d, 0x8c, 0x24, 0xde, 0x00, 0x00, 0x00, 0xba, 0xc8, 0x00, 0x00, 0x00,
    0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x69, 0xf5, 0xff,
    0xff, 0x48, 0x89, 0xc2, 0xb8, 0x2f, 0x00, 0x00, 0x00, 0x48, 0x83, 0xfa,
    0x01, 0x0f, 0x85, 0x71, 0xf6, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x2a, 0xf5, 0xff, 0xff, 0x48,
    0x83, 0xf8, 0x08, 0x0f, 0x85, 0x9c, 0x09, 0x00, 0x00, 0xb8, 0x30, 0x00,
    0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08, 0x01, 0x00, 0x00, 0x01, 0x0f,
    0x85, 0x43, 0xf6, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xee, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8,
    0x99, 0xf4, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x72, 0x09, 0x00,
    0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbe,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0x23, 0x01, 0x00, 0x00, 0xe8, 0x77, 0xf4,
    0xff, 0xff, 0x48, 0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02, 0x0f, 0x8e, 0x56,
    0x09, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x44, 0x01, 0x00, 0x00, 0x80, 0x48,
    0xc7, 0x44, 0x24, 0x48, 0x2a, 0x00, 0x00, 0x00, 0x4c, 0x8d, 0x54, 0x24,
    0x44, 0x41, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xb8, 0xe9, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xef, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85,
    0x23, 0x09, 0x00, 0x00, 0x4c, 0x8d, 0x64, 0x24, 0x20, 0x41, 0xba, 0x00,
    0x00, 0x00, 0x00, 0xb8, 0xe8, 0x00, 0x00, 0x00, 0xba, 0x02, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x0a,
    0x09, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x80,
    0xc3, 0xc9, 0x01, 0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x80,
    0xc3, 0xc9, 0x01, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24,
    0xb0, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0xe8, 0xc4, 0xf4, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xc1, 0x08,
    0x00, 0x00, 0x41, 0xba, 0xc8, 0x00, 0x00, 0x00, 0x41, 0xb8, 0x00, 0x00,
    0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe8, 0x00, 0x00,
    0x00, 0xba, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x4c, 0x89, 0xe6,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x9d, 0x08, 0x00, 0x00,
    0x83, 0x7c, 0x24, 0x20, 0x01, 0x0f, 0x85, 0x9c, 0x08, 0x00, 0x00, 0xb8,
    0x36, 0x00, 0x00, 0x00, 0x48, 0x83, 0x7c, 0x24, 0x24, 0x2a, 0x0f, 0x85,
    0x00, 0xf5, 0xff, 0xff, 0x41, 0xba, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe8,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x7f, 0x08,
    0x00, 0x00, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89,
    0xdf, 0xe8, 0xa3, 0xf3, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85,
    0x6f, 0x08, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08, 0x01, 0x00, 0x00,
    0x00, 0x0f, 0x84, 0x6a, 0x08, 0x00, 0x00, 0x41, 0xba, 0xc8, 0x00, 0x00,
    0x00, 0x41, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xb8, 0xe8, 0x00, 0x00, 0x00, 0xba, 0x02, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xef, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x49, 0x89, 0xc0, 0xb8, 0x39,
    0x00, 0x00, 0x00, 0x49, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x8b, 0xf4, 0xff,
    0xff, 0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00,
    0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xb2,
    0xf3, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xeb, 0x07, 0x00, 0x00,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xee, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8, 0x8e, 0xf2, 0xff, 0xff, 0x48,
    0x85, 0xc0, 0x0f, 0x85, 0xd5, 0x07, 0x00, 0x00, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x03, 0x00,
    0x00, 0x00, 0xe8, 0x6e, 0xf2, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85,
    0xbf, 0x07, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00,
    0x00, 0x00, 0xe8, 0x86, 0xf2, 0xff, 0xff, 0x48, 0x89, 0xc3, 0x48, 0x83,
    0xf8, 0x02, 0x0f, 0x8e, 0xad, 0x07, 0x00, 0x00, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xba, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc6, 0xbf, 0x48, 0x00,
    0x00, 0x00, 0xe8, 0x32, 0xf2, 0xff, 0xff, 0x48, 0x89, 0xc2, 0xb8, 0x3e,
    0x00, 0x00, 0x00, 0x48, 0x83, 0xfa, 0x02, 0x0f, 0x85, 0xb3, 0xf3, 0xff,
    0xff, 0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x80, 0xf0, 0xfa,
    0x02, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00,
    0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xda,
    0xf2, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x3b, 0x07, 0x00, 0x00,
    0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8,
    0x19, 0xf2, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85, 0x2b, 0x07,
    0x00, 0x00, 0xb8, 0x40, 0x00, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08,
    0x01, 0x00, 0x00, 0x01, 0x0f, 0x85, 0x32, 0xf3, 0xff, 0xff, 0xb9, 0x00,
    0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00,
    0x00, 0xbf, 0x39, 0x00, 0x00, 0x00, 0xe8, 0x86, 0xf1, 0xff, 0xff, 0x48,
    0x89, 0xc5, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0xfc, 0x06, 0x00, 0x00, 0x75,
    0x57, 0x48, 0xc7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44,
    0x24, 0x08, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x18, 0x80, 0xc3, 0xc9, 0x01,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe2, 0xbe, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xdf, 0xe8, 0x44, 0xf2, 0xff, 0xff, 0x48, 0x83, 0xf8,
    0x01, 0x48, 0x19, 0xf6, 0x48, 0x83, 0xc6, 0x3d, 0xb9, 0x00, 0x00, 0x00,
    0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x3c, 0x00, 0x00, 0x00, 0xe8,
    0x21, 0xf1, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xdf, 0xe8, 0x6d, 0xf1, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08,
    0x0f, 0x85, 0x93, 0x06, 0x00, 0x00, 0xb8, 0x42, 0x00, 0x00, 0x00, 0x48,
    0x83, 0xbc, 0x24, 0x08, 0x01, 0x00, 0x00, 0x01, 0x0f, 0x85, 0x86, 0xf2,
    0xff, 0xff, 0xbe, 0x3c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0xe8, 0x9c,
    0xf1, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x84, 0x73, 0x06, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x5a, 0x62, 0x02,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00,
    0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x97, 0xf1,
    0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x2a, 0x06, 0x00, 0x00, 0x48,
    0x8d, 0x8c, 0x24, 0xde, 0x00, 0x00, 0x00, 0x48, 0xc7, 0xc2, 0xff, 0xff,
    0xff, 0xff, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xe7,
    0xf0, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x01, 0x0f, 0x85, 0x0e, 0x06, 0x00,
    0x00, 0xb8, 0x45, 0x00, 0x00, 0x00, 0x66, 0x83, 0xbc, 0x24, 0xde, 0x00,
    0x00, 0x00, 0x01, 0x0f, 0x85, 0xe3, 0xf1, 0xff, 0xff, 0x48, 0x8d, 0xb4,
    0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x9c, 0xf0, 0xff,
    0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85, 0xea, 0x05, 0x00, 0x00, 0xb8,
    0x46, 0x00, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0x08, 0x01, 0x00, 0x00,
    0x01, 0x0f, 0x85, 0xb5, 0xf1, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00,
    0xba, 0x00, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x23,
    0x01, 0x00, 0x00, 0xe8, 0x09, 0xf0, 0xff, 0xff, 0x48, 0x89, 0xc5, 0x48,
    0x83, 0xf8, 0x02, 0x0f, 0x8e, 0xba, 0x05, 0x00, 0x00, 0xc7, 0x44, 0x24,
    0x44, 0x01, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x48, 0x07, 0x00,
    0x00, 0x00, 0x4c, 0x8d, 0x54, 0x24, 0x44, 0x41, 0xb8, 0x00, 0x00, 0x00,
    0x00, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xb8, 0xe9, 0x00, 0x00, 0x00,
    0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xda, 0x0f,
    0x05, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x87, 0x05, 0x00, 0x00, 0xb9, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xbe,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xa9, 0xf0, 0xff, 0xff,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x6e, 0x05, 0x00, 0x00, 0x49, 0xc7, 0xc2,
    0xff, 0xff, 0xff, 0xff, 0x41, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x41, 0xb9,
    0x00, 0x00, 0x00, 0x00, 0xb8, 0xe8, 0x00, 0x00, 0x00, 0xba, 0x02, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xef, 0x4c, 0x89, 0xe6, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0x01, 0x0f, 0x85, 0x49, 0x05, 0x00, 0x00, 0xb8, 0x4a, 0x00, 0x00,
    0x00, 0x48, 0x83, 0x7c, 0x24, 0x24, 0x07, 0x0f, 0x85, 0xef, 0xf0, 0xff,
    0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0xe8, 0xa8, 0xef, 0xff, 0xff, 0x48, 0x83, 0xf8, 0x08, 0x0f, 0x85, 0x28,
    0x05, 0x00, 0x00, 0xb8, 0x4b, 0x00, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24,
    0x08, 0x01, 0x00, 0x00, 0x01, 0x0f, 0x85, 0xc1, 0xf0, 0xff, 0xff, 0xb9,
    0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xee,
    0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8, 0x17, 0xef, 0xff, 0xff, 0x48, 0x85,
    0xc0, 0x0f, 0x85, 0xfe, 0x04, 0x00, 0x00, 0xbf, 0x00, 0x00, 0x00, 0x00,
    0xe8, 0x1f, 0xf0, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xf5, 0x04,
    0x00, 0x00, 0xc7, 0x05, 0xc0, 0x1e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00,
    0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xab, 0xef,
    0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xa2, 0x04, 0x00, 0x00, 0xb9,
    0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00,
    0x00, 0x00, 0xbf, 0x39, 0x00, 0x00, 0x00, 0xe8, 0x85, 0xee, 0xff, 0xff,
    0x48, 0x89, 0xc5, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0x87, 0x04, 0x00, 0x00,
    0x75, 0x49, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00,
    0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x6e, 0x00, 0x00, 0x00, 0xe8, 0x5e,
    0xee, 0xff, 0xff, 0x48, 0x89, 0xc6, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba,
    0x0a, 0x00, 0x00, 0x00, 0xbf, 0x3e, 0x00, 0x00, 0x00, 0xe8, 0x47, 0xee,
    0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00,
    0xbe, 0x3e, 0x00, 0x00, 0x00, 0xbf, 0x3c, 0x00, 0x00, 0x00, 0xe8, 0x2e,
    0xee, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01, 0x00, 0x00, 0x48,
    0x89, 0xdf, 0xe8, 0x7a, 0xee, 0xff, 0xff, 0x48, 0x83, 0xf8, 0xfc, 0x0f,
    0x85, 0x2c, 0x04, 0x00, 0x00, 0x8b, 0x15, 0xdd, 0x1d, 0x00, 0x00, 0xb8,
    0x51, 0x00, 0x00, 0x00, 0x83, 0xfa, 0x01, 0x0f, 0x85, 0x93, 0xef, 0xff,
    0xff, 0xbe, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0xe8, 0xa9, 0xee,
    0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x84, 0x0c, 0x04, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb9,
    0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24, 0xb0, 0x00, 0x00, 0x00,
    0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0xa4, 0xee, 0xff,
    0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0xc3, 0x03, 0x00, 0x00, 0xbf, 0x00,
    0x00, 0x00, 0x10, 0xe8, 0xa8, 0xee, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f,
    0x85, 0xba, 0x03, 0x00, 0x00, 0xc7, 0x05, 0x49, 0x1d, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xb8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xc0, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0xc7, 0x84, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x00,
    0xb4, 0xc4, 0x04, 0xb9, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x94, 0x24,
    0xb0, 0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0xe8, 0x34, 0xee, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x85, 0x67, 0x03,
    0x00, 0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x00,
    0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x39, 0x00, 0x00, 0x00, 0xe8, 0x0e,
    0xed, 0xff, 0xff, 0x48, 0x89, 0xc5, 0x48, 0x85, 0xc0, 0x0f, 0x88, 0x4c,
    0x03, 0x00, 0x00, 0x75, 0x49, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00,
    0x00, 0x00, 0x00, 0xbe, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x6e, 0x00, 0x00,
    0x00, 0xe8, 0xe7, 0xec, 0xff, 0xff, 0x48, 0x89, 0xc6, 0xb9, 0x00, 0x00,
    0x00, 0x00, 0xba, 0x0a, 0x00, 0x00, 0x00, 0xbf, 0x3e, 0x00, 0x00, 0x00,
    0xe8, 0xd0, 0xec, 0xff, 0xff, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00,
    0x00, 0x00, 0x00, 0xbe, 0x3f, 0x00, 0x00, 0x00, 0xbf, 0x3c, 0x00, 0x00,
    0x00, 0xe8, 0xb7, 0xec, 0xff, 0xff, 0x48, 0x8d, 0xb4, 0x24, 0x08, 0x01,
    0x00, 0x00, 0x48, 0x89, 0xdf, 0xe8, 0x03, 0xed, 0xff, 0xff, 0x48, 0x83,
    0xf8, 0x08, 0x0f, 0x85, 0xf1, 0x02, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24,
    0x08, 0x01, 0x00, 0x00, 0x01, 0x0f, 0x85, 0xec, 0x02, 0x00, 0x00, 0x8b,
    0x15, 0x57, 0x1c, 0x00, 0x00, 0xb8, 0x58, 0x00, 0x00, 0x00, 0x83, 0xfa,
    0x01, 0x0f, 0x85, 0x0d, 0xee, 0xff, 0xff, 0xbe, 0x3f, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xef, 0xe8, 0x23, 0xed, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f,
    0x84, 0xcc, 0x02, 0x00, 0x00, 0xb9, 0x00, 0x00, 0x00, 0x00, 0xba, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xde, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8,
    0x4d, 0xec, 0xff, 0xff, 0x48, 0xf7, 0xd8, 0x19, 0xc0, 0x83, 0xe0, 0x5a,
    0xe9, 0xd3, 0xed, 0xff, 0xff, 0xb8, 0x05, 0x00, 0x00, 0x00, 0xe9, 0xc9,
    0xed, 0xff, 0xff, 0xb8, 0x08, 0x00, 0x00, 0x00, 0xe9, 0xbf, 0xed, 0xff,
    0xff, 0xb8, 0x0a, 0x00, 0x00, 0x00, 0xe9, 0xb5, 0xed, 0xff, 0xff, 0xb8,
    0x0f, 0x00, 0x00, 0x00, 0xe9, 0xab, 0xed, 0xff, 0xff, 0xb8, 0x10, 0x00,
    0x00, 0x00, 0xe9, 0xa1, 0xed, 0xff, 0xff, 0xb8, 0x10, 0x00, 0x00, 0x00,
    0xe9, 0x97, 0xed, 0xff, 0xff, 0xb8, 0x16, 0x00, 0x00, 0x00, 0xe9, 0x8d,
    0xed, 0xff, 0xff, 0xb8, 0x1b, 0x00, 0x00, 0x00, 0xe9, 0x83, 0xed, 0xff,
    0xff, 0xb8, 0x1c, 0x00, 0x00, 0x00, 0xe9, 0x79, 0xed, 0xff, 0xff, 0xb8,
    0x1c, 0x00, 0x00, 0x00, 0xe9, 0x6f, 0xed, 0xff, 0xff, 0xb8, 0x1d, 0x00,
    0x00, 0x00, 0xe9, 0x65, 0xed, 0xff, 0xff, 0xb8, 0x1e, 0x00, 0x00, 0x00,
    0xe9, 0x5b, 0xed, 0xff, 0xff, 0xb8, 0x1f, 0x00, 0x00, 0x00, 0xe9, 0x51,
    0xed, 0xff, 0xff, 0xb8, 0x21, 0x00, 0x00, 0x00, 0xe9, 0x47, 0xed, 0xff,
    0xff, 0xb8, 0x22, 0x00, 0x00, 0x00, 0xe9, 0x3d, 0xed, 0xff, 0xff, 0xb8,
    0x23, 0x00, 0x00, 0x00, 0xe9, 0x33, 0xed, 0xff, 0xff, 0xb8, 0x24, 0x00,
    0x00, 0x00, 0xe9, 0x29, 0xed, 0xff, 0xff, 0xb8, 0x24, 0x00, 0x00, 0x00,
    0xe9, 0x1f, 0xed, 0xff, 0xff, 0xb8, 0x24, 0x00, 0x00, 0x00, 0xe9, 0x15,
    0xed, 0xff, 0xff, 0xb8, 0x25, 0x00, 0x00, 0x00, 0xe9, 0x0b, 0xed, 0xff,
    0xff, 0xb8, 0x26, 0x00, 0x00, 0x00, 0xe9, 0x01, 0xed, 0xff, 0xff, 0xb8,
    0x28, 0x00, 0x00, 0x00, 0xe9, 0xf7, 0xec, 0xff, 0xff, 0xb8, 0x29, 0x00,
    0x00, 0x00, 0xe9, 0xed, 0xec, 0xff, 0xff, 0xb8, 0x29, 0x00, 0x00, 0x00,
    0xe9, 0xe3, 0xec, 0xff, 0xff, 0xb8, 0x29, 0x00, 0x00, 0x00, 0xe9, 0xd9,
    0xec, 0xff, 0xff, 0xb8, 0x2c, 0x00, 0x00, 0x00, 0xe9, 0xcf, 0xec, 0xff,
    0xff, 0xb8, 0x2d, 0x00, 0x00, 0x00, 0xe9, 0xc5, 0xec, 0xff, 0xff, 0xb8,
    0x2e, 0x00, 0x00, 0x00, 0xe9, 0xbb, 0xec, 0xff, 0xff, 0xb8, 0x30, 0x00,
    0x00, 0x00, 0xe9, 0xb1, 0xec, 0xff, 0xff, 0xb8, 0x31, 0x00, 0x00, 0x00,
    0xe9, 0xa7, 0xec, 0xff, 0xff, 0xb8, 0x32, 0x00, 0x00, 0x00, 0xe9, 0x9d,
    0xec, 0xff, 0xff, 0xb8, 0x33, 0x00, 0x00, 0x00, 0xe9, 0x93, 0xec, 0xff,
    0xff, 0xb8, 0x34, 0x00, 0x00, 0x00, 0xe9, 0x89, 0xec, 0xff, 0xff, 0xb8,
    0x35, 0x00, 0x00, 0x00, 0xe9, 0x7f, 0xec, 0xff, 0xff, 0xb8, 0x36, 0x00,
    0x00, 0x00, 0xe9, 0x75, 0xec, 0xff, 0xff, 0xb8, 0x36, 0x00, 0x00, 0x00,
    0xe9, 0x6b, 0xec, 0xff, 0xff, 0xb8, 0x37, 0x00, 0x00, 0x00, 0xe9, 0x61,
    0xec, 0xff, 0xff, 0xb8, 0x38, 0x00, 0x00, 0x00, 0xe9, 0x57, 0xec, 0xff,
    0xff, 0xb8, 0x38, 0x00, 0x00, 0x00, 0xe9, 0x4d, 0xec, 0xff, 0xff, 0xb8,
    0x3a, 0x00, 0x00, 0x00, 0xe9, 0x43, 0xec, 0xff, 0xff, 0xb8, 0x3b, 0x00,
    0x00, 0x00, 0xe9, 0x39, 0xec, 0xff, 0xff, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0xe9, 0x2f, 0xec, 0xff, 0xff, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0xe9, 0x25,
    0xec, 0xff, 0xff, 0xb8, 0x3f, 0x00, 0x00, 0x00, 0xe9, 0x1b, 0xec, 0xff,
    0xff, 0xb8, 0x40, 0x00, 0x00, 0x00, 0xe9, 0x11, 0xec, 0xff, 0xff, 0xb8,
    0x41, 0x00, 0x00, 0x00, 0xe9, 0x07, 0xec, 0xff, 0xff, 0xb8, 0x42, 0x00,
    0x00, 0x00, 0xe9, 0xfd, 0xeb, 0xff, 0xff, 0xb8, 0x43, 0x00, 0x00, 0x00,
    0xe9, 0xf3, 0xeb, 0xff, 0xff, 0xb8, 0x44, 0x00, 0x00, 0x00, 0xe9, 0xe9,
    0xeb, 0xff, 0xff, 0xb8, 0x45, 0x00, 0x00, 0x00, 0xe9, 0xdf, 0xeb, 0xff,
    0xff, 0xb8, 0x46, 0x00, 0x00, 0x00, 0xe9, 0xd5, 0xeb, 0xff, 0xff, 0xb8,
    0x47, 0x00, 0x00, 0x00, 0xe9, 0xcb, 0xeb, 0xff, 0xff, 0xb8, 0x48, 0x00,
    0x00, 0x00, 0xe9, 0xc1, 0xeb, 0xff, 0xff, 0xb8, 0x49, 0x00, 0x00, 0x00,
    0xe9, 0xb7, 0xeb, 0xff, 0xff, 0xb8, 0x4a, 0x00, 0x00, 0x00, 0xe9, 0xad,
    0xeb, 0xff, 0xff, 0xb8, 0x4b, 0x00, 0x00, 0x00, 0xe9, 0xa3, 0xeb, 0xff,
    0xff, 0xb8, 0x4c, 0x00, 0x00, 0x00, 0xe9, 0x99, 0xeb, 0xff, 0xff, 0xb8,
    0x4d, 0x00, 0x00, 0x00, 0xe9, 0x8f, 0xeb, 0xff, 0xff, 0xb8, 0x4e, 0x00,
    0x00, 0x00, 0xe9, 0x85, 0xeb, 0xff, 0xff, 0xb8, 0x4f, 0x00, 0x00, 0x00,
    0xe9, 0x7b, 0xeb, 0xff, 0xff, 0xb8, 0x50, 0x00, 0x00, 0x00, 0xe9, 0x71,
    0xeb, 0xff, 0xff, 0xb8, 0x52, 0x00, 0x00, 0x00, 0xe9, 0x67, 0xeb, 0xff,
    0xff, 0xb8, 0x53, 0x00, 0x00, 0x00, 0xe9, 0x5d, 0xeb, 0xff, 0xff, 0xb8,
    0x54, 0x00, 0x00, 0x00, 0xe9, 0x53, 0xeb, 0xff, 0xff, 0xb8, 0x55, 0x00,
    0x00, 0x00, 0xe9, 0x49, 0xeb, 0xff, 0xff, 0xb8, 0x56, 0x00, 0x00, 0x00,
    0xe9, 0x3f, 0xeb, 0xff, 0xff, 0xb8, 0x57, 0x00, 0x00, 0x00, 0xe9, 0x35,
    0xeb, 0xff, 0xff, 0xb8, 0x57, 0x00, 0x00, 0x00, 0xe9, 0x2b, 0xeb, 0xff,
    0xff, 0xb8, 0x59, 0x00, 0x00, 0x00, 0xe9, 0x21, 0xeb, 0xff, 0xff,
];

/// Unit-030 check: timerfd. Creation clock and flag
/// validation (alarm clocks -EPERM, flags checked first),
/// descriptor shape (cloexec, O_RDWR status flags,
/// anonymous-inode fstat, lseek whence range, pipe-size
/// commands -EBADF), settime/gettime validation in Linux's
/// order (copy-in -EFAULT first, then timespec, flags,
/// descriptor), relative expiry with exact read size and
/// fault errors (a faulting read still takes the
/// expirations), periodic abstime expirations in the past
/// counted exactly, periodic overrun, the old value,
/// TFD_TIMER_CANCEL_ON_SET accepted, realtime and boottime
/// clocks, the KTIME_MAX interval cap, dup sharing,
/// F_SETFL toggling O_NONBLOCK, the timerfd limit,
/// edge-triggered epoll while undrained and after
/// draining, select readiness, and poll never reporting
/// writable. Then the ring-3 program runs as pid 1 for
/// blocking, child wakeup, untimed waits, -EINTR and
/// SA_RESTART. Every expectation was verified against the
/// host Linux kernel first; times are tick-quantised, so
/// remaining times are checked as ranges.
fn timerfd_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct EpollEvent {
        events: u32,
        data: u64,
    }
    fn create(clock: i64, flags: u64) -> i64 {
        syscall(SYS_TIMERFD_CREATE, [clock as u64, flags, 0, 0, 0, 0])
    }
    fn settime_fields(
        fd: i64,
        flags: u64,
        fields: [i64; 4],
        old: Option<&mut [i64; 4]>,
    ) -> i64 {
        let old_ptr = match old {
            Some(old) => old.as_mut_ptr() as u64,
            None => 0,
        };
        syscall(
            SYS_TIMERFD_SETTIME,
            [fd as u64, flags, fields.as_ptr() as u64, old_ptr, 0, 0],
        )
    }
    fn settime(fd: i64, flags: u64, interval_ns: i64, value_ns: i64) -> i64 {
        settime_fields(
            fd,
            flags,
            [
                interval_ns / 1_000_000_000,
                interval_ns % 1_000_000_000,
                value_ns / 1_000_000_000,
                value_ns % 1_000_000_000,
            ],
            None,
        )
    }
    fn gettime(fd: i64) -> (i64, [i64; 4]) {
        let mut cur = [0i64; 4];
        let n = syscall(
            SYS_TIMERFD_GETTIME,
            [fd as u64, cur.as_mut_ptr() as u64, 0, 0, 0, 0],
        );
        (n, cur)
    }
    fn read_val(fd: i64) -> (i64, u64) {
        let mut value = 0u64;
        let n = sys(
            SYS_READ,
            fd as u64,
            core::ptr::addr_of_mut!(value) as u64,
            8,
        );
        (n, value)
    }
    fn close(fd: i64) -> bool {
        sys(SYS_CLOSE, fd as u64, 0, 0) == 0
    }
    fn poll_ms(fd: i64, events: u16, timeout_ms: i64) -> (i64, u16) {
        // struct pollfd: fd, events, revents.
        let mut entry = [0u8; 8];
        entry[0..4].copy_from_slice(&(fd as i32).to_le_bytes());
        entry[4..6].copy_from_slice(&events.to_le_bytes());
        let n = syscall(
            SYS_POLL,
            [
                entry.as_mut_ptr() as u64,
                1,
                timeout_ms as u64,
                0,
                0,
                0,
            ],
        );
        (n, u16::from_le_bytes([entry[6], entry[7]]))
    }

    // Creation validation and descriptor shape.
    check!(
        create(99, 0) == -EINVAL
            && create(-1, 0) == -EINVAL
            && create(8, 0) == -EPERM
            && create(9, 0) == -EPERM
            && create(1, 1) == -EINVAL
            && create(8, 1) == -EINVAL,
        "FerrumOS: timerfd create validation mismatch\n"
    );
    let fd = create(1, O_NONBLOCK | O_CLOEXEC);
    check!(fd >= 3, "FerrumOS: timerfd create failed\n");
    check!(
        sys(SYS_FCNTL, fd as u64, 1, 0) == 1,
        "FerrumOS: timerfd cloexec mismatch\n"
    );
    check!(
        sys(SYS_FCNTL, fd as u64, 3, 0) == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: timerfd getfl mismatch\n"
    );
    let mut stat = [0u8; 144];
    check!(
        sys(SYS_FSTAT, fd as u64, stat.as_mut_ptr() as u64, 0) == 0
            && u32::from_le_bytes([stat[24], stat[25], stat[26], stat[27]])
                == 0o600,
        "FerrumOS: timerfd fstat mismatch\n"
    );
    check!(
        sys(SYS_LSEEK, fd as u64, 0, 0) == 0
            && sys(SYS_LSEEK, fd as u64, 0, 4) == 0
            && sys(SYS_LSEEK, fd as u64, 0, 99) == -EINVAL
            && sys(SYS_FCNTL, fd as u64, 1032, 0) == -EBADF
            && sys(SYS_FCNTL, fd as u64, 1031, 4096) == -EBADF,
        "FerrumOS: timerfd lseek pipe-size mismatch\n"
    );
    check!(
        gettime(fd) == (0, [0, 0, 0, 0]),
        "FerrumOS: timerfd disarmed gettime mismatch\n"
    );
    let mut value = 0u64;
    check!(
        read_val(fd).0 == -EAGAIN
            && sys(SYS_READ, fd as u64, core::ptr::addr_of_mut!(value) as u64, 7)
                == -EINVAL
            && sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(value) as u64, 8)
                == -EINVAL
            && sys(SYS_WRITE, fd as u64, core::ptr::addr_of!(value) as u64, 0)
                == -EINVAL
            && poll_ms(fd, POLLIN, 0) == (0, 0),
        "FerrumOS: timerfd disarmed read write poll mismatch\n"
    );

    // Settime/gettime validation, in Linux's order.
    check!(
        syscall(SYS_TIMERFD_SETTIME, [fd as u64, 0, 0, 0, 0, 0]) == -EFAULT
            && settime(99, 0, 0, 30_000_000) == -EBADF
            && settime_fields(fd, 0, [0, 0, 0, 1_000_000_000], None) == -EINVAL
            && settime_fields(99, 0, [0, 0, -1, 0], None) == -EINVAL
            && settime(fd, 4, 0, 30_000_000) == -EINVAL
            && syscall(SYS_TIMERFD_GETTIME, [99, 0, 0, 0, 0, 0]) == -EBADF
            && syscall(SYS_TIMERFD_GETTIME, [fd as u64, 0, 0, 0, 0, 0])
                == -EFAULT,
        "FerrumOS: timerfd settime validation mismatch\n"
    );
    let mut pipe_fds = [0i32; 2];
    check!(
        sys(SYS_PIPE2, pipe_fds.as_mut_ptr() as u64, 0, 0) == 0,
        "FerrumOS: timerfd pipe setup failed\n"
    );
    check!(
        settime(i64::from(pipe_fds[0]), 0, 0, 30_000_000) == -EINVAL
            && gettime(i64::from(pipe_fds[0])).0 == -EINVAL
            && close(i64::from(pipe_fds[0]))
            && close(i64::from(pipe_fds[1])),
        "FerrumOS: timerfd pipe descriptor mismatch\n"
    );

    // Arm 30 ms: remaining time, poll, expiration read, and
    // a faulting read taking the expiration.
    check!(
        settime(fd, 0, 0, 30_000_000) == 0,
        "FerrumOS: timerfd arm failed\n"
    );
    let (n, cur) = gettime(fd);
    check!(
        n == 0 && cur[0] == 0 && cur[1] == 0 && cur[2] == 0
            && cur[3] > 0 && cur[3] <= 30_000_000,
        "FerrumOS: timerfd armed gettime mismatch\n"
    );
    check!(
        poll_ms(fd, POLLIN, 0) == (0, 0)
            && poll_ms(fd, POLLIN, 30) == (1, POLLIN),
        "FerrumOS: timerfd poll expiry mismatch\n"
    );
    check!(
        sys(SYS_READ, fd as u64, core::ptr::addr_of_mut!(value) as u64, 7)
            == -EINVAL
            && sys(SYS_READ, fd as u64, 0, 8) == -EFAULT
            && read_val(fd).0 == -EAGAIN,
        "FerrumOS: timerfd faulting read mismatch\n"
    );
    check!(
        settime(fd, 0, 0, 20_000_000) == 0
            && poll_ms(fd, POLLIN, 20) == (1, POLLIN),
        "FerrumOS: timerfd rearm failed\n"
    );
    let mut wide = [0u64; 2];
    check!(
        sys(SYS_READ, fd as u64, wide.as_mut_ptr() as u64, 16) == 8
            && wide[0] == 1,
        "FerrumOS: timerfd wide read mismatch\n"
    );
    serial_write("FerrumOS: timerfd create settime gettime OK\n");

    // Periodic abstime in the past: three expirations due,
    // the next one within one interval.
    let mut now = [0i64; 2];
    check!(
        sys(SYS_CLOCK_GETTIME, 1, now.as_mut_ptr() as u64, 0) == 0,
        "FerrumOS: timerfd clock failed\n"
    );
    let past_ns = now[0] * 1_000_000_000 + now[1] - 55_000_000;
    check!(
        settime_fields(
            fd,
            TFD_TIMER_ABSTIME,
            [0, 20_000_000, past_ns / 1_000_000_000, past_ns % 1_000_000_000],
            None,
        ) == 0
            && read_val(fd) == (8, 3),
        "FerrumOS: timerfd abstime periodic mismatch\n"
    );
    let (n, cur) = gettime(fd);
    check!(
        n == 0 && cur[1] == 20_000_000 && cur[2] == 0
            && cur[3] > 0 && cur[3] <= 20_000_000
            && poll_ms(fd, POLLIN, 0) == (0, 0),
        "FerrumOS: timerfd periodic gettime mismatch\n"
    );
    check!(
        settime(fd, 0, 0, 0) == 0
            && gettime(fd) == (0, [0, 0, 0, 0])
            && read_val(fd).0 == -EAGAIN,
        "FerrumOS: timerfd disarm mismatch\n"
    );

    // Periodic overrun and the old value.
    check!(
        settime(fd, 0, 20_000_000, 20_000_000) == 0
            && poll_ms(fd, POLLIN, 70) == (1, POLLIN)
            && read_val(fd) == (8, 3),
        "FerrumOS: timerfd periodic overrun mismatch\n"
    );
    let mut old = [0i64; 4];
    check!(
        settime_fields(fd, 0, [0, 0, 5, 0], Some(&mut old)) == 0
            && old[1] == 20_000_000
            && old[2] == 0
            && old[3] > 0
            && old[3] <= 20_000_000,
        "FerrumOS: timerfd old value mismatch\n"
    );
    let (n, cur) = gettime(fd);
    check!(
        n == 0 && cur[1] == 0
            && cur[2] * 1_000_000_000 + cur[3] > 4_900_000_000
            && cur[2] * 1_000_000_000 + cur[3] <= 5_000_000_000,
        "FerrumOS: timerfd five second gettime mismatch\n"
    );
    check!(
        settime(fd, 0, 0, 0) == 0,
        "FerrumOS: timerfd disarm after old failed\n"
    );

    // TFD_TIMER_CANCEL_ON_SET is accepted; realtime and
    // boottime clocks arm and expire on the tick clock.
    check!(
        settime(fd, TFD_TIMER_CANCEL_ON_SET, 0, 10_000_000) == 0
            && poll_ms(fd, POLLIN, 20) == (1, POLLIN)
            && read_val(fd) == (8, 1),
        "FerrumOS: timerfd cancel-on-set mismatch\n"
    );
    for clock in [0i64, 7] {
        let other = create(clock, O_NONBLOCK);
        check!(other >= 3, "FerrumOS: timerfd other clock create failed\n");
        check!(
            settime(other, 0, 0, 10_000_000) == 0
                && poll_ms(other, POLLIN, 20) == (1, POLLIN)
                && read_val(other) == (8, 1)
                && close(other),
            "FerrumOS: timerfd other clock expiry mismatch\n"
        );
    }

    // Huge values saturate; the interval caps at KTIME_MAX.
    check!(
        settime_fields(fd, 0, [0, 0, 1_000_000_000_000, 0], None) == 0,
        "FerrumOS: timerfd huge arm failed\n"
    );
    let (n, cur) = gettime(fd);
    check!(
        n == 0 && cur[2] > 9_000_000_000,
        "FerrumOS: timerfd huge gettime mismatch\n"
    );
    check!(
        settime_fields(fd, 0, [1_000_000_000_000, 0, 5, 0], None) == 0,
        "FerrumOS: timerfd huge interval arm failed\n"
    );
    let (n, cur) = gettime(fd);
    check!(
        n == 0 && cur[0] == 9_223_372_036 && cur[1] == 854_775_807
            && settime(fd, 0, 0, 0) == 0,
        "FerrumOS: timerfd interval cap mismatch\n"
    );

    // Dup shares the timer; F_SETFL toggles O_NONBLOCK.
    let dup_fd = sys(SYS_DUP, fd as u64, 0, 0);
    check!(dup_fd >= 3, "FerrumOS: timerfd dup failed\n");
    check!(
        settime(dup_fd, 0, 0, 10_000_000) == 0
            && poll_ms(fd, POLLIN, 20) == (1, POLLIN)
            && read_val(fd) == (8, 1)
            && close(dup_fd),
        "FerrumOS: timerfd dup sharing mismatch\n"
    );
    check!(
        sys(SYS_FCNTL, fd as u64, 4, 0) == 0
            && sys(SYS_FCNTL, fd as u64, 3, 0) == O_RDWR as i64
            && sys(SYS_FCNTL, fd as u64, 4, O_NONBLOCK) == 0
            && sys(SYS_FCNTL, fd as u64, 3, 0)
                == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: timerfd setfl mismatch\n"
    );

    // The timerfd limit: one open, seven more fit, the
    // next is -ENFILE.
    let mut many = [0i64; MAX_TIMERFDS - 1];
    let mut i = 0;
    while i < MAX_TIMERFDS - 1 {
        many[i] = create(1, O_NONBLOCK);
        check!(many[i] >= 3, "FerrumOS: timerfd limit create failed\n");
        i += 1;
    }
    check!(
        create(1, O_NONBLOCK) == -ENFILE,
        "FerrumOS: timerfd limit mismatch\n"
    );
    i = 0;
    while i < MAX_TIMERFDS - 1 {
        check!(close(many[i]), "FerrumOS: timerfd limit close failed\n");
        i += 1;
    }
    serial_write("FerrumOS: timerfd expiration periodic abstime OK\n");

    // Edge-triggered epoll: one edge while undrained, a
    // new edge for the next expiry after draining.
    let ep = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    check!(ep >= 3, "FerrumOS: timerfd epoll setup failed\n");
    let event = EpollEvent {
        events: EPOLLIN | EPOLLET,
        data: 42,
    };
    check!(
        syscall(
            SYS_EPOLL_CTL,
            [
                ep as u64,
                EPOLL_CTL_ADD,
                fd as u64,
                core::ptr::addr_of!(event) as u64,
                0,
                0,
            ],
        ) == 0,
        "FerrumOS: timerfd epoll add failed\n"
    );
    let mut out = [EpollEvent { events: 0, data: 0 }; 2];
    let wait = |ep: i64, timeout_ms: i64, out: &mut [EpollEvent; 2]| {
        syscall(
            SYS_EPOLL_WAIT,
            [
                ep as u64,
                out.as_mut_ptr() as u64,
                2,
                timeout_ms as u64,
                0,
                0,
            ],
        )
    };
    check!(
        wait(ep, 0, &mut out) == 0,
        "FerrumOS: timerfd epoll empty mismatch\n"
    );
    check!(
        settime(fd, 0, 30_000_000, 30_000_000) == 0
            && wait(ep, 100, &mut out) == 1
            && out[0].events == EPOLLIN
            && out[0].data == 42,
        "FerrumOS: timerfd epoll edge mismatch\n"
    );
    check!(
        wait(ep, 0, &mut out) == 0 && read_val(fd) == (8, 3),
        "FerrumOS: timerfd epoll undrained mismatch\n"
    );
    check!(
        wait(ep, 50, &mut out) == 1
            && settime(fd, 0, 0, 0) == 0
            && close(ep),
        "FerrumOS: timerfd epoll drained mismatch\n"
    );

    // Select reports readable, never writable; poll with
    // only POLLOUT asked reports nothing on an expired
    // timer.
    check!(
        settime(fd, 0, 0, 10_000_000) == 0,
        "FerrumOS: timerfd select arm failed\n"
    );
    let mut read_set = 1u64 << fd;
    let mut write_set = 1u64 << fd;
    let mut timeval = [0i64, 50_000];
    let ready = syscall(
        SYS_SELECT,
        [
            fd as u64 + 1,
            core::ptr::addr_of_mut!(read_set) as u64,
            core::ptr::addr_of_mut!(write_set) as u64,
            0,
            timeval.as_mut_ptr() as u64,
            0,
        ],
    );
    check!(
        ready == 1 && read_set == 1u64 << fd && write_set == 0
            && poll_ms(fd, POLLOUT, 0) == (0, 0)
            && read_val(fd) == (8, 1)
            && close(fd),
        "FerrumOS: timerfd select mismatch\n"
    );
    serial_write("FerrumOS: timerfd poll epoll OK\n");

    // The ring-3 program: blocking, child wakeup, untimed
    // waits, signals.
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(TIMERFD_CODE, b"timerfd", 0x4000, 8192)
        else {
            serial_write("FerrumOS: timerfd scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: timerfd program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        let open_epolls =
            state.epolls.iter().filter(|inst| inst.used).count();
        let open_eventfds =
            state.eventfds.iter().filter(|efd| efd.used).count();
        let open_timerfds =
            state.timerfds.iter().filter(|tfd| tfd.used).count();
        if next_pid != 5
            || live != 0
            || open_pipes != 0
            || open_descs != 0
            || open_epolls != 0
            || open_eventfds != 0
            || open_timerfds != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: timerfd process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: timerfd ring3 blocking OK\n");
        serial_write("FerrumOS: unit-030 verified\n");
        true
    }
}


/// Unit-031 signalfd program: a ring-3 program that checks
/// creation and mask-update validation in Linux's order,
/// descriptor shape, the old signalfd call sharing the
/// pending pool, lowest-first coalesced siginfo records
/// with exact fields, a faulting read taking the signal,
/// mask updates hiding and revealing a pending signal,
/// edge-triggered epoll (one edge per newly pending
/// signal, none for a coalesced re-send or a partial
/// drain), select readiness, ignored and caught signals
/// read while blocked, handler delivery once unblocked,
/// SIGCHLD exit/stop/continue/kill siginfo, fork
/// inheritance reading the child's own pending pool,
/// tkill/tgkill SI_TKILL, dup mask sharing, a blocking
/// read woken by a child, -EINTR and SA_RESTART, untimed
/// poll and epoll waits, a peer's mask update waking a
/// blocked read, and SIGPIPE siginfo. The same program
/// passes unchanged on host Linux. Each mismatch exits
/// with its own code (1-137, children 200-205). Its data
/// segment sits at 0x404000 with an 8 KiB BSS; the handler
/// flag lives there.
const SIGNALFD_CODE: &[u8] = &[
    0xf3, 0x0f, 0x1e, 0xfa, 0x41, 0x57, 0x45, 0x31, 0xdb, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x41, 0x56, 0x45, 0x31, 0xc9, 0xb8, 0x27, 0x00, 0x00,
    0x00, 0x41, 0x55, 0x45, 0x31, 0xed, 0x41, 0x54, 0x4c, 0x89, 0xef, 0x4c,
    0x89, 0xee, 0x4c, 0x89, 0xea, 0x55, 0x53, 0x48, 0x81, 0xec, 0xa0, 0x04,
    0x00, 0x00, 0x44, 0x89, 0x1d, 0xc7, 0x2f, 0x00, 0x00, 0x0f, 0x05, 0xbf,
    0x00, 0x0a, 0x01, 0x00, 0xbd, 0x21, 0x01, 0x00, 0x00, 0x49, 0x83, 0xce,
    0xff, 0x48, 0x89, 0x44, 0x24, 0x10, 0x48, 0xc7, 0x44, 0x24, 0x38, 0x00,
    0x0a, 0x01, 0x00, 0xe8, 0x0f, 0x20, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x07, 0x00, 0x00, 0x00, 0x41, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xf7, 0x4c, 0x89, 0xee, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe8,
    0x7b, 0x1f, 0x00, 0x00, 0x41, 0xbc, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x41, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf2, 0x74, 0x0a,
    0xbf, 0x02, 0x00, 0x00, 0x00, 0xe8, 0x51, 0x1f, 0x00, 0x00, 0x48, 0x8b,
    0x44, 0x24, 0x38, 0x41, 0xba, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0x84, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x48,
    0x8d, 0x84, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0x08,
    0x48, 0x89, 0xe8, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x03, 0x00, 0x00, 0x00, 0xe8, 0x11, 0x1f,
    0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x38, 0x48, 0x8b, 0x74, 0x24, 0x08,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0xc7, 0xc7,
    0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0x84, 0x24, 0xa0, 0x02, 0x00, 0x00,
    0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf7, 0x74, 0x0a, 0xbf,
    0x04, 0x00, 0x00, 0x00, 0xe8, 0xda, 0x1e, 0x00, 0x00, 0x48, 0x8b, 0x44,
    0x24, 0x38, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xbf, 0x63, 0x00, 0x00, 0x00, 0x48, 0x89, 0x84,
    0x24, 0xa0, 0x02, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xf7, 0x74, 0x0a, 0xbf, 0x05, 0x00, 0x00, 0x00, 0xe8, 0xa5, 0x1e,
    0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x4c, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xee,
    0x4c, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x74,
    0x0a, 0xbf, 0x06, 0x00, 0x00, 0x00, 0xe8, 0x78, 0x1e, 0x00, 0x00, 0x48,
    0x8b, 0x44, 0x24, 0x38, 0x48, 0x63, 0x7c, 0x24, 0x4c, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xc9, 0x4c,
    0x89, 0xe2, 0x48, 0x89, 0x84, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x48, 0x89,
    0xe8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x07, 0x00,
    0x00, 0x00, 0xe8, 0x40, 0x1e, 0x00, 0x00, 0x41, 0xbd, 0x03, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x63,
    0x7c, 0x24, 0x4c, 0x4c, 0x89, 0xe8, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x48, 0x63, 0x7c, 0x24, 0x50, 0x4c, 0x89, 0xe8, 0x0f, 0x05,
    0x48, 0x8b, 0x44, 0x24, 0x38, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x4c, 0x89,
    0xf7, 0x4c, 0x89, 0xe2, 0x41, 0xba, 0x00, 0x08, 0x08, 0x00, 0x48, 0x89,
    0x84, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48,
    0x89, 0x04, 0x24, 0x48, 0x83, 0xf8, 0x02, 0x7f, 0x0a, 0xbf, 0x08, 0x00,
    0x00, 0x00, 0xe8, 0xe0, 0x1d, 0x00, 0x00, 0xbd, 0x48, 0x00, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x48, 0xff, 0xc8, 0x74, 0x0a, 0xbf, 0x09, 0x00, 0x00, 0x00,
    0xe8, 0xb2, 0x1d, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xee,
    0x0f, 0x05, 0x48, 0x3d, 0x02, 0x08, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x0a,
    0x00, 0x00, 0x00, 0xe8, 0x8b, 0x1d, 0x00, 0x00, 0x41, 0xbc, 0x05, 0x00,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x48, 0x8d, 0xb4, 0x24, 0x10, 0x02, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x31,
    0xd2, 0x4c, 0x89, 0xe0, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0,
    0x74, 0x0a, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xe8, 0x57, 0x1d, 0x00, 0x00,
    0x81, 0xbc, 0x24, 0x28, 0x02, 0x00, 0x00, 0x80, 0x01, 0x00, 0x00, 0x74,
    0x0a, 0xbf, 0x0c, 0x00, 0x00, 0x00, 0xe8, 0x40, 0x1d, 0x00, 0x00, 0xbd,
    0x08, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xf2, 0x0f,
    0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x0d, 0x00,
    0x00, 0x00, 0xe8, 0x14, 0x1d, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x04, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0,
    0x74, 0x0a, 0xbf, 0x0e, 0x00, 0x00, 0x00, 0xe8, 0xeb, 0x1c, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xde, 0x4c, 0x89, 0xe2, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x0f, 0x00, 0x00, 0x00, 0xe8,
    0xc3, 0x1c, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x48, 0x00, 0x00, 0x00, 0xbe, 0x08,
    0x04, 0x00, 0x00, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf7,
    0x74, 0x0a, 0xbf, 0x10, 0x00, 0x00, 0x00, 0xe8, 0x97, 0x1c, 0x00, 0x00,
    0xbd, 0x80, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xc9, 0x48,
    0x89, 0xd8, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74,
    0x0a, 0xbf, 0x11, 0x00, 0x00, 0x00, 0xe8, 0x68, 0x1c, 0x00, 0x00, 0x48,
    0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x7f, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x12, 0x00,
    0x00, 0x00, 0xe8, 0x3c, 0x1c, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48,
    0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xea, 0x74, 0x0a, 0xbf, 0x13, 0x00, 0x00, 0x00, 0xe8, 0x12, 0x1c, 0x00,
    0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xde, 0x48, 0x89, 0xea, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x14, 0x00, 0x00, 0x00,
    0xe8, 0xea, 0x1b, 0x00, 0x00, 0xbb, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8b,
    0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x41, 0xbc, 0x80, 0x00,
    0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xd8, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a,
    0xbf, 0x15, 0x00, 0x00, 0x00, 0xe8, 0xb5, 0x1b, 0x00, 0x00, 0x31, 0xed,
    0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xee, 0x48, 0x89, 0xea, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf, 0x16, 0x00, 0x00, 0x00, 0xe8,
    0x8b, 0x1b, 0x00, 0x00, 0x48, 0x8d, 0x5c, 0x24, 0x32, 0x48, 0x8b, 0x3c,
    0x24, 0x31, 0xd2, 0xbe, 0x07, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd9, 0xe8,
    0x3b, 0x1b, 0x00, 0x00, 0x85, 0xc0, 0x75, 0x08, 0x66, 0x83, 0x7c, 0x24,
    0x32, 0x00, 0x74, 0x0a, 0xbf, 0x17, 0x00, 0x00, 0x00, 0xe8, 0x5d, 0x1b,
    0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0x40, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x1a, 0x01, 0x00, 0x00, 0x48, 0x83, 0xcf,
    0xff, 0xba, 0x08, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x40, 0x00,
    0x02, 0x00, 0x00, 0x0f, 0x05, 0x49, 0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02,
    0x7f, 0x0a, 0xbf, 0x18, 0x00, 0x00, 0x00, 0xe8, 0x23, 0x1b, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x48, 0x00,
    0x00, 0x00, 0xbe, 0x03, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xef, 0x48, 0x89,
    0xea, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x02, 0x74, 0x0a, 0xbf, 0x19, 0x00,
    0x00, 0x00, 0xe8, 0xf8, 0x1a, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00,
    0x00, 0x00, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x89, 0xc5,
    0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x1a, 0x00, 0x00, 0x00, 0xe8, 0xcc,
    0x1a, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x31, 0xd2, 0x48, 0x89, 0xd9,
    0xbe, 0x01, 0x00, 0x00, 0x00, 0xe8, 0x81, 0x1a, 0x00, 0x00, 0xff, 0xc8,
    0x75, 0x08, 0x66, 0x83, 0x7c, 0x24, 0x32, 0x01, 0x74, 0x0a, 0xbf, 0x1b,
    0x00, 0x00, 0x00, 0xe8, 0xa3, 0x1a, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24,
    0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xe8, 0x4c, 0x89, 0xef, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x3d, 0x80,
    0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00,
    0x0a, 0x74, 0x0a, 0xbf, 0x1c, 0x00, 0x00, 0x00, 0xe8, 0x6e, 0x1a, 0x00,
    0x00, 0x48, 0x8b, 0x3c, 0x24, 0x31, 0xd2, 0x48, 0x89, 0xd9, 0xbe, 0x01,
    0x00, 0x00, 0x00, 0xe8, 0x23, 0x1a, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x0a,
    0xbf, 0x1d, 0x00, 0x00, 0x00, 0xe8, 0x4d, 0x1a, 0x00, 0x00, 0x31, 0xd2,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x03, 0x00,
    0x00, 0x00, 0x4c, 0x89, 0xef, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xbd, 0x3e,
    0x00, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0xbe, 0x0c, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x48,
    0x8b, 0x7c, 0x24, 0x10, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x8b, 0x7c,
    0x24, 0x10, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x8b, 0x3c, 0x24, 0x48,
    0x89, 0xd9, 0xbe, 0x05, 0x00, 0x00, 0x00, 0xe8, 0xbf, 0x19, 0x00, 0x00,
    0x89, 0xc3, 0x83, 0xf8, 0x01, 0x75, 0x08, 0x66, 0x83, 0x7c, 0x24, 0x32,
    0x01, 0x74, 0x0a, 0xbf, 0x1e, 0x00, 0x00, 0x00, 0xe8, 0xde, 0x19, 0x00,
    0x00, 0x31, 0xc0, 0xc6, 0x84, 0x04, 0xa0, 0x02, 0x00, 0x00, 0x5a, 0x48,
    0xff, 0xc0, 0x48, 0x3d, 0x00, 0x02, 0x00, 0x00, 0x75, 0xed, 0x48, 0x8b,
    0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x31, 0xc0, 0xba, 0x00, 0x01, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x3d, 0x00, 0x01, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x1f, 0x00,
    0x00, 0x00, 0xe8, 0x9c, 0x19, 0x00, 0x00, 0x48, 0x83, 0xbc, 0x24, 0xa0,
    0x02, 0x00, 0x00, 0x0a, 0x75, 0x44, 0x83, 0xbc, 0x24, 0xa8, 0x02, 0x00,
    0x00, 0x00, 0x75, 0x3a, 0x8b, 0x44, 0x24, 0x10, 0x39, 0x84, 0x24, 0xac,
    0x02, 0x00, 0x00, 0x75, 0x2d, 0x8b, 0x94, 0x24, 0xc8, 0x02, 0x00, 0x00,
    0x0b, 0x94, 0x24, 0xb8, 0x02, 0x00, 0x00, 0x48, 0x8b, 0x84, 0x24, 0xb0,
    0x02, 0x00, 0x00, 0x75, 0x15, 0x48, 0x0b, 0x84, 0x24, 0xd0, 0x02, 0x00,
    0x00, 0x48, 0x0b, 0x84, 0x24, 0xe8, 0x02, 0x00, 0x00, 0x49, 0x89, 0xc7,
    0x74, 0x0a, 0xbf, 0x20, 0x00, 0x00, 0x00, 0xe8, 0x43, 0x19, 0x00, 0x00,
    0x31, 0xc0, 0x48, 0x8d, 0x8c, 0x24, 0xf4, 0x02, 0x00, 0x00, 0x31, 0xd2,
    0x80, 0x3c, 0x01, 0x00, 0x0f, 0x45, 0xda, 0x48, 0xff, 0xc0, 0x48, 0x83,
    0xf8, 0x2c, 0x75, 0xf0, 0x85, 0xdb, 0x74, 0x17, 0x83, 0xbc, 0x24, 0x20,
    0x03, 0x00, 0x00, 0x0c, 0x75, 0x0d, 0x8b, 0x44, 0x24, 0x10, 0x3b, 0x84,
    0x24, 0x2c, 0x03, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x21, 0x00, 0x00, 0x00,
    0xe8, 0x02, 0x19, 0x00, 0x00, 0x31, 0xdb, 0x41, 0xbc, 0x80, 0x00, 0x00,
    0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x48, 0x8b, 0x74, 0x24,
    0x08, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x4c, 0x89,
    0xe2, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x22, 0x00,
    0x00, 0x00, 0xe8, 0xd0, 0x18, 0x00, 0x00, 0xbd, 0x3e, 0x00, 0x00, 0x00,
    0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x41,
    0xbd, 0x0a, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48,
    0x89, 0xda, 0x4c, 0x89, 0xee, 0x0f, 0x05, 0x48, 0x8b, 0x3c, 0x24, 0x48,
    0x89, 0xd8, 0x48, 0x89, 0xde, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xf2, 0x74, 0x0a, 0xbf, 0x23, 0x00, 0x00, 0x00, 0xe8, 0x8d, 0x18,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x24, 0x00, 0x00, 0x00,
    0xe8, 0x66, 0x18, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89,
    0xee, 0x48, 0x89, 0xda, 0x0f, 0x05, 0xbe, 0x0c, 0x00, 0x00, 0x00, 0x48,
    0x8b, 0x7c, 0x24, 0x10, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0xba, 0x81, 0x00,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x48,
    0x89, 0xd8, 0x0f, 0x05, 0x48, 0x89, 0xc2, 0x48, 0x3d, 0x80, 0x00, 0x00,
    0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x74,
    0x0a, 0xbf, 0x25, 0x00, 0x00, 0x00, 0xe8, 0x0c, 0x18, 0x00, 0x00, 0x48,
    0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x3d,
    0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00,
    0x00, 0x0c, 0x74, 0x0a, 0xbf, 0x26, 0x00, 0x00, 0x00, 0xe8, 0xd9, 0x17,
    0x00, 0x00, 0xbb, 0x21, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x4c, 0x8d, 0xac, 0x24, 0x90, 0x01, 0x00,
    0x00, 0x41, 0xbc, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xd8, 0x48, 0xc7, 0x84, 0x24, 0x90, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00,
    0x00, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x39, 0x04,
    0x24, 0x74, 0x0a, 0xbf, 0x27, 0x00, 0x00, 0x00, 0xe8, 0x92, 0x17, 0x00,
    0x00, 0x31, 0xed, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe, 0x0a,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x4c, 0x8d, 0x74, 0x24,
    0x32, 0x48, 0x8b, 0x3c, 0x24, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x4c, 0x89,
    0xf1, 0xe8, 0x25, 0x17, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x28,
    0x00, 0x00, 0x00, 0xe8, 0x4f, 0x17, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a, 0xbf, 0x29, 0x00, 0x00, 0x00, 0xe8,
    0x23, 0x17, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8d, 0x74, 0x24,
    0x38, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x07,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea,
    0x74, 0x0a, 0xbf, 0x2a, 0x00, 0x00, 0x00, 0xe8, 0xf7, 0x16, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xee, 0x4c, 0x89, 0xe2, 0x0f, 0x05,
    0x48, 0x83, 0xf8, 0xf2, 0x74, 0x0a, 0xbf, 0x2b, 0x00, 0x00, 0x00, 0xe8,
    0xcf, 0x16, 0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x38, 0x48, 0x8b, 0x3c,
    0x24, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x41, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xee, 0x48, 0x89, 0x84, 0x24, 0x90, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xea, 0x74, 0x0a, 0xbf,
    0x2c, 0x00, 0x00, 0x00, 0xe8, 0x9a, 0x16, 0x00, 0x00, 0x48, 0x8b, 0x44,
    0x24, 0x38, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0x84, 0x24, 0x90, 0x01, 0x00, 0x00, 0x48,
    0x89, 0xd8, 0x0f, 0x05, 0x48, 0x39, 0x04, 0x24, 0x74, 0x0a, 0xbf, 0x2d,
    0x00, 0x00, 0x00, 0xe8, 0x6b, 0x16, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x48, 0x00,
    0x00, 0x00, 0xbe, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0x0f, 0x05,
    0x48, 0x3d, 0x02, 0x08, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x2e, 0x00, 0x00,
    0x00, 0xe8, 0x3d, 0x16, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x31, 0xd2,
    0x4c, 0x89, 0xf1, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xe8, 0xf2, 0x15, 0x00,
    0x00, 0xff, 0xc8, 0x75, 0x08, 0x66, 0x83, 0x7c, 0x24, 0x32, 0x01, 0x74,
    0x0a, 0xbf, 0x2f, 0x00, 0x00, 0x00, 0xe8, 0x14, 0x16, 0x00, 0x00, 0x31,
    0xed, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75,
    0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x74, 0x0a, 0xbf,
    0x30, 0x00, 0x00, 0x00, 0xe8, 0xda, 0x15, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x23, 0x01, 0x00, 0x00, 0x48,
    0x89, 0xef, 0x48, 0x89, 0xee, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89,
    0xc3, 0x48, 0x83, 0xf8, 0x02, 0x7f, 0x0a, 0xbf, 0x31, 0x00, 0x00, 0x00,
    0xe8, 0xae, 0x15, 0x00, 0x00, 0x48, 0x8d, 0x44, 0x24, 0x5c, 0x48, 0x8b,
    0x14, 0x24, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0x44, 0x24,
    0x28, 0x49, 0x89, 0xc2, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0xc7, 0x44, 0x24, 0x5c, 0x01, 0x00, 0x00, 0x80, 0xb8, 0xe9, 0x00, 0x00,
    0x00, 0x48, 0xc7, 0x44, 0x24, 0x60, 0x34, 0x12, 0x00, 0x00, 0x0f, 0x05,
    0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x32, 0x00, 0x00, 0x00, 0xe8, 0x68,
    0x15, 0x00, 0x00, 0x48, 0x8d, 0x44, 0x24, 0x78, 0xbd, 0xe8, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x41, 0xbc, 0x02, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0x20, 0x45, 0x31, 0xc9, 0x48, 0x8b, 0x74,
    0x24, 0x20, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x89,
    0xc2, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x33, 0x00, 0x00, 0x00, 0xe8,
    0x2b, 0x15, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe,
    0x0a, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8b, 0x74, 0x24, 0x20, 0x48,
    0x89, 0xe8, 0x48, 0x89, 0xdf, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0xff,
    0xc8, 0x75, 0x12, 0x83, 0x7c, 0x24, 0x78, 0x01, 0x75, 0x0b, 0x48, 0x81,
    0x7c, 0x24, 0x7c, 0x34, 0x12, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x34, 0x00,
    0x00, 0x00, 0xe8, 0xe0, 0x14, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x20,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8,
    0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x35, 0x00, 0x00, 0x00,
    0xe8, 0xbe, 0x14, 0x00, 0x00, 0x41, 0xbe, 0x3e, 0x00, 0x00, 0x00, 0x48,
    0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf0, 0x0f,
    0x05, 0xbd, 0xe8, 0x00, 0x00, 0x00, 0x41, 0xbd, 0x02, 0x00, 0x00, 0x00,
    0x48, 0x8b, 0x74, 0x24, 0x20, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xe8, 0x4c,
    0x89, 0xea, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x74, 0x0a,
    0xbf, 0x36, 0x00, 0x00, 0x00, 0xe8, 0x71, 0x14, 0x00, 0x00, 0x48, 0x8b,
    0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xbe, 0x0c, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf0, 0x4c, 0x89, 0xe2, 0x0f,
    0x05, 0x48, 0x8b, 0x74, 0x24, 0x20, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xdf,
    0x4c, 0x89, 0xea, 0x0f, 0x05, 0x48, 0xff, 0xc8, 0x74, 0x0a, 0xbf, 0x37,
    0x00, 0x00, 0x00, 0xe8, 0x37, 0x14, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe0, 0x0f, 0x05,
    0x49, 0x89, 0xc4, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83,
    0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x74, 0x0a, 0xbf, 0x38, 0x00,
    0x00, 0x00, 0xe8, 0xfc, 0x13, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x20,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8,
    0x48, 0x89, 0xdf, 0x4c, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74,
    0x0a, 0xbf, 0x39, 0x00, 0x00, 0x00, 0xe8, 0xd4, 0x13, 0x00, 0x00, 0x48,
    0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x3d,
    0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00,
    0x00, 0x0c, 0x74, 0x0a, 0xbf, 0x3a, 0x00, 0x00, 0x00, 0xe8, 0xa1, 0x13,
    0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x20, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xdf, 0x4c, 0x89,
    0xea, 0x0f, 0x05, 0x48, 0x89, 0xc6, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf,
    0x3b, 0x00, 0x00, 0x00, 0xe8, 0x76, 0x13, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xf2, 0x0f, 0x05, 0x45, 0x31, 0xc9, 0x45, 0x31, 0xd2, 0x4c, 0x8d,
    0xa4, 0x24, 0x10, 0x01, 0x00, 0x00, 0x4e, 0x89, 0x8c, 0x3c, 0x10, 0x01,
    0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x90, 0x00, 0x00, 0x00, 0x4e, 0x89,
    0x94, 0x3c, 0x90, 0x00, 0x00, 0x00, 0x49, 0x83, 0xc7, 0x08, 0x49, 0x81,
    0xff, 0x80, 0x00, 0x00, 0x00, 0x75, 0xcd, 0x48, 0x8b, 0x04, 0x24, 0x8a,
    0x0c, 0x24, 0xbb, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x4c, 0x8d,
    0x6c, 0x24, 0x68, 0x4c, 0x89, 0x44, 0x24, 0x68, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc9, 0x48, 0xd3, 0xe3, 0x4c, 0x8d, 0x70, 0x01, 0x4c, 0x89, 0x44,
    0x24, 0x70, 0x48, 0x89, 0xee, 0x4d, 0x89, 0xe8, 0xb8, 0x17, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xf7, 0x4c, 0x89, 0xe2, 0x48, 0x89, 0x9c, 0x24, 0x10,
    0x01, 0x00, 0x00, 0x48, 0x89, 0x9c, 0x24, 0x90, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x89, 0xc2, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x3c, 0x00,
    0x00, 0x00, 0xe8, 0xd0, 0x12, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0x0c, 0x00,
    0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x31, 0xff, 0x48,
    0x89, 0x9c, 0x24, 0x10, 0x01, 0x00, 0x00, 0x4d, 0x89, 0xe8, 0x48, 0x89,
    0xee, 0x48, 0x89, 0x7c, 0x24, 0x70, 0xb8, 0x17, 0x00, 0x00, 0x00, 0x4c,
    0x89, 0xe2, 0x48, 0x89, 0x7c, 0x24, 0x68, 0x4c, 0x89, 0xf7, 0x48, 0x89,
    0x9c, 0x24, 0x90, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xff, 0xc8, 0x75,
    0x24, 0x48, 0x8b, 0x84, 0x24, 0x90, 0x00, 0x00, 0x00, 0x8b, 0x0c, 0x24,
    0x48, 0x0f, 0xa3, 0xc8, 0x73, 0x13, 0x48, 0x8b, 0x9c, 0x24, 0x10, 0x01,
    0x00, 0x00, 0x8a, 0x0c, 0x24, 0x48, 0xd3, 0xeb, 0x83, 0xe3, 0x01, 0x74,
    0x0a, 0xbf, 0x3d, 0x00, 0x00, 0x00, 0xe8, 0x54, 0x12, 0x00, 0x00, 0x48,
    0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xfa, 0x0f,
    0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24,
    0xa0, 0x02, 0x00, 0x00, 0x0c, 0x74, 0x0a, 0xbf, 0x3e, 0x00, 0x00, 0x00,
    0xe8, 0x1e, 0x12, 0x00, 0x00, 0x31, 0xd2, 0xbe, 0x01, 0x00, 0x00, 0x00,
    0xbf, 0x0a, 0x00, 0x00, 0x00, 0xbd, 0x0a, 0x00, 0x00, 0x00, 0xe8, 0x1d,
    0x12, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xee, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b,
    0x74, 0x24, 0x08, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xfa, 0x0f, 0x05, 0x48,
    0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02,
    0x00, 0x00, 0x0a, 0x74, 0x0a, 0xbf, 0x3f, 0x00, 0x00, 0x00, 0xe8, 0xc0,
    0x11, 0x00, 0x00, 0x31, 0xd2, 0x31, 0xf6, 0xbf, 0x0a, 0x00, 0x00, 0x00,
    0xe8, 0xc7, 0x11, 0x00, 0x00, 0x31, 0xd2, 0xbf, 0x0a, 0x00, 0x00, 0x00,
    0x48, 0x8d, 0x35, 0x50, 0x11, 0x00, 0x00, 0xe8, 0xb4, 0x11, 0x00, 0x00,
    0x31, 0xf6, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2, 0x89, 0x35,
    0x8c, 0x21, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xee, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x8b,
    0x05, 0x73, 0x21, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x40, 0x00,
    0x00, 0x00, 0xe8, 0x68, 0x11, 0x00, 0x00, 0x31, 0xdb, 0x48, 0x8b, 0x3c,
    0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd8, 0x0f,
    0x05, 0x48, 0x89, 0xc5, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x14,
    0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x75, 0x0a, 0x8b, 0x05,
    0x2c, 0x21, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x41, 0x00, 0x00,
    0x00, 0xe8, 0x21, 0x11, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xbf,
    0x00, 0x02, 0x00, 0x00, 0xe8, 0x7a, 0x11, 0x00, 0x00, 0x48, 0x8b, 0x7c,
    0x24, 0x10, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8,
    0x3e, 0x00, 0x00, 0x00, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x8b, 0x05, 0xec, 0x20, 0x00, 0x00, 0x83, 0xf8, 0x0a, 0x74,
    0x0a, 0xbf, 0x42, 0x00, 0x00, 0x00, 0xe8, 0xe0, 0x10, 0x00, 0x00, 0x4c,
    0x8d, 0x6c, 0x24, 0x32, 0x48, 0x8b, 0x3c, 0x24, 0x31, 0xd2, 0xbe, 0x01,
    0x00, 0x00, 0x00, 0x4c, 0x89, 0xe9, 0xe8, 0x90, 0x10, 0x00, 0x00, 0x85,
    0xc0, 0x74, 0x0a, 0xbf, 0x43, 0x00, 0x00, 0x00, 0xe8, 0xba, 0x10, 0x00,
    0x00, 0x31, 0xf6, 0xbf, 0x00, 0x02, 0x00, 0x00, 0xe8, 0x16, 0x11, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x39,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x0f, 0x84, 0x88, 0xf9,
    0xff, 0xff, 0x7f, 0x0a, 0xbf, 0x44, 0x00, 0x00, 0x00, 0xe8, 0x7d, 0x10,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x83, 0xca, 0xff, 0x4c, 0x89,
    0xe9, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xe8, 0x30, 0x10, 0x00, 0x00, 0xff,
    0xc8, 0x75, 0x08, 0x66, 0x83, 0x7c, 0x24, 0x32, 0x01, 0x74, 0x0a, 0xbf,
    0x45, 0x00, 0x00, 0x00, 0xe8, 0x52, 0x10, 0x00, 0x00, 0x48, 0x8b, 0x3c,
    0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48,
    0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x28, 0x83, 0xbc, 0x24, 0xa0, 0x02,
    0x00, 0x00, 0x11, 0x75, 0x1e, 0x83, 0xbc, 0x24, 0xa8, 0x02, 0x00, 0x00,
    0x01, 0x75, 0x14, 0x44, 0x39, 0xa4, 0x24, 0xac, 0x02, 0x00, 0x00, 0x75,
    0x0a, 0x83, 0xbc, 0x24, 0xc8, 0x02, 0x00, 0x00, 0x2a, 0x74, 0x0a, 0xbf,
    0x46, 0x00, 0x00, 0x00, 0xe8, 0xfe, 0x0f, 0x00, 0x00, 0x48, 0x8d, 0x44,
    0x24, 0x34, 0x31, 0xc9, 0xbd, 0x3d, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0x48, 0x89, 0x44, 0x24, 0x18, 0x45, 0x31, 0xc0, 0x48, 0x8b, 0x74, 0x24,
    0x18, 0x45, 0x31, 0xc9, 0x89, 0x4c, 0x24, 0x34, 0x31, 0xd2, 0x48, 0x89,
    0xe8, 0x4c, 0x89, 0xe7, 0x0f, 0x05, 0x49, 0x39, 0xc4, 0x75, 0x0a, 0x81,
    0x7c, 0x24, 0x34, 0x00, 0x2a, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x47, 0x00,
    0x00, 0x00, 0xe8, 0xb8, 0x0f, 0x00, 0x00, 0x41, 0xbc, 0x3e, 0x00, 0x00,
    0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x41, 0xbe,
    0x0c, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x4c, 0x89, 0xe0,
    0x4c, 0x89, 0xf6, 0x0f, 0x05, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x48, 0x89, 0xc3,
    0x4c, 0x8d, 0xac, 0x24, 0x90, 0x01, 0x00, 0x00, 0x0f, 0x85, 0x94, 0x00,
    0x00, 0x00, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89,
    0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x41, 0xbf, 0x80, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xc5, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x89, 0xd8, 0x4c, 0x89,
    0xee, 0x4c, 0x89, 0xfa, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xf5, 0x74, 0x0a,
    0xbf, 0xc8, 0x00, 0x00, 0x00, 0xe8, 0x3d, 0x0f, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89,
    0xef, 0x4c, 0x89, 0xf6, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x8b, 0x3c,
    0x24, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xfa, 0x0f, 0x05,
    0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0xc9, 0x00, 0x00,
    0x00, 0xe8, 0x05, 0x0f, 0x00, 0x00, 0x83, 0xbc, 0x24, 0x90, 0x01, 0x00,
    0x00, 0x0c, 0x75, 0x09, 0x39, 0xac, 0x24, 0x9c, 0x01, 0x00, 0x00, 0x74,
    0x0a, 0xbf, 0xca, 0x00, 0x00, 0x00, 0xe8, 0xe8, 0x0e, 0x00, 0x00, 0x31,
    0xff, 0xe8, 0xe1, 0x0e, 0x00, 0x00, 0x7f, 0x0a, 0xbf, 0x48, 0x00, 0x00,
    0x00, 0xe8, 0xd5, 0x0e, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x18, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48,
    0x89, 0xdf, 0x0f, 0x05, 0x48, 0x39, 0xc3, 0x75, 0x07, 0x83, 0x7c, 0x24,
    0x34, 0x00, 0x74, 0x0a, 0xbf, 0x49, 0x00, 0x00, 0x00, 0xe8, 0xa9, 0x0e,
    0x00, 0x00, 0x31, 0xed, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24,
    0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x00,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0x01,
    0x00, 0x00, 0x75, 0x3e, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0c,
    0x75, 0x34, 0x8b, 0x44, 0x24, 0x10, 0x3b, 0x84, 0x24, 0xac, 0x02, 0x00,
    0x00, 0x75, 0x27, 0x83, 0xbc, 0x24, 0x20, 0x03, 0x00, 0x00, 0x11, 0x75,
    0x1d, 0x83, 0xbc, 0x24, 0x28, 0x03, 0x00, 0x00, 0x01, 0x75, 0x13, 0x39,
    0x9c, 0x24, 0x2c, 0x03, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0x48,
    0x03, 0x00, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x4a, 0x00, 0x00, 0x00, 0xe8,
    0x3b, 0x0e, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xc8, 0x00, 0x00, 0x00, 0xbe,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x85, 0xc0,
    0x74, 0x0a, 0xbf, 0x4b, 0x00, 0x00, 0x00, 0xe8, 0x0f, 0x0e, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x21, 0x83, 0xbc, 0x24,
    0xa0, 0x02, 0x00, 0x00, 0x0a, 0x75, 0x17, 0x83, 0xbc, 0x24, 0xa8, 0x02,
    0x00, 0x00, 0xfa, 0x75, 0x0d, 0x8b, 0x44, 0x24, 0x10, 0x3b, 0x84, 0x24,
    0xac, 0x02, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x4c, 0x00, 0x00, 0x00, 0xe8,
    0xc3, 0x0d, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xea, 0x00, 0x00, 0x00, 0xba,
    0x0c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xfe, 0x0f, 0x05, 0x48, 0x89, 0xc5,
    0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x4d, 0x00, 0x00, 0x00, 0xe8, 0x94,
    0x0d, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x14,
    0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0c, 0x75, 0x0a, 0x83, 0xbc,
    0x24, 0xa8, 0x02, 0x00, 0x00, 0xfa, 0x74, 0x0a, 0xbf, 0x4e, 0x00, 0x00,
    0x00, 0xe8, 0x55, 0x0d, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x20, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xee, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48,
    0x83, 0xf8, 0x02, 0x7f, 0x0a, 0xbf, 0x4f, 0x00, 0x00, 0x00, 0xe8, 0x28,
    0x0d, 0x00, 0x00, 0x41, 0xbc, 0x21, 0x01, 0x00, 0x00, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x41, 0xbe, 0x08, 0x00, 0x00, 0x00,
    0x4c, 0x89, 0xe0, 0x48, 0x89, 0xdf, 0x4c, 0x89, 0xee, 0x48, 0xc7, 0x84,
    0x24, 0x90, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x4c, 0x89, 0xf2,
    0x0f, 0x05, 0x48, 0x39, 0xc3, 0x74, 0x0a, 0xbf, 0x50, 0x00, 0x00, 0x00,
    0xe8, 0xea, 0x0c, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00,
    0xbe, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x8b,
    0x3c, 0x24, 0x31, 0xd2, 0x48, 0x8d, 0x4c, 0x24, 0x32, 0xbe, 0x01, 0x00,
    0x00, 0x00, 0xe8, 0x80, 0x0c, 0x00, 0x00, 0x85, 0xc0, 0x74, 0x0a, 0xbf,
    0x51, 0x00, 0x00, 0x00, 0xe8, 0xaa, 0x0c, 0x00, 0x00, 0x48, 0x8b, 0x44,
    0x24, 0x38, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xf2, 0x48, 0x89, 0x84,
    0x24, 0x90, 0x01, 0x00, 0x00, 0x4c, 0x89, 0xe0, 0x0f, 0x05, 0x48, 0x39,
    0x04, 0x24, 0x74, 0x0a, 0xbf, 0x52, 0x00, 0x00, 0x00, 0xe8, 0x75, 0x0c,
    0x00, 0x00, 0x31, 0xed, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xe8, 0x48, 0x89, 0xdf, 0x0f, 0x05, 0x49, 0x89, 0xc5, 0x48, 0x3d,
    0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00,
    0x00, 0x0a, 0x74, 0x0a, 0xbf, 0x53, 0x00, 0x00, 0x00, 0xe8, 0x39, 0x0c,
    0x00, 0x00, 0x41, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xee, 0x48,
    0x89, 0xea, 0x0f, 0x05, 0xbb, 0x21, 0x01, 0x00, 0x00, 0x48, 0x83, 0xcf,
    0xff, 0x48, 0xc7, 0x84, 0x24, 0x90, 0x01, 0x00, 0x00, 0x00, 0x0a, 0x00,
    0x00, 0x48, 0x8d, 0xb4, 0x24, 0x90, 0x01, 0x00, 0x00, 0xba, 0x08, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x49, 0x89, 0xc7, 0x48, 0x83,
    0xf8, 0x02, 0x7f, 0x0a, 0xbf, 0x54, 0x00, 0x00, 0x00, 0xe8, 0xe5, 0x0b,
    0x00, 0x00, 0x41, 0xba, 0x00, 0x08, 0x08, 0x00, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x48, 0x89, 0xd8, 0x48, 0xc7, 0x84, 0x24, 0x90, 0x01, 0x00,
    0x00, 0x00, 0x0a, 0x00, 0x00, 0x4c, 0x89, 0xff, 0x0f, 0x05, 0x49, 0x39,
    0xc7, 0x74, 0x0a, 0xbf, 0x55, 0x00, 0x00, 0x00, 0xe8, 0xb6, 0x0b, 0x00,
    0x00, 0xbb, 0x48, 0x00, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xe6, 0x48, 0x89, 0xea,
    0x0f, 0x05, 0x48, 0x83, 0xf8, 0x02, 0x74, 0x0a, 0xbf, 0x56, 0x00, 0x00,
    0x00, 0xe8, 0x8d, 0x0b, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xd8, 0x0f,
    0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x75, 0xdb, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda, 0x0f,
    0x05, 0x48, 0x89, 0xc5, 0x48, 0x85, 0xc0, 0x75, 0x26, 0xb8, 0x6e, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xee, 0x48, 0x89, 0xea, 0x0f,
    0x05, 0xbe, 0x0c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc7, 0xb8, 0x3e, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x31, 0xff, 0xe8, 0x34, 0x0b, 0x00, 0x00, 0x7f,
    0x0a, 0xbf, 0x57, 0x00, 0x00, 0x00, 0xe8, 0x28, 0x0b, 0x00, 0x00, 0x48,
    0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xff, 0x4c, 0x89, 0xea, 0x0f, 0x05,
    0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x1d, 0x83, 0xbc, 0x24, 0xa0,
    0x02, 0x00, 0x00, 0x0c, 0x75, 0x13, 0x39, 0xac, 0x24, 0xac, 0x02, 0x00,
    0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xa8, 0x02, 0x00, 0x00, 0x00, 0x74,
    0x0a, 0xbf, 0x58, 0x00, 0x00, 0x00, 0xe8, 0xe0, 0x0a, 0x00, 0x00, 0x31,
    0xdb, 0x48, 0x8b, 0x74, 0x24, 0x18, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48,
    0x89, 0xda, 0x0f, 0x05, 0x48, 0x39, 0xc5, 0x75, 0x07, 0x83, 0x7c, 0x24,
    0x34, 0x00, 0x74, 0x0a, 0xbf, 0x59, 0x00, 0x00, 0x00, 0xe8, 0xad, 0x0a,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x89, 0xee, 0xba, 0x5a, 0x00,
    0x00, 0x00, 0xe8, 0x35, 0x0b, 0x00, 0x00, 0x31, 0xd2, 0xbf, 0x17, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x35, 0x3a, 0x0a, 0x00, 0x00, 0xe8, 0x9e, 0x0a,
    0x00, 0x00, 0x31, 0xd2, 0x48, 0x8d, 0x7c, 0x24, 0x54, 0x45, 0x31, 0xd2,
    0x89, 0x15, 0x76, 0x1a, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0x48, 0x89, 0xde, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x48, 0x89, 0xda, 0x0f,
    0x05, 0x48, 0x89, 0xc5, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x5c, 0x00,
    0x00, 0x00, 0xe8, 0x54, 0x0a, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef,
    0x48, 0x89, 0xee, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48,
    0x85, 0xc0, 0x75, 0x78, 0xb8, 0x6e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf,
    0x48, 0x89, 0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x89, 0xc5, 0x48,
    0x63, 0x7c, 0x24, 0x58, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x41,
    0xbc, 0x3e, 0x00, 0x00, 0x00, 0xbe, 0x17, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x4c, 0x89, 0xe0, 0x0f, 0x05, 0xba, 0x01, 0x00, 0x00, 0x00, 0x48,
    0x63, 0x7c, 0x24, 0x54, 0x48, 0x8d, 0xb4, 0x24, 0x90, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0xff, 0xc8, 0x74, 0x0a, 0xbf, 0xcd,
    0x00, 0x00, 0x00, 0xe8, 0xdb, 0x09, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x4c, 0x89,
    0xe0, 0x48, 0x89, 0xef, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x31, 0xff, 0xe8,
    0xbb, 0x09, 0x00, 0x00, 0x0f, 0x8e, 0x57, 0xff, 0xff, 0xff, 0x48, 0x63,
    0x7c, 0x24, 0x54, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x03, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xba, 0x80, 0x00, 0x00, 0x00,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xff, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xfc, 0x75, 0x0b, 0x8b, 0x05, 0x7f, 0x19, 0x00,
    0x00, 0x83, 0xf8, 0x17, 0x74, 0x0a, 0xbf, 0x5d, 0x00, 0x00, 0x00, 0xe8,
    0x73, 0x09, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xc6, 0x44, 0x24,
    0x30, 0x78, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x48, 0x63, 0x7c, 0x24,
    0x58, 0x48, 0x8d, 0x74, 0x24, 0x30, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xc2,
    0x0f, 0x05, 0x48, 0xff, 0xc8, 0x75, 0xcf, 0x31, 0xed, 0x48, 0x63, 0x7c,
    0x24, 0x58, 0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xee, 0x48, 0x89,
    0xea, 0x0f, 0x05, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24,
    0x08, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xff, 0x0f, 0x05, 0x49, 0x89, 0xc4,
    0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x13, 0x83, 0xbc, 0x24, 0xa0,
    0x02, 0x00, 0x00, 0x0a, 0x75, 0x09, 0x39, 0x9c, 0x24, 0xac, 0x02, 0x00,
    0x00, 0x74, 0x0a, 0xbf, 0x5e, 0x00, 0x00, 0x00, 0xe8, 0xfe, 0x08, 0x00,
    0x00, 0x48, 0x8b, 0x74, 0x24, 0x18, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48,
    0x89, 0xea, 0x0f, 0x05, 0x48, 0x39, 0xc3, 0x75, 0x07, 0x83, 0x7c, 0x24,
    0x34, 0x00, 0x74, 0x0a, 0xbf, 0x5f, 0x00, 0x00, 0x00, 0xe8, 0xcd, 0x08,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x89, 0xde, 0xba, 0x60, 0x00,
    0x00, 0x00, 0xe8, 0x55, 0x09, 0x00, 0x00, 0xba, 0x00, 0x00, 0x00, 0x10,
    0xbf, 0x17, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x35, 0x57, 0x08, 0x00, 0x00,
    0xe8, 0xbb, 0x08, 0x00, 0x00, 0x31, 0xc0, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x89, 0x05, 0x95, 0x18, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x48, 0x89,
    0xef, 0x48, 0x89, 0xee, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xea,
    0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x75, 0x33, 0xb8, 0x6e,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0xbd, 0x3e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc7, 0xbe, 0x17,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0xbe, 0x0c, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x31, 0xff, 0xe8, 0x4a, 0x08, 0x00,
    0x00, 0x7f, 0x0a, 0xbf, 0x62, 0x00, 0x00, 0x00, 0xe8, 0x3e, 0x08, 0x00,
    0x00, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xff, 0x4c, 0x89, 0xe2,
    0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x15, 0x83, 0xbc,
    0x24, 0xa0, 0x02, 0x00, 0x00, 0x0c, 0x75, 0x0b, 0x8b, 0x05, 0x0a, 0x18,
    0x00, 0x00, 0x83, 0xf8, 0x17, 0x74, 0x0a, 0xbf, 0x63, 0x00, 0x00, 0x00,
    0xe8, 0xfe, 0x07, 0x00, 0x00, 0x41, 0xbc, 0x3d, 0x00, 0x00, 0x00, 0x31,
    0xed, 0x48, 0x8b, 0x74, 0x24, 0x18, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0,
    0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe0, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xea,
    0x0f, 0x05, 0x48, 0x39, 0xc3, 0x75, 0x07, 0x83, 0x7c, 0x24, 0x34, 0x00,
    0x74, 0x0a, 0xbf, 0x64, 0x00, 0x00, 0x00, 0xe8, 0xc7, 0x07, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x48, 0x89, 0xde, 0xba, 0x65, 0x00, 0x00, 0x00,
    0xe8, 0x4f, 0x08, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89,
    0xee, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0,
    0x75, 0x26, 0xb8, 0x6e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89,
    0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xc7, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x31, 0xff, 0xe8,
    0x6f, 0x07, 0x00, 0x00, 0x7f, 0x0a, 0xbf, 0x67, 0x00, 0x00, 0x00, 0xe8,
    0x63, 0x07, 0x00, 0x00, 0x48, 0x83, 0xca, 0xff, 0x48, 0x8d, 0x4c, 0x24,
    0x32, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xff, 0xe8, 0x15, 0x07,
    0x00, 0x00, 0xff, 0xc8, 0x75, 0x08, 0x66, 0x83, 0x7c, 0x24, 0x32, 0x01,
    0x74, 0x0a, 0xbf, 0x68, 0x00, 0x00, 0x00, 0xe8, 0x37, 0x07, 0x00, 0x00,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x4c, 0x89,
    0xff, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83,
    0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x74, 0x0a, 0xbf, 0x69, 0x00,
    0x00, 0x00, 0xe8, 0x00, 0x07, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x18,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x4c, 0x89, 0xe0,
    0x48, 0x89, 0xdf, 0x48, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x39, 0xc3, 0x75,
    0x07, 0x83, 0x7c, 0x24, 0x34, 0x00, 0x74, 0x0a, 0xbf, 0x6a, 0x00, 0x00,
    0x00, 0xe8, 0xd1, 0x06, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x89,
    0xde, 0xba, 0x6b, 0x00, 0x00, 0x00, 0xe8, 0x59, 0x07, 0x00, 0x00, 0x31,
    0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x23,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48,
    0x89, 0xc5, 0x48, 0x83, 0xf8, 0x02, 0x7f, 0x0a, 0xbf, 0x6d, 0x00, 0x00,
    0x00, 0xe8, 0x95, 0x06, 0x00, 0x00, 0x4c, 0x8b, 0x54, 0x24, 0x28, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe9, 0x00, 0x00, 0x00, 0xc7, 0x44,
    0x24, 0x5c, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xef, 0x4c, 0x89, 0xfa, 0x48, 0xc7, 0x44, 0x24, 0x60, 0x78, 0x56,
    0x00, 0x00, 0x0f, 0x05, 0x49, 0x89, 0xc4, 0x48, 0x85, 0xc0, 0x74, 0x0a,
    0xbf, 0x6e, 0x00, 0x00, 0x00, 0xe8, 0x55, 0x06, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x39, 0x00, 0x00, 0x00,
    0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xe6, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48,
    0x89, 0xc3, 0x48, 0x85, 0xc0, 0x75, 0x26, 0xb8, 0x6e, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0xbe,
    0x0c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc7, 0xb8, 0x3e, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x31, 0xff, 0xe8, 0x0e, 0x06, 0x00, 0x00, 0x7f, 0x0a, 0xbf,
    0x6f, 0x00, 0x00, 0x00, 0xe8, 0x02, 0x06, 0x00, 0x00, 0x48, 0x8b, 0x74,
    0x24, 0x20, 0x49, 0x83, 0xca, 0xff, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0xe8, 0x00, 0x00, 0x00, 0xba, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x0f, 0x05, 0x48, 0xff, 0xc8, 0x75, 0x12, 0x83, 0x7c, 0x24, 0x78,
    0x01, 0x75, 0x0b, 0x48, 0x81, 0x7c, 0x24, 0x7c, 0x78, 0x56, 0x00, 0x00,
    0x74, 0x0a, 0xbf, 0x70, 0x00, 0x00, 0x00, 0xe8, 0xc3, 0x05, 0x00, 0x00,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe0, 0x4c, 0x89,
    0xff, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x0a, 0x83,
    0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0c, 0x74, 0x0a, 0xbf, 0x71, 0x00,
    0x00, 0x00, 0xe8, 0x8c, 0x05, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x18,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xdf, 0x4c, 0x89, 0xe2, 0x0f, 0x05, 0x48, 0x39,
    0xc3, 0x75, 0x07, 0x83, 0x7c, 0x24, 0x34, 0x00, 0x74, 0x0a, 0xbf, 0x72,
    0x00, 0x00, 0x00, 0xe8, 0x5b, 0x05, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24,
    0x48, 0x89, 0xde, 0xba, 0x73, 0x00, 0x00, 0x00, 0x31, 0xdb, 0xe8, 0xe1,
    0x05, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x48, 0x89, 0xde, 0x48,
    0x89, 0xda, 0x0f, 0x05, 0xbd, 0x21, 0x01, 0x00, 0x00, 0x4c, 0x89, 0xff,
    0x4c, 0x8d, 0xac, 0x24, 0x90, 0x01, 0x00, 0x00, 0x41, 0xbe, 0x08, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xee, 0x4c, 0x89, 0xf2, 0x48,
    0xc7, 0x84, 0x24, 0x90, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x0f,
    0x05, 0x49, 0x39, 0xc7, 0x74, 0x0a, 0xbf, 0x75, 0x00, 0x00, 0x00, 0xe8,
    0xf3, 0x04, 0x00, 0x00, 0x48, 0x8b, 0x7c, 0x24, 0x10, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xda, 0x0f, 0x05, 0xb8, 0x39, 0x00,
    0x00, 0x00, 0x48, 0x89, 0xdf, 0x48, 0x89, 0xde, 0x0f, 0x05, 0x49, 0x89,
    0xc4, 0x48, 0x85, 0xc0, 0x75, 0x2d, 0x48, 0x89, 0xe8, 0x4c, 0x89, 0xff,
    0x4c, 0x89, 0xee, 0x4c, 0x89, 0xf2, 0x48, 0xc7, 0x84, 0x24, 0x90, 0x01,
    0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x0f, 0x05, 0x49, 0x39, 0xc7, 0x0f,
    0x84, 0xb6, 0xf5, 0xff, 0xff, 0xbf, 0xcc, 0x00, 0x00, 0x00, 0xe8, 0x94,
    0x04, 0x00, 0x00, 0x7f, 0x0a, 0xbf, 0x76, 0x00, 0x00, 0x00, 0xe8, 0x88,
    0x04, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xd8, 0x4c, 0x89, 0xff, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00,
    0x75, 0x17, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0a, 0x75, 0x0d,
    0x8b, 0x44, 0x24, 0x10, 0x3b, 0x84, 0x24, 0xac, 0x02, 0x00, 0x00, 0x74,
    0x0a, 0xbf, 0x77, 0x00, 0x00, 0x00, 0xe8, 0x44, 0x04, 0x00, 0x00, 0x48,
    0x8b, 0x74, 0x24, 0x18, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31,
    0xc9, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe7, 0x48, 0x89, 0xda,
    0x0f, 0x05, 0x49, 0x39, 0xc4, 0x75, 0x07, 0x83, 0x7c, 0x24, 0x34, 0x00,
    0x74, 0x0a, 0xbf, 0x78, 0x00, 0x00, 0x00, 0xe8, 0x13, 0x04, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0xba, 0x79, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe6,
    0xe8, 0x9b, 0x04, 0x00, 0x00, 0x31, 0xf6, 0xbf, 0x00, 0x10, 0x00, 0x00,
    0xe8, 0x5e, 0x04, 0x00, 0x00, 0x48, 0x8b, 0x44, 0x24, 0x38, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x48, 0x8b, 0x3c, 0x24, 0x45, 0x31, 0xc9, 0x4c,
    0x89, 0xee, 0x4c, 0x89, 0xf2, 0x80, 0xcc, 0x10, 0x48, 0x89, 0x84, 0x24,
    0x90, 0x01, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x0f, 0x05, 0x48, 0x39, 0x04,
    0x24, 0x74, 0x0a, 0xbf, 0x7b, 0x00, 0x00, 0x00, 0xe8, 0xbe, 0x03, 0x00,
    0x00, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0xb8, 0x25, 0x01, 0x00, 0x00, 0x4c, 0x89, 0xef, 0x48, 0x89, 0xd6, 0x0f,
    0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x7c, 0x00,
    0x00, 0x00, 0xe8, 0x94, 0x03, 0x00, 0x00, 0xbd, 0x03, 0x00, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x63, 0xbc,
    0x24, 0x90, 0x01, 0x00, 0x00, 0x48, 0x89, 0xe8, 0x48, 0x89, 0xde, 0x48,
    0x89, 0xda, 0x0f, 0x05, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xc6, 0x44, 0x24,
    0x31, 0x78, 0x48, 0x8d, 0x74, 0x24, 0x31, 0x48, 0x63, 0xbc, 0x24, 0x94,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xc2, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xe0,
    0x74, 0x0a, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xe8, 0x47, 0x03, 0x00, 0x00,
    0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2,
    0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48,
    0x89, 0xd8, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x21,
    0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x0d, 0x75, 0x17, 0x83, 0xbc,
    0x24, 0xa8, 0x02, 0x00, 0x00, 0x00, 0x75, 0x0d, 0x8b, 0x44, 0x24, 0x10,
    0x3b, 0x84, 0x24, 0xac, 0x02, 0x00, 0x00, 0x74, 0x0a, 0xbf, 0x7e, 0x00,
    0x00, 0x00, 0xe8, 0xf8, 0x02, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xe8, 0x48, 0x63, 0xbc, 0x24, 0x94,
    0x01, 0x00, 0x00, 0x48, 0x89, 0xde, 0x48, 0x89, 0xda, 0x0f, 0x05, 0xb8,
    0x39, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0x0f, 0x05, 0x48, 0x89, 0xc5,
    0x48, 0x85, 0xc0, 0x75, 0x1d, 0xbb, 0x22, 0x00, 0x00, 0x00, 0x31, 0xd2,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8,
    0x48, 0x89, 0xd7, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0xeb, 0xe8, 0x7f, 0x0a,
    0xbf, 0x7f, 0x00, 0x00, 0x00, 0xe8, 0xa1, 0x02, 0x00, 0x00, 0x45, 0x31,
    0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00,
    0xbe, 0x13, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x48, 0x85,
    0xc0, 0x74, 0x0a, 0xbf, 0x80, 0x00, 0x00, 0x00, 0xe8, 0x7a, 0x02, 0x00,
    0x00, 0x48, 0x8b, 0x3c, 0x24, 0x4c, 0x8d, 0x64, 0x24, 0x32, 0x48, 0x83,
    0xca, 0xff, 0xbe, 0x01, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xe1, 0xe8, 0x28,
    0x02, 0x00, 0x00, 0xff, 0xc8, 0x74, 0x0a, 0xbf, 0x81, 0x00, 0x00, 0x00,
    0xe8, 0x52, 0x02, 0x00, 0x00, 0x45, 0x31, 0xf6, 0x48, 0x8b, 0x3c, 0x24,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0xba, 0x80, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf0, 0x0f, 0x05,
    0x49, 0x89, 0xc5, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x75, 0x27, 0x83,
    0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x11, 0x75, 0x1d, 0x83, 0xbc, 0x24,
    0xa8, 0x02, 0x00, 0x00, 0x05, 0x75, 0x13, 0x39, 0xac, 0x24, 0xac, 0x02,
    0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xc8, 0x02, 0x00, 0x00, 0x13,
    0x74, 0x0a, 0xbf, 0x82, 0x00, 0x00, 0x00, 0xe8, 0xf7, 0x01, 0x00, 0x00,
    0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00,
    0x00, 0x00, 0xbe, 0x12, 0x00, 0x00, 0x00, 0x48, 0x89, 0xef, 0x4c, 0x89,
    0xf2, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf,
    0x83, 0x00, 0x00, 0x00, 0xe8, 0xca, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x3c,
    0x24, 0x48, 0x83, 0xca, 0xff, 0x4c, 0x89, 0xe1, 0xbe, 0x01, 0x00, 0x00,
    0x00, 0xe8, 0x7d, 0x01, 0x00, 0x00, 0xff, 0xc8, 0x74, 0x0a, 0xbf, 0x84,
    0x00, 0x00, 0x00, 0xe8, 0xa7, 0x01, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24,
    0x48, 0x8b, 0x74, 0x24, 0x08, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45,
    0x31, 0xc9, 0x48, 0x89, 0xd8, 0x4c, 0x89, 0xea, 0x0f, 0x05, 0x48, 0x3d,
    0x80, 0x00, 0x00, 0x00, 0x75, 0x27, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00,
    0x00, 0x11, 0x75, 0x1d, 0x83, 0xbc, 0x24, 0xa8, 0x02, 0x00, 0x00, 0x06,
    0x75, 0x13, 0x3b, 0xac, 0x24, 0xac, 0x02, 0x00, 0x00, 0x75, 0x0a, 0x83,
    0xbc, 0x24, 0xc8, 0x02, 0x00, 0x00, 0x12, 0x74, 0x0a, 0xbf, 0x85, 0x00,
    0x00, 0x00, 0xe8, 0x54, 0x01, 0x00, 0x00, 0x45, 0x31, 0xd2, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0xbe, 0x09, 0x00,
    0x00, 0x00, 0x31, 0xd2, 0x48, 0x89, 0xef, 0x0f, 0x05, 0x48, 0x89, 0xc3,
    0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0x86, 0x00, 0x00, 0x00, 0xe8, 0x28,
    0x01, 0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x83, 0xca, 0xff, 0x4c,
    0x89, 0xe1, 0xbe, 0x01, 0x00, 0x00, 0x00, 0xe8, 0xdb, 0x00, 0x00, 0x00,
    0xff, 0xc8, 0x74, 0x0a, 0xbf, 0x87, 0x00, 0x00, 0x00, 0xe8, 0x05, 0x01,
    0x00, 0x00, 0x48, 0x8b, 0x3c, 0x24, 0x48, 0x8b, 0x74, 0x24, 0x08, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xba, 0x80, 0x00, 0x00,
    0x00, 0x48, 0x89, 0xd8, 0x0f, 0x05, 0x48, 0x3d, 0x80, 0x00, 0x00, 0x00,
    0x75, 0x27, 0x83, 0xbc, 0x24, 0xa0, 0x02, 0x00, 0x00, 0x11, 0x75, 0x1d,
    0x83, 0xbc, 0x24, 0xa8, 0x02, 0x00, 0x00, 0x02, 0x75, 0x13, 0x3b, 0xac,
    0x24, 0xac, 0x02, 0x00, 0x00, 0x75, 0x0a, 0x83, 0xbc, 0x24, 0xc8, 0x02,
    0x00, 0x00, 0x09, 0x74, 0x0a, 0xbf, 0x88, 0x00, 0x00, 0x00, 0xe8, 0xb0,
    0x00, 0x00, 0x00, 0x48, 0x8b, 0x74, 0x24, 0x18, 0x45, 0x31, 0xd2, 0x45,
    0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x48, 0x89,
    0xef, 0x48, 0x89, 0xda, 0x0f, 0x05, 0x48, 0x39, 0xc5, 0x75, 0x07, 0x83,
    0x7c, 0x24, 0x34, 0x09, 0x74, 0x0a, 0xbf, 0x89, 0x00, 0x00, 0x00, 0xe8,
    0x7f, 0x00, 0x00, 0x00, 0xbb, 0x03, 0x00, 0x00, 0x00, 0x31, 0xd2, 0x45,
    0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xd8, 0x4c,
    0x89, 0xff, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x8b, 0x3c, 0x24, 0x48,
    0x89, 0xd8, 0x0f, 0x05, 0x31, 0xff, 0xe8, 0x54, 0x00, 0x00, 0x00, 0xf3,
    0x0f, 0x1e, 0xfa, 0x89, 0x3d, 0x47, 0x10, 0x00, 0x00, 0xc3, 0xf3, 0x0f,
    0x1e, 0xfa, 0x48, 0xc7, 0xc0, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f,
    0x0b, 0x0f, 0x0b, 0x53, 0x45, 0x31, 0xd2, 0x48, 0x89, 0xcb, 0x45, 0x31,
    0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x07, 0x00, 0x00, 0x00, 0x89, 0x7c, 0x24,
    0xf8, 0x48, 0x8d, 0x7c, 0x24, 0xf8, 0x66, 0x89, 0x74, 0x24, 0xfc, 0xbe,
    0x01, 0x00, 0x00, 0x00, 0x66, 0xc7, 0x44, 0x24, 0xfe, 0x00, 0x00, 0x0f,
    0x05, 0x66, 0x8b, 0x54, 0x24, 0xfe, 0x66, 0x89, 0x13, 0x5b, 0xc3, 0x31,
    0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0xe7,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xd6, 0x0f, 0x05, 0x48, 0x83, 0xec, 0x20,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9,
    0x48, 0x8d, 0x05, 0x8b, 0xff, 0xff, 0xff, 0x48, 0x81, 0xca, 0x00, 0x00,
    0x00, 0x04, 0x48, 0x89, 0x34, 0x24, 0x48, 0x89, 0xe6, 0x48, 0x89, 0x44,
    0x24, 0x10, 0x31, 0xc0, 0x48, 0x89, 0x54, 0x24, 0x08, 0x31, 0xd2, 0x48,
    0x89, 0x44, 0x24, 0x18, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48,
    0x85, 0xc0, 0x74, 0x0a, 0xbf, 0xbe, 0x00, 0x00, 0x00, 0xe8, 0x9d, 0xff,
    0xff, 0xff, 0x48, 0x83, 0xc4, 0x20, 0xc3, 0x52, 0x41, 0xba, 0x08, 0x00,
    0x00, 0x00, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9, 0xb8, 0x0e, 0x00, 0x00,
    0x00, 0x31, 0xd2, 0x48, 0x89, 0x3c, 0x24, 0x48, 0x63, 0xfe, 0x48, 0x89,
    0xe6, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x74, 0x0a, 0xbf, 0xbf, 0x00, 0x00,
    0x00, 0xe8, 0x69, 0xff, 0xff, 0xff, 0x58, 0xc3, 0x55, 0x45, 0x31, 0xd2,
    0x48, 0x89, 0xf5, 0x45, 0x31, 0xc0, 0x53, 0x45, 0x31, 0xc9, 0x89, 0xd3,
    0x31, 0xc0, 0xba, 0x80, 0x00, 0x00, 0x00, 0x48, 0x83, 0xc4, 0x80, 0x48,
    0x89, 0xe6, 0x0f, 0x05, 0x48, 0x63, 0xfb, 0x48, 0x3d, 0x80, 0x00, 0x00,
    0x00, 0x75, 0x20, 0x83, 0x3c, 0x24, 0x11, 0x75, 0x14, 0x83, 0x7c, 0x24,
    0x08, 0x01, 0x75, 0x0d, 0x39, 0x6c, 0x24, 0x0c, 0x75, 0x07, 0x83, 0x7c,
    0x24, 0x28, 0x00, 0x74, 0x0b, 0x8d, 0x7b, 0x01, 0x48, 0x63, 0xff, 0xe8,
    0x17, 0xff, 0xff, 0xff, 0x48, 0x83, 0xec, 0x80, 0x5b, 0x5d, 0xc3,
];

/// Unit-031 check: signalfd creation and mask-update
/// validation in the host kernel's order (sigset size,
/// mask copy, flags, descriptor), descriptor shape
/// (cloexec, O_RDWR status flags, anonymous-inode fstat,
/// lseek whence range, pipe-size commands -EBADF), empty
/// read/write/poll/epoll behaviour with -EINVAL/-EAGAIN
/// before any buffer fault, mask update returning the
/// same descriptor without changing its status flags, and
/// the signalfd limit. The direct dispatch has no pending
/// pool, so records are verified by the ring-3 program:
/// siginfo contents and ordering, blocking, wakeups,
/// -EINTR and SA_RESTART. Every expectation was verified
/// against the host Linux kernel first.
fn signalfd_check() -> bool {
    macro_rules! check {
        ($cond:expr, $msg:expr) => {
            if !($cond) {
                serial_write($msg);
                return false;
            }
        };
    }
    fn create(fd: i64, mask: u64, flags: u64) -> i64 {
        syscall(
            SYS_SIGNALFD4,
            [fd as u64, core::ptr::addr_of!(mask) as u64, 8, flags, 0, 0],
        )
    }
    fn close(fd: i64) -> bool {
        sys(SYS_CLOSE, fd as u64, 0, 0) == 0
    }
    // SIGUSR1, SIGUSR2 and SIGCHLD bits.
    let mask: u64 = (1 << 9) | (1 << 11) | (1 << 16);

    // Creation validation, in Linux's order.
    check!(
        syscall(SYS_SIGNALFD4, [u64::MAX, 0, 7, 1, 0, 0]) == -EINVAL
            && syscall(SYS_SIGNALFD4, [u64::MAX, 0, 8, 1, 0, 0]) == -EFAULT
            && create(-1, mask, 1) == -EINVAL
            && create(-2, mask, 0) == -EBADF
            && create(99, mask, 0) == -EBADF,
        "FerrumOS: signalfd create validation mismatch\n"
    );
    let mut pipe_fds = [0i32; 2];
    check!(
        sys(SYS_PIPE2, pipe_fds.as_mut_ptr() as u64, 0, 0) == 0
            && create(i64::from(pipe_fds[0]), mask, 0) == -EINVAL
            && close(i64::from(pipe_fds[0]))
            && close(i64::from(pipe_fds[1])),
        "FerrumOS: signalfd pipe descriptor mismatch\n"
    );
    let fd = create(-1, mask, O_NONBLOCK | O_CLOEXEC);
    check!(fd >= 3, "FerrumOS: signalfd create failed\n");
    check!(
        sys(SYS_FCNTL, fd as u64, 1, 0) == 1
            && sys(SYS_FCNTL, fd as u64, 3, 0) == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: signalfd descriptor flags mismatch\n"
    );
    let mut stat = [0u8; 144];
    check!(
        sys(SYS_FSTAT, fd as u64, stat.as_mut_ptr() as u64, 0) == 0
            && u32::from_le_bytes([stat[24], stat[25], stat[26], stat[27]])
                == 0o600
            && sys(SYS_LSEEK, fd as u64, 0, 0) == 0
            && sys(SYS_LSEEK, fd as u64, 0, 4) == 0
            && sys(SYS_LSEEK, fd as u64, 0, 5) == -EINVAL
            && sys(SYS_FCNTL, fd as u64, 1032, 0) == -EBADF
            && sys(SYS_FCNTL, fd as u64, 1031, 4096) == -EBADF,
        "FerrumOS: signalfd fstat lseek pipe-size mismatch\n"
    );
    serial_write("FerrumOS: signalfd create mask OK\n");

    // Empty descriptor: read, write, poll and epoll.
    let mut buf = [0u8; 256];
    check!(
        sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 128) == -EAGAIN
            && sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 127)
                == -EINVAL
            && sys(SYS_READ, fd as u64, buf.as_mut_ptr() as u64, 0)
                == -EINVAL
            && sys(SYS_READ, fd as u64, 0, 128) == -EAGAIN
            && sys(SYS_WRITE, fd as u64, buf.as_ptr() as u64, 128) == -EINVAL
            && sys(SYS_WRITE, fd as u64, 0, 0) == -EINVAL,
        "FerrumOS: signalfd empty read write mismatch\n"
    );
    let mut entry = [0u8; 8];
    entry[0..4].copy_from_slice(&(fd as i32).to_le_bytes());
    entry[4..6].copy_from_slice(&(POLLIN | POLLOUT).to_le_bytes());
    check!(
        syscall(SYS_POLL, [entry.as_mut_ptr() as u64, 1, 0, 0, 0, 0]) == 0
            && entry[6] == 0
            && entry[7] == 0,
        "FerrumOS: signalfd poll mismatch\n"
    );
    let ep = syscall(SYS_EPOLL_CREATE1, [0, 0, 0, 0, 0, 0]);
    check!(ep >= 3, "FerrumOS: signalfd epoll create failed\n");
    let mut event = [0u8; 12];
    event[0..4].copy_from_slice(&u32::from(POLLIN).to_le_bytes());
    event[4..12].copy_from_slice(&0x1234u64.to_le_bytes());
    let mut events = [0u8; 24];
    check!(
        syscall(
            SYS_EPOLL_CTL,
            [ep as u64, EPOLL_CTL_ADD, fd as u64, event.as_ptr() as u64, 0, 0],
        ) == 0
            && syscall(
                SYS_EPOLL_WAIT,
                [ep as u64, events.as_mut_ptr() as u64, 2, 0, 0, 0],
            ) == 0
            && close(ep),
        "FerrumOS: signalfd epoll mismatch\n"
    );

    // Mask update: same descriptor, status flags unchanged,
    // validation in Linux's order.
    check!(
        create(fd, 1 << 11, 0) == fd
            && syscall(
                SYS_SIGNALFD4,
                [fd as u64, core::ptr::addr_of!(mask) as u64, 7, 0, 0, 0],
            ) == -EINVAL
            && syscall(SYS_SIGNALFD4, [fd as u64, 0, 8, 0, 0, 0]) == -EFAULT
            && create(fd, mask, 1) == -EINVAL
            && create(fd, mask, 0) == fd
            && sys(SYS_FCNTL, fd as u64, 3, 0) == (O_RDWR | O_NONBLOCK) as i64,
        "FerrumOS: signalfd mask update mismatch\n"
    );

    // The signalfd limit: MAX_SIGNALFDS live at once, the
    // next creation is -ENFILE, as the eventfd and timerfd
    // limits are.
    let mut extra = [0i64; MAX_SIGNALFDS - 1];
    let mut i = 0;
    while i < extra.len() {
        extra[i] = create(-1, mask, O_NONBLOCK);
        check!(extra[i] >= 3, "FerrumOS: signalfd limit setup failed\n");
        i += 1;
    }
    check!(
        create(-1, mask, O_NONBLOCK) == -ENFILE,
        "FerrumOS: signalfd limit mismatch\n"
    );
    i = 0;
    while i < extra.len() {
        check!(close(extra[i]), "FerrumOS: signalfd limit close failed\n");
        i += 1;
    }
    check!(close(fd), "FerrumOS: signalfd close failed\n");
    serial_write("FerrumOS: signalfd descriptor poll OK\n");

    // The ring-3 program: siginfo records, blocking,
    // wakeups, signals.
    // SAFETY: interrupts are off and ring-3 setup from unit-022
    // is in place; the scheduler contract above holds.
    unsafe {
        let Some((kind, status)) =
            process_scheduler_layout(SIGNALFD_CODE, b"signalfd", 0x4000, 8192)
        else {
            serial_write("FerrumOS: signalfd scheduler did not finish\n");
            return false;
        };
        if kind != 1 || status != 0 {
            serial_write("FerrumOS: signalfd program kind ");
            serial_write_u64(kind);
            serial_write(" status ");
            serial_write_u64(status as u64);
            serial_write("\n");
            return false;
        }
        let next_pid = core::ptr::addr_of!(NEXT_PID).read_volatile();
        let mut live = 0u64;
        let mut i = 0;
        while i < MAX_PROCS {
            let proc = *core::ptr::addr_of!(PROCESSES[i]);
            if proc.state == ProcState::Runnable
                || proc.state == ProcState::Waiting
                || proc.state == ProcState::Stopped
                || (proc.state == ProcState::Zombie && proc.pid != 1)
            {
                live += 1;
            }
            i += 1;
        }
        let state = &*core::ptr::addr_of!(SYSCALL_STATE);
        let open_pipes = state.pipes.iter().filter(|pipe| pipe.used).count();
        let open_descs = state
            .descs
            .iter()
            .filter(|desc| desc.used && desc.kind != DESC_FILE)
            .count();
        let open_epolls =
            state.epolls.iter().filter(|inst| inst.used).count();
        let open_eventfds =
            state.eventfds.iter().filter(|efd| efd.used).count();
        let open_timerfds =
            state.timerfds.iter().filter(|tfd| tfd.used).count();
        let open_signalfds =
            state.signalfds.iter().filter(|sfd| sfd.used).count();
        if next_pid != 11
            || live != 0
            || open_pipes != 0
            || open_descs != 0
            || open_epolls != 0
            || open_eventfds != 0
            || open_timerfds != 0
            || open_signalfds != 0
            || sys(SYS_GETPID, 0, 0, 0) != 1
        {
            serial_write("FerrumOS: signalfd process table not clean\n");
            return false;
        }
        serial_write("FerrumOS: signalfd ring3 signals OK\n");
        serial_write("FerrumOS: unit-031 verified\n");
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
    let mut disk = match virtio_blk_check() {
        Some(disk) => disk,
        None => {
            debug_exit(0x11);
            halt_loop()
        }
    };
    if !diskfs_check(&mut disk) {
        debug_exit(0x11);
        halt_loop()
    }
    if !virtio_net_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !window_manager_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !syscall_abi_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !coreutils_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !elf_ring3_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !process_model_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !signals_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !pipes_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !readiness_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !epoll_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !pipe_capacity_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !eventfd_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !timerfd_check() {
        debug_exit(0x11);
        halt_loop()
    }
    if !signalfd_check() {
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
