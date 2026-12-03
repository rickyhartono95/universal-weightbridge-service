//! Menilai kestabilan bacaan.
//!
//! Bila frame indikator sudah menyebut statusnya sendiri (ST/US), nilai itu yang dipakai.
//! Bila tidak, kestabilan disimpulkan dari perilaku: berat harus bertahan dalam selisih
//! `tolerance` selama `hold_ms`. Tanpa ini, aplikasi web akan menerima angka yang masih
//! bergerak dan mencatat berat yang salah.

use crate::config::StabilityConfig;
use std::time::{Duration, Instant};

pub struct StabilityTracker {
    tolerance: f64,
    hold: Duration,
    anchor: Option<(f64, Instant)>,
}

impl StabilityTracker {
    pub fn new(cfg: &StabilityConfig) -> Self {
        Self {
            tolerance: cfg.tolerance.abs(),
            hold: Duration::from_millis(cfg.hold_ms),
            anchor: None,
        }
    }

    pub fn reset(&mut self) {
        self.anchor = None;
    }

    /// Kembalikan `true` bila bacaan sudah bertahan cukup lama.
    pub fn update(&mut self, weight: f64, now: Instant) -> bool {
        match self.anchor {
            Some((anchor_weight, since)) if (weight - anchor_weight).abs() <= self.tolerance => {
                now.duration_since(since) >= self.hold
            }
            _ => {
                self.anchor = Some((weight, now));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker(tolerance: f64, hold_ms: u64) -> StabilityTracker {
        StabilityTracker::new(&StabilityConfig {
            tolerance,
            hold_ms,
        })
    }

    #[test]
    fn becomes_stable_only_after_hold_time() {
        let mut t = tracker(0.05, 500);
        let t0 = Instant::now();
        assert!(!t.update(10.0, t0));
        assert!(!t.update(10.01, t0 + Duration::from_millis(300)));
        assert!(t.update(10.0, t0 + Duration::from_millis(520)));
    }

    #[test]
    fn wobble_beyond_tolerance_restarts_the_clock() {
        let mut t = tracker(0.05, 500);
        let t0 = Instant::now();
        assert!(!t.update(10.0, t0));
        // Lonjakan melebihi toleransi → jangkar baru, waktu mulai dari nol lagi.
        assert!(!t.update(12.0, t0 + Duration::from_millis(400)));
        assert!(!t.update(12.0, t0 + Duration::from_millis(600)));
        assert!(t.update(12.0, t0 + Duration::from_millis(950)));
    }

    #[test]
    fn zero_tolerance_requires_exact_match() {
        let mut t = tracker(0.0, 100);
        let t0 = Instant::now();
        assert!(!t.update(5.0, t0));
        // Selisih sekecil apa pun melewati toleransi 0 → jam mulai dari nol lagi.
        assert!(!t.update(5.0001, t0 + Duration::from_millis(200)));
        assert!(t.update(5.0001, t0 + Duration::from_millis(400)));
    }

    #[test]
    fn reset_forgets_previous_anchor() {
        let mut t = tracker(0.05, 100);
        let t0 = Instant::now();
        assert!(!t.update(5.0, t0));
        assert!(t.update(5.0, t0 + Duration::from_millis(200)));
        t.reset();
        assert!(!t.update(5.0, t0 + Duration::from_millis(300)));
    }
}
