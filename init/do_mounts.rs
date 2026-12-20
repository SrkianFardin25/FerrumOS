//! Root-filesystem mounting, the job of Linux init/do_mounts*.c.
//! Parked honestly: there is no fs/ or mm/ yet, so there is nothing
//! to mount. This reports that instead of pretending a root exists.
//! Unblocks when fs/ and mm/ land (PROGRESS.md Parked table).

use crate::arch_kernel::Writer;

pub fn prepare_namespace(write: Writer) {
    write("do_mounts: parked, no fs/ or mm/ yet, no root to mount\r\n");
}
