//! Generic IRQ layer, the job of Linux kernel/irq/: named
//! interrupt descriptors with counts, sitting above the arch PIC
//! wiring in arch/x86/kernel/. Spurious interrupts are counted,
//! never silently swallowed.

use crate::arch_kernel::idt;
use core::sync::atomic::Ordering;

pub struct IrqDesc {
    pub vector: u64,
    pub name: &'static str,
}

pub const TIMER: IrqDesc = IrqDesc {
    vector: 32,
    name: "timer",
};
pub const KEYBOARD: IrqDesc = IrqDesc {
    vector: 33,
    name: "keyboard",
};

pub fn count(desc: &IrqDesc) -> u64 {
    match desc.vector {
        32 => idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed),
        33 => idt::FERRUM_KEYBOARD_IRQS.load(Ordering::Relaxed),
        _ => 0,
    }
}

pub fn spurious_count() -> u64 {
    idt::FERRUM_SPURIOUS_IRQS.load(Ordering::Relaxed)
}
