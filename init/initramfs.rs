//! Initramfs unpacking, the job of Linux init/initramfs.c.
//! Parked honestly: no usr/ image and no fs/ to unpack into yet.
//! Unblocks when usr/ and fs/ land (PROGRESS.md Parked table).

use crate::arch_kernel::Writer;

pub fn populate_rootfs(write: Writer) {
    write("initramfs: parked, no usr/ image or fs/ yet\r\n");
}
