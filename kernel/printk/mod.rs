//! Kernel log, the job of Linux kernel/printk/: every message goes
//! to the console and into a ring buffer, so the log survives even
//! when nobody was watching the serial line. Levels follow Linux
//! (0 emergency .. 7 debug); we keep info and above on console.

use crate::arch_kernel::Writer;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub const LOG_EMERG: u8 = 0;
#[allow(dead_code)] // ABI constant, used by later folders
pub const LOG_ERR: u8 = 3;
#[allow(dead_code)] // ABI constant, used by later folders
pub const LOG_WARNING: u8 = 4;
pub const LOG_INFO: u8 = 6;
#[allow(dead_code)] // ABI constant, used by later folders
pub const LOG_DEBUG: u8 = 7;

const RING_SIZE: usize = 8192;
static mut RING: [u8; RING_SIZE] = [0; RING_SIZE];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static MESSAGES: AtomicU64 = AtomicU64::new(0);
static WRITER: AtomicUsize = AtomicUsize::new(0);

pub fn init(write: Writer) {
    WRITER.store(write as usize, Ordering::Relaxed);
}

fn console() -> Option<Writer> {
    let addr = WRITER.load(Ordering::Relaxed);
    if addr == 0 {
        None
    } else {
        // SAFETY: addr was stored from a Writer fn pointer in init.
        Some(unsafe { core::mem::transmute::<usize, Writer>(addr) })
    }
}

pub fn log(level: u8, msg: &str) {
    MESSAGES.fetch_add(1, Ordering::Relaxed);
    let mut head = HEAD.load(Ordering::Relaxed);
    for b in msg.bytes() {
        // SAFETY: single CPU, log calls do not re-enter from IRQ
        // handlers (they only count ticks), so the ring has one
        // writer at a time.
        unsafe {
            let ring = &mut *core::ptr::addr_of_mut!(RING);
            ring[head % RING_SIZE] = b;
        }
        head += 1;
    }
    HEAD.store(head, Ordering::Relaxed);
    if level <= LOG_INFO {
        if let Some(write) = console() {
            write(msg);
        }
    }
}

pub fn info(msg: &str) {
    log(LOG_INFO, msg);
}

pub fn message_count() -> u64 {
    MESSAGES.load(Ordering::Relaxed)
}

pub fn bytes_buffered() -> u64 {
    (HEAD.load(Ordering::Relaxed) as u64).min(RING_SIZE as u64)
}
