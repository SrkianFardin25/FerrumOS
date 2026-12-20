//! Root-filesystem mounting, the job of Linux init/do_mounts*.c.
//! Parked honestly: there is no fs/ yet (mm/ is done), so there is nothing
//! to mount. This reports that instead of pretending a root exists.
//! Unblocks when fs/ lands (PROGRESS.md Parked table).

use crate::arch_kernel::Writer;

pub fn prepare_namespace(write: Writer) {
    write("do_mounts: parked, no fs/ yet (mm/ done), no root to mount\r\n");
}
