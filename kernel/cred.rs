//! Task credentials, the job of Linux kernel/cred.c: every task
//! carries who it is (uid/gid) and what it may do (capabilities).
//! Credentials are copied on fork and only ever dropped, never
//! silently gained: a child starts with exactly its parent's cred.

use crate::kernel::capability;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cred {
    pub uid: u32,
    pub gid: u32,
    pub caps: u64,
}

impl Cred {
    pub const fn root() -> Self {
        Cred {
            uid: 0,
            gid: 0,
            caps: capability::ALL,
        }
    }

    pub const fn user(uid: u32, gid: u32) -> Self {
        Cred { uid, gid, caps: 0 }
    }

    pub fn has_cap(&self, cap: u64) -> bool {
        self.caps & cap == cap
    }

    /// Drop capabilities. There is deliberately no API to add them
    /// back: privilege only flows downhill, which is the safe
    /// direction Linux cred.c enforces with prepare/commit.
    pub fn drop_caps(&mut self, caps: u64) {
        self.caps &= !caps;
    }

    /// May this cred signal a task owned by `other`? Same uid, or
    /// CAP_KILL. This is the check Linux signal.c makes before a
    /// signal is queued.
    pub fn may_signal(&self, other: &Cred) -> bool {
        self.uid == other.uid || self.has_cap(capability::CAP_KILL)
    }
}
