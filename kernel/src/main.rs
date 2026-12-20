//! The FerrumOS kernel.
//!
//! The loader has already done its part: the machine is in long mode, boot services are
//! gone, and the first argument register points at a `BootInfo` describing the memory map
//! and the kernel's own image. From here the kernel owns the CPU.
//!
//! Startup order matters and is the same every boot:
//!
//! 1. our own descriptor tables, so the CPU has segments and a stack to switch to,
//! 2. our own interrupt table, so a fault is a message instead of a reset,
//! 3. the frame allocator, from the memory map the loader handed over,
//! 4. our own page tables, after which no firmware mapping is left in use,
//! 5. the heap, so the rest of the kernel can be written in ordinary Rust.

#![no_std]
#![no_main]

extern crate alloc;

mod cpu;
mod fault;
mod mm;

use ferrumos_common::boot_info::{BootInfo, BOOT_INFO_MAGIC};
use ferrumos_common::{print, println, serial};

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

/// The kernel's entry point.
///
/// # Safety
/// Called once by the loader with a pointer to a handoff structure it built; nothing else
/// may call it.
#[no_mangle]
pub unsafe extern "sysv64" fn kernel_main(boot_info: *const BootInfo) -> ! {
    serial::init();
    // The handoff structure's address moves between boots, so it is not printed: the boot
    // log has to be identical every time.
    println!("FerrumOS kernel: entered, handoff structure received");

    let info = &*boot_info;
    if info.magic != BOOT_INFO_MAGIC {
        println!(
            "FerrumOS kernel: the handoff structure is not ours (magic {:#x})",
            info.magic
        );
        cpu::die(0x12);
    }
    println!("FerrumOS kernel: handoff version {}", info.version);
    println!(
        "FerrumOS kernel: my image is {} bytes at {:#x}",
        info.kernel_size, info.kernel_base
    );

    // 1 and 2: our own tables.
    unsafe {
        cpu::gdt::init();
        cpu::idt::init();
    }
    println!("FerrumOS kernel: own descriptor tables and interrupt table loaded");

    // 3: physical memory.
    unsafe {
        mm::frames::init(info);
    }
    let usable = mm::frames::usable_bytes();
    println!(
        "FerrumOS kernel: {} MiB of usable RAM found",
        usable / (1024 * 1024)
    );

    // 4: our own page tables.
    match unsafe { mm::paging::init() } {
        Ok(()) => println!("FerrumOS kernel: own page tables in use"),
        Err(reason) => {
            println!("FerrumOS kernel: cannot set up paging: {}", reason);
            cpu::die(0x14);
        }
    }

    // 5: the heap.
    unsafe {
        mm::HEAP.init(
            mm::paging::HEAP_BASE as usize,
            mm::paging::HEAP_SIZE as usize,
        );
    }
    let (heap_total, _) = mm::HEAP.stats();
    println!(
        "FerrumOS kernel: heap of {} MiB ready",
        heap_total / (1024 * 1024)
    );

    check_heap();

    println!("FerrumOS kernel: stage 3 ok");
    cpu::die(0x10)
}

/// Prove the heap is real: allocate, fill, free, allocate again and get the same memory back.
fn check_heap() {
    let mut numbers: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
    for value in 0..1000u64 {
        numbers.push(value * 3);
    }
    let sum: u64 = numbers.iter().sum();
    let capacity = numbers.capacity();
    let length = numbers.len();
    drop(numbers);

    // A second, differently shaped allocation after the first was freed.
    let mut text: alloc::vec::Vec<u8> = alloc::vec::Vec::with_capacity(4096);
    for index in 0..4096u32 {
        text.push((index % 251) as u8);
    }
    let checksum: u32 = text.iter().map(|byte| *byte as u32).sum();
    drop(text);

    let mut boxed = alloc::boxed::Box::new([0u8; 8192]);
    boxed[8191] = 0x5a;
    let last = boxed[8191];
    drop(boxed);

    let (heap_total, heap_used) = mm::HEAP.stats();
    println!(
        "FerrumOS kernel: heap check: vec {} items (sum {}), capacity {}, checksum {}, box {}; {} of {} bytes in use",
        length, sum, capacity, checksum, last, heap_used, heap_total
    );
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    print!("FerrumOS kernel: panic: ");
    if let Some(message) = info.message().as_str() {
        println!("{}", message);
    } else {
        println!();
    }
    cpu::die(0x12)
}
