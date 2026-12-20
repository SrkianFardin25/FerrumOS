//! FerrumOS CPU core folder (arch/x86/kernel/).
//!
//! In Linux this folder owns CPU bring-up: head/setup code, CPU
//! identification, traps and the IDT, IRQ initialisation (legacy PIC),
//! the PIT/time/TSC code, the local APIC, ACPI boot tables and FPU
//! setup. Our own Rust version does the same jobs for the one CPU we
//! boot on: identify the CPU, check the FPU, probe the local APIC and
//! the ACPI RSDP handed over by UEFI, load our own GDT and IDT, remap
//! the PIC, run the PIT timer interrupt for real, and prove the trap
//! path with a breakpoint. Nothing here is copied file by file.

pub mod acpi;
pub mod apic;
pub mod cpu;
pub mod fpu;
pub mod idt;
pub mod irq;
pub mod setup;
pub mod time;

/// Serial writer handed down from the boot folder.
pub type Writer = fn(&str);

pub(crate) fn write_u64(write: Writer, mut value: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    if value == 0 {
        write("0");
        return;
    }
    while value > 0 {
        i -= 1;
        buf[i] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    // SAFETY: buf[i..] only holds ASCII digits written above.
    write(unsafe { core::str::from_utf8_unchecked(&buf[i..]) });
}

pub(crate) fn write_hex(write: Writer, value: u64) {
    write("0x");
    let mut started = false;
    for shift in (0..16).rev() {
        let nibble = ((value >> (shift * 4)) & 0xF) as u8;
        if nibble != 0 || started || shift == 0 {
            started = true;
            let c = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + nibble - 10
            };
            let s = [c];
            // SAFETY: s holds one ASCII hex digit.
            write(unsafe { core::str::from_utf8_unchecked(&s) });
        }
    }
}

/// Bring up the CPU core. Returns true only when every stage that ran
/// actually proved itself (CPU identified, ACPI table found, breakpoint
/// trap taken, PIT timer interrupts delivered).
pub fn init(write: Writer, system_table: usize) -> bool {
    write("FerrumOS kernel: arch/x86/kernel/\r\n");

    let cpu_ok = cpu::identify(write);
    let fpu_ok = fpu::init(write);
    let apic_ok = apic::probe(write);
    let acpi_ok = acpi::probe(write, system_table);

    // From here we own the CPU: interrupts off while descriptors change.
    setup::disable_interrupts();
    setup::load_gdt(write);
    idt::load(write);
    irq::init_pic_and_pit(write);

    let breakpoint_ok = idt::breakpoint_test(write);
    let tsc_start = time::read_tsc();
    let ticks = irq::wait_for_timer_ticks(write, 10);
    let tsc_delta = time::read_tsc().wrapping_sub(tsc_start);
    time::report(write, tsc_delta, ticks);

    let ok = cpu_ok && fpu_ok && apic_ok && acpi_ok && breakpoint_ok && ticks >= 10;
    if ok {
        write("arch/x86/kernel/ OK\r\n");
    } else {
        write("arch/x86/kernel/ FAIL\r\n");
    }
    ok
}
