//! Code shared by the loader and the kernel.
//!
//! Both programs talk to the same hardware and both have to understand the same file
//! formats, so the pieces that must agree exactly live here once: port I/O and the serial
//! port, the handoff structure, and the ELF64 reader (the loader uses it for the kernel
//! image, the kernel uses it for user programs).

#![no_std]

pub mod boot_info;
pub mod elf;
pub mod io;
pub mod serial;
