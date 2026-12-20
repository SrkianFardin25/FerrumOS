//! Locking, the job of Linux kernel/locking/: spinlocks for short
//! critical sections (never sleep while holding one), mutexes that
//! block the waiter through the scheduler instead of spinning, a
//! reader/writer lock, and completions. Rust's type system carries
//! the data inside the lock, so forgetting to lock is a compile
//! error here, not a race found months later.

use crate::kernel::sched;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: the atomic flag grants exclusive access; T moves between
// tasks only under the lock.
unsafe impl<T: Send> Sync for SpinLock<T> {}

pub struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> SpinLock<T> {
    pub const fn new(data: T) -> Self {
        SpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    pub fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        SpinGuard { lock: self }
    }

    pub fn try_lock(&self) -> Option<SpinGuard<'_, T>> {
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SpinGuard { lock: self })
        } else {
            None
        }
    }
}

impl<T> core::ops::Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: guard exists only while the lock is held.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> core::ops::DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: guard exists only while the lock is held.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

/// Sleeping mutex: contended waiters block in the scheduler (zero
/// CPU burned), the unlocker wakes exactly one.
pub struct Mutex<T> {
    owner: AtomicU64, // pid + 1, 0 = free
    data: UnsafeCell<T>,
}

// SAFETY: owner pid grants exclusive access under the scheduler.
unsafe impl<T: Send> Sync for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(data: T) -> Self {
        Mutex {
            owner: AtomicU64::new(0),
            data: UnsafeCell::new(data),
        }
    }

    fn wait_key(&self) -> u64 {
        self as *const Self as usize as u64
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        let me = sched::current_pid() + 1;
        loop {
            if self
                .owner
                .compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return MutexGuard { mutex: self };
            }
            sched::block_on(self.wait_key());
        }
    }

    pub fn is_locked(&self) -> bool {
        self.owner.load(Ordering::Relaxed) != 0
    }
}

impl<T> core::ops::Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: guard exists only while we own the mutex.
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T> core::ops::DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: guard exists only while we own the mutex.
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.owner.store(0, Ordering::Release);
        sched::wake_one(self.mutex.wait_key());
    }
}

/// Completion: one task waits, another signals done. Linux
/// sched/completion.c.
pub struct Completion {
    done: AtomicBool,
}

impl Completion {
    pub const fn new() -> Self {
        Completion {
            done: AtomicBool::new(false),
        }
    }

    fn wait_key(&self) -> u64 {
        self as *const Self as usize as u64
    }

    pub fn complete(&self) {
        self.done.store(true, Ordering::SeqCst);
        sched::wake_all(self.wait_key());
    }

    pub fn wait(&self) {
        while !self.done.load(Ordering::SeqCst) {
            sched::block_on(self.wait_key());
        }
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

impl Default for Completion {
    fn default() -> Self {
        Self::new()
    }
}
