//! Lock-free atomic registry tracking all overlay, preview, and host HWNDs created by `acu-overlay`.
//!
//! Enables `list_windows` and capture pipelines to exclude all plugin overlay windows cleanly
//! without lock contention or blocking Win32 callbacks (`EnumWindows`, `WndProc`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// Maximum number of concurrent overlay/preview HWNDs tracked lock-free.
/// Covers up to 64 monitors/preview/host windows simultaneously.
pub const MAX_TRACKED_OVERLAY_HWNDS: usize = 64;

/// Lock-free fixed-capacity registry of active overlay HWNDs (`0` = empty slot).
pub struct OverlayHwndRegistry {
    slots: [AtomicU64; MAX_TRACKED_OVERLAY_HWNDS],
}

impl Default for OverlayHwndRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayHwndRegistry {
    /// Create a new empty lock-free registry.
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; MAX_TRACKED_OVERLAY_HWNDS],
        }
    }

    /// Register a non-zero HWND. Idempotent if already present.
    /// Returns `true` if registered (or already present), `false` if zero or full.
    pub fn register(&self, hwnd: u64) -> bool {
        if hwnd == 0 {
            return false;
        }
        if self.contains(hwnd) {
            return true;
        }
        for slot in &self.slots {
            if slot
                .compare_exchange(0, hwnd, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
            if slot.load(Ordering::Acquire) == hwnd {
                return true;
            }
        }
        false
    }

    /// Unregister an HWND. Returns `true` if it was present and removed.
    pub fn unregister(&self, hwnd: u64) -> bool {
        if hwnd == 0 {
            return false;
        }
        let mut removed = false;
        for slot in &self.slots {
            if slot
                .compare_exchange(hwnd, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                removed = true;
            }
        }
        removed
    }

    /// Lock-free O(N) membership test with zero allocations.
    #[inline]
    pub fn contains(&self, hwnd: u64) -> bool {
        if hwnd == 0 {
            return false;
        }
        for slot in &self.slots {
            if slot.load(Ordering::Acquire) == hwnd {
                return true;
            }
        }
        false
    }

    /// Snapshot all currently registered non-zero HWNDs.
    pub fn snapshot(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for slot in &self.slots {
            let v = slot.load(Ordering::Acquire);
            if v != 0 && !out.contains(&v) {
                out.push(v);
            }
        }
        out
    }

    /// Count of currently registered HWNDs.
    pub fn len(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| s.load(Ordering::Acquire) != 0)
            .count()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clear all slots (primarily for shutdown/testing).
    pub fn clear(&self) {
        for slot in &self.slots {
            slot.store(0, Ordering::Release);
        }
    }
}

static GLOBAL_OVERLAY_REGISTRY: OnceLock<OverlayHwndRegistry> = OnceLock::new();

/// Access the process-wide lock-free overlay HWND registry.
pub fn global_registry() -> &'static OverlayHwndRegistry {
    GLOBAL_OVERLAY_REGISTRY.get_or_init(OverlayHwndRegistry::new)
}

/// Check whether `hwnd` belongs to `acu-overlay` (for `list_windows` and capture exclusion).
#[inline]
pub fn is_overlay_hwnd(hwnd: u64) -> bool {
    global_registry().contains(hwnd)
}

/// Snapshot all active overlay and preview HWNDs registered in this process.
pub fn all_overlay_hwnds() -> Vec<u64> {
    global_registry().snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn register_dedup_contains_and_unregister() {
        let reg = OverlayHwndRegistry::new();
        assert!(reg.is_empty());
        assert!(!reg.register(0));
        assert!(!reg.contains(0));

        assert!(reg.register(0x1001));
        assert!(reg.register(0x1002));
        // Duplicate insert is idempotent and does not consume a second slot.
        assert!(reg.register(0x1001));
        assert_eq!(reg.len(), 2);
        assert!(reg.contains(0x1001));
        assert!(reg.contains(0x1002));
        assert!(!reg.contains(0x9999));

        let mut snap = reg.snapshot();
        snap.sort_unstable();
        assert_eq!(snap, vec![0x1001, 0x1002]);

        assert!(reg.unregister(0x1001));
        assert!(!reg.contains(0x1001));
        assert!(reg.contains(0x1002));
        assert_eq!(reg.len(), 1);

        reg.clear();
        assert!(reg.is_empty());
    }

    #[test]
    fn concurrent_registration_is_lock_free_and_consistent() {
        let reg = Arc::new(OverlayHwndRegistry::new());
        let mut handles = Vec::new();
        for t in 0..4u64 {
            let r = Arc::clone(&reg);
            handles.push(thread::spawn(move || {
                for i in 1..=10u64 {
                    let hwnd = (t + 1) * 1000 + i;
                    assert!(r.register(hwnd));
                    assert!(r.contains(hwnd));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(reg.len(), 40);
        for t in 0..4u64 {
            for i in 1..=10u64 {
                let hwnd = (t + 1) * 1000 + i;
                assert!(reg.unregister(hwnd));
            }
        }
        assert!(reg.is_empty());
    }
}
