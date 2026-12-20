//! IRQ initialisation, the job of Linux arch/x86/kernel/irqinit.c with
//! i8259.c (legacy PIC) and i8253.c (PIT timer): remap the PIC above
//! the CPU exception vectors, unmask timer and keyboard, and run the
//! PIT at 100 Hz so timer interrupts actually arrive.

use super::{idt, setup, write_u64, Writer};
use core::sync::atomic::Ordering;

const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;
const PIT_CHANNEL0: u16 = 0x40;
const PIT_COMMAND: u16 = 0x43;

pub(crate) fn outb(port: u16, value: u8) {
    // SAFETY: callers pass fixed legacy IO ports (PIC/PIT) with the
    // documented command bytes; no memory is touched.
    unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") value) };
}

fn io_wait() {
    outb(0x80, 0);
}

pub fn init_pic_and_pit(write: Writer) {
    // ICW1: start initialisation, ICW4 follows.
    outb(PIC1_COMMAND, 0x11);
    io_wait();
    outb(PIC2_COMMAND, 0x11);
    io_wait();
    // ICW2: vector offsets, master 32, slave 40.
    outb(PIC1_DATA, idt::TIMER_VECTOR as u8);
    io_wait();
    outb(PIC2_DATA, 40);
    io_wait();
    // ICW3: slave hangs off master IRQ2.
    outb(PIC1_DATA, 0x04);
    io_wait();
    outb(PIC2_DATA, 0x02);
    io_wait();
    // ICW4: 8086 mode.
    outb(PIC1_DATA, 0x01);
    io_wait();
    outb(PIC2_DATA, 0x01);
    io_wait();
    // Masks: timer (IRQ0) and keyboard (IRQ1) open, everything else shut.
    outb(PIC1_DATA, 0xFC);
    outb(PIC2_DATA, 0xFF);

    // PIT channel 0, mode 3 square wave, 1193182 / 11932 ~= 100 Hz.
    let divisor: u16 = 11932;
    outb(PIT_COMMAND, 0x36);
    outb(PIT_CHANNEL0, (divisor & 0xFF) as u8);
    outb(PIT_CHANNEL0, (divisor >> 8) as u8);

    write("irq: PIC remapped to vectors 32-47, PIT timer 100 Hz, keyboard IRQ open\r\n");
}

/// Enable interrupts and wait until the PIT has delivered `target`
/// timer interrupts. A bounded spin guards against a dead timer so
/// the boot fails loudly instead of hanging forever.
pub fn wait_for_timer_ticks(write: Writer, target: u64) -> u64 {
    setup::enable_interrupts();
    let mut spins: u64 = 0;
    while idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed) < target {
        spins += 1;
        if spins > 2_000_000_000 {
            break;
        }
        core::hint::spin_loop();
    }
    setup::disable_interrupts();
    let ticks = idt::FERRUM_TIMER_TICKS.load(Ordering::Relaxed);
    write("irq: timer interrupts delivered ");
    write_u64(write, ticks);
    write(", keyboard interrupts ");
    write_u64(write, idt::FERRUM_KEYBOARD_IRQS.load(Ordering::Relaxed));
    write(", spurious ");
    write_u64(write, idt::FERRUM_SPURIOUS_IRQS.load(Ordering::Relaxed));
    write("\r\n");
    ticks
}
