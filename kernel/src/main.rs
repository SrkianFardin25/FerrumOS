//! The FerrumOS kernel.
//!
//! The loader has already done its part: the machine is in long mode, boot services are
//! gone, and the first argument register points at a `BootInfo` describing the memory map
//! and the kernel's own image. From here the kernel owns the CPU.
//!
//! At this stage the kernel does one thing: it checks that it was handed a machine it
//! understands and reports what it found. Setting up its own page tables, its own
//! descriptor tables and the heap comes next.

#![no_std]
#![no_main]

use ferrumos_common::boot_info::{BootInfo, BOOT_INFO_MAGIC, MEMORY_FREE};
use ferrumos_common::{println, serial};

/// Port of QEMU's `isa-debug-exit` device: how a finished test run ends promptly.
const DEBUG_EXIT_PORT: u16 = 0xf4;

core::arch::global_asm!(
    r#"
    .section .text.entry, "ax"
    .global _start
_start:
    cli
    lea rsp, [rip + boot_stack_top]
    xor rbp, rbp
    // The loader left the handoff structure in rdi, which is where kernel_main wants it.
    call kernel_main
1:
    cli
    hlt
    jmp 1b

    .section .bss
    .align 16
boot_stack:
    .skip 65536
boot_stack_top:
"#
);

#[no_mangle]
pub extern "sysv64" fn kernel_main(boot_info: *const BootInfo) -> ! {
    serial::init();
    println!("FerrumOS kernel: entered, handoff structure at {:#x}", boot_info as u64);

    let info = unsafe { &*boot_info };
    if info.magic != BOOT_INFO_MAGIC {
        println!("FerrumOS kernel: the handoff structure is not ours (magic {:#x})", info.magic);
        die(0x12);
    }

    println!("FerrumOS kernel: handoff version {}", info.version);
    println!(
        "FerrumOS kernel: my image is {} bytes at {:#x}",
        info.kernel_size, info.kernel_base
    );

    // The firmware's map is not identical from boot to boot (the number of regions and
    // their boundaries move), so only the totals are reported: those are stable, and they
    // are what the frame allocator will work from.
    let regions = info.memory_regions();
    let mut free_bytes = 0u64;
    let mut total_bytes = 0u64;
    for region in regions {
        total_bytes += region.length;
        if region.kind == MEMORY_FREE {
            free_bytes += region.length;
        }
    }
    println!(
        "FerrumOS kernel: memory: {} MiB usable of {} MiB described",
        free_bytes / (1024 * 1024),
        total_bytes / (1024 * 1024)
    );

    println!("FerrumOS kernel: stage 2 ok");
    die(0x10)
}

fn die(code: u8) -> ! {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") DEBUG_EXIT_PORT, in("al") code, options(nomem, nostack, preserves_flags));
        loop {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    serial::write_str("FerrumOS kernel: panic: ");
    if let Some(message) = info.message().as_str() {
        println!("{}", message);
    } else {
        println!();
    }
    die(0x12)
}
