//! Version banner, the job of Linux init/version.c: the one place
//! that names the kernel and its version, printed by start_kernel.

use crate::arch_kernel::Writer;

pub const NAME: &str = "FerrumOS";
pub const VERSION: &str = "0.1.0";

pub fn print_banner(write: Writer) {
    write(NAME);
    write(" version ");
    write(VERSION);
    write(" (our own Rust kernel, Linux 7.3.10 folder tree)");
    write("\r\n");
}
