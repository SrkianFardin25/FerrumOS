//! Interrupt descriptor table and trap entry, the job of Linux
//! arch/x86/kernel/idt.c and traps.c. The entry stubs are assembly
//! because the CPU demands it; they only count, acknowledge, and
//! return. Fatal exceptions halt instead of pretending to recover.

use super::{setup, write_u64, Writer};
use core::sync::atomic::{AtomicU64, Ordering};

#[no_mangle]
pub static FERRUM_TIMER_TICKS: AtomicU64 = AtomicU64::new(0);
#[no_mangle]
pub static FERRUM_KEYBOARD_IRQS: AtomicU64 = AtomicU64::new(0);
#[no_mangle]
pub static FERRUM_BREAKPOINTS: AtomicU64 = AtomicU64::new(0);
#[no_mangle]
pub static FERRUM_SPURIOUS_IRQS: AtomicU64 = AtomicU64::new(0);

core::arch::global_asm!(
    ".global ferrum_timer_stub",
    "ferrum_timer_stub:",
    "push rax",
    "push rdx",
    "inc qword ptr [rip + FERRUM_TIMER_TICKS]",
    "mov al, 0x20",
    "out 0x20, al",
    "pop rdx",
    "pop rax",
    "iretq",
    ".global ferrum_keyboard_stub",
    "ferrum_keyboard_stub:",
    "push rax",
    "in al, 0x60",
    "inc qword ptr [rip + FERRUM_KEYBOARD_IRQS]",
    "mov al, 0x20",
    "out 0x20, al",
    "pop rax",
    "iretq",
    ".global ferrum_breakpoint_stub",
    "ferrum_breakpoint_stub:",
    "inc qword ptr [rip + FERRUM_BREAKPOINTS]",
    "iretq",
    ".global ferrum_spurious_stub",
    "ferrum_spurious_stub:",
    "push rax",
    "inc qword ptr [rip + FERRUM_SPURIOUS_IRQS]",
    "mov al, 0x20",
    "out 0x20, al",
    "out 0xA0, al",
    "pop rax",
    "iretq",
    ".global ferrum_fatal_stub",
    "ferrum_fatal_stub:",
    "cli",
    "2: hlt",
    "jmp 2b",
);

extern "C" {
    fn ferrum_timer_stub();
    fn ferrum_keyboard_stub();
    fn ferrum_breakpoint_stub();
    fn ferrum_spurious_stub();
    fn ferrum_fatal_stub();
}

#[derive(Clone, Copy)]
#[repr(C, packed)]
struct Gate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl Gate {
    const fn empty() -> Self {
        Gate {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    fn interrupt(handler: u64) -> Self {
        Gate {
            offset_low: handler as u16,
            selector: setup::KERNEL_CODE_SELECTOR,
            ist: 0,
            // Present, ring 0, 64-bit interrupt gate.
            type_attr: 0x8E,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

static mut IDT: [Gate; 256] = [Gate::empty(); 256];

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

pub const TIMER_VECTOR: usize = 32;
pub const KEYBOARD_VECTOR: usize = 33;

pub fn load(write: Writer) {
    // SAFETY: interrupts are off and this runs once at boot, so no
    // handler can observe a half-built table.
    unsafe {
        let idt = &mut *core::ptr::addr_of_mut!(IDT);
        for (vector, gate) in idt.iter_mut().enumerate() {
            *gate = Gate::interrupt(match vector {
                3 => ferrum_breakpoint_stub as *const () as usize as u64,
                TIMER_VECTOR => ferrum_timer_stub as *const () as usize as u64,
                KEYBOARD_VECTOR => ferrum_keyboard_stub as *const () as usize as u64,
                // CPU exceptions halt; NMI and everything else is
                // counted and dismissed so an unexpected IRQ cannot
                // wedge the boot.
                0..=31 if vector != 2 => ferrum_fatal_stub as *const () as usize as u64,
                _ => ferrum_spurious_stub as *const () as usize as u64,
            });
        }
        let pointer = DescriptorTablePointer {
            limit: (core::mem::size_of_val(idt) - 1) as u16,
            base: idt.as_ptr() as u64,
        };
        core::arch::asm!("lidt [{}]", in(reg) &pointer);
    }
    write("idt: own IDT loaded, 256 gates (timer vec 32, keyboard vec 33)\r\n");
}

/// Prove the trap path: int3 must land in our breakpoint gate.
pub fn breakpoint_test(write: Writer) -> bool {
    let before = FERRUM_BREAKPOINTS.load(Ordering::Relaxed);
    // SAFETY: int3 raises vector 3, which our IDT routes to the
    // counting breakpoint stub that returns with iretq.
    unsafe { core::arch::asm!("int3") };
    let after = FERRUM_BREAKPOINTS.load(Ordering::Relaxed);
    write("traps: breakpoint int3 taken ");
    write_u64(write, after - before);
    write(" time\r\n");
    after == before + 1
}
