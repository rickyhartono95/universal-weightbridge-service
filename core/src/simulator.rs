//! Simulator timbangan.
//!
//! Tujuannya bukan sekadar "angka acak": alur yang dihasilkan harus menyerupai proses
//! menimbang sungguhan — naik bertahap, goncang sedikit, stabil di angka target, lalu
//! turun ke nol — supaya aplikasi web bisa diuji untuk kasus "belum stabil", "stabil",
//! dan "kosong" tanpa membutuhkan truk dan timbangan.

use crate::config::SimulatorConfig;
use crate::logging::Logger;
use crate::state::Shared;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(seed | 1)
    }

    /// xorshift64 — cukup untuk goncangan kosmetik, tanpa menambah dependensi.
    fn next_f64(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x % 1_000_000) as f64 / 1_000_000.0
    }

    fn jitter(&mut self, amount: f64) -> f64 {
        if amount <= 0.0 {
            return 0.0;
        }
        (self.next_f64() * 2.0 - 1.0) * amount
    }
}

/// Jalankan simulator sampai `stop` diset.
pub fn spawn(
    shared: Arc<Shared>,
    logger: Arc<Logger>,
    cfg: SimulatorConfig,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut rng = Rng::new();
        let interval = Duration::from_millis(cfg.interval_ms);
        let hold = Duration::from_millis(cfg.hold_ms);
        let zero_pause = Duration::from_millis(cfg.zero_pause_ms);
        logger.info(format!(
            "simulator aktif: target {:.3} {}, langkah {:.3}, interval {} ms",
            cfg.target, "kg", cfg.ramp_step, cfg.interval_ms
        ));

        while !stop.load(Ordering::Relaxed) {
            // 1. Diam di nol.
            publish_zero(&shared, &mut rng, cfg.jitter);
            if sleep_interruptible(interval, zero_pause, &stop) {
                break;
            }

            // 2. Naik bertahap ke target.
            let mut weight: f64 = 0.0;
            while weight < cfg.target && !stop.load(Ordering::Relaxed) {
                weight = (weight + cfg.ramp_step).min(cfg.target);
                let shown = (weight + rng.jitter(cfg.jitter)).max(0.0);
                publish(&shared, shown, false);
                if sleep_interruptible(interval, interval, &stop) {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }

            // 3. Tahan stabil di target.
            let hold_start = std::time::Instant::now();
            while hold_start.elapsed() < hold && !stop.load(Ordering::Relaxed) {
                let shown = (cfg.target + rng.jitter(cfg.jitter * 0.5)).max(0.0);
                publish(&shared, shown, true);
                if sleep_interruptible(interval, interval, &stop) {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }

            // 4. Turun ke nol lagi.
            let mut weight = cfg.target;
            while weight > 0.0 && !stop.load(Ordering::Relaxed) {
                weight = (weight - cfg.ramp_step).max(0.0);
                publish(&shared, weight, weight == 0.0);
                if sleep_interruptible(interval, interval, &stop) {
                    break;
                }
            }
        }

        logger.info("simulator berhenti");
    })
}

fn publish(shared: &Shared, weight: f64, stable: bool) {
    let raw = format!("SIM,GS,{weight:+.3} kg");
    shared.publish(round3(weight), "kg", stable, &raw, "simulator");
}

fn publish_zero(shared: &Shared, rng: &mut Rng, jitter: f64) {
    let berat = rng.jitter(jitter).abs();
    publish(shared, berat, true);
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Tidur `step` berulang sampai total `total`, berhenti lebih awal bila `stop` diset.
/// Kembalikan `true` bila dihentikan.
fn sleep_interruptible(step: Duration, total: Duration, stop: &AtomicBool) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < total {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        std::thread::sleep(step.min(total.saturating_sub(started.elapsed())));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulator_produces_a_weighing_cycle() {
        let shared = Shared::new();
        let dir = std::env::temp_dir().join(format!("wb-sim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.join("sim.log"));

        let cfg = SimulatorConfig {
            enabled: true,
            target: 5.0,
            ramp_step: 2.5,
            interval_ms: 20,
            jitter: 0.0,
            hold_ms: 100,
            zero_pause_ms: 60,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn(shared.clone(), logger, cfg, stop.clone());

        // Tunggu sampai simulator pernah menyentuh target.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut reached_target = false;
        while std::time::Instant::now() < deadline {
            let snap = shared.snapshot();
            if snap.reading.source == "simulator" && snap.reading.weight >= 5.0 {
                reached_target = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert!(reached_target, "simulator tidak pernah mencapai target");
        assert!(shared.snapshot().frames > 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn simulator_stops_promptly_when_asked() {
        let shared = Shared::new();
        let logger = Logger::new(std::env::temp_dir().join("wb-sim-stop.log"));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn(shared, logger, SimulatorConfig::default(), stop.clone());
        std::thread::sleep(Duration::from_millis(80));
        stop.store(true, Ordering::Relaxed);
        let started = std::time::Instant::now();
        handle.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2), "berhenti terlalu lama");
    }
}
