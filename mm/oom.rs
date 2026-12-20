//! Out-of-memory policy and memory cgroups, the jobs of Linux
//! mm/oom_kill.c and mm/memcontrol.c: when reclaim cannot free
//! enough, pick the victim that hurts least; and account/limit
//! memory per group so one tenant cannot starve the rest.
//!
//! Our own Rust version: oom_score is RSS-weighted with a
//! nice-style adjustment (bigger resident set, bigger target;
//! protected tasks score zero), victim selection is a pure
//! function the boot test proves, and memcg charge/uncharge
//! enforces a hard page limit with exact accounting. Sending
//! the kill signal joins kernel/ signal delivery when user
//! processes arrive with fs/; selection and accounting are
//! real today.

use super::page_alloc::IrqGuard;

/// oom_score: resident pages dominate, `adj` shifts the score
/// (Linux oom_score_adj in spirit). adj <= -1000 protects.
pub fn oom_score(rss_pages: u64, adj: i64) -> u64 {
    if adj <= -1000 {
        return 0;
    }
    let base = rss_pages.saturating_mul(1000);
    if adj >= 0 {
        base.saturating_add(adj as u64 * 10)
    } else {
        base.saturating_sub(adj.unsigned_abs() * 10)
    }
}

/// Pick the victim: highest score wins; protected (score 0)
/// tasks are never chosen while any unprotected candidate
/// exists. Returns the index into `candidates` (rss, adj).
pub fn pick_victim(candidates: &[(u64, i64)]) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut best_score = 0u64;
    for (i, &(rss, adj)) in candidates.iter().enumerate() {
        let score = oom_score(rss, adj);
        if score > best_score {
            best_score = score;
            best = Some(i);
        }
    }
    best
}

// --- memcg -------------------------------------------------------------

const MAX_MEMCG: usize = 8;

#[derive(Clone, Copy)]
struct Memcg {
    limit_pages: u64,
    used_pages: u64,
    live: bool,
}

impl Memcg {
    const fn empty() -> Self {
        Memcg {
            limit_pages: 0,
            used_pages: 0,
            live: false,
        }
    }
}

static mut MEMCGS: [Memcg; MAX_MEMCG] = [Memcg::empty(); MAX_MEMCG];

pub fn memcg_create(limit_pages: u64) -> Option<u32> {
    let _guard = IrqGuard::new();
    // SAFETY: MEMCGS table under IrqGuard.
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(MEMCGS);
        for (id, group) in table.iter_mut().enumerate() {
            if !group.live {
                *group = Memcg {
                    limit_pages,
                    used_pages: 0,
                    live: true,
                };
                return Some(id as u32);
            }
        }
        None
    }
}

/// Charge pages against a group's limit. False (and no charge)
/// when the limit would be exceeded — the caller must reclaim
/// or fail, never overcommit silently.
pub fn memcg_charge(id: u32, pages: u64) -> bool {
    let _guard = IrqGuard::new();
    // SAFETY: MEMCGS table under IrqGuard.
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(MEMCGS);
        match table.get_mut(id as usize) {
            Some(group) if group.live && group.used_pages + pages <= group.limit_pages => {
                group.used_pages += pages;
                true
            }
            _ => false,
        }
    }
}

pub fn memcg_uncharge(id: u32, pages: u64) -> bool {
    let _guard = IrqGuard::new();
    // SAFETY: MEMCGS table under IrqGuard.
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(MEMCGS);
        match table.get_mut(id as usize) {
            Some(group) if group.live && pages <= group.used_pages => {
                group.used_pages -= pages;
                true
            }
            _ => false,
        }
    }
}

pub fn memcg_used(id: u32) -> u64 {
    // SAFETY: plain read.
    unsafe {
        (*core::ptr::addr_of!(MEMCGS))
            .get(id as usize)
            .map(|g| g.used_pages)
            .unwrap_or(0)
    }
}
