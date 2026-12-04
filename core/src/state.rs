//! Keadaan bersama antara pembaca serial, simulator, server HTTP, dan GUI.
//!
//! Satu tempat menyimpan bacaan terakhir, sehingga ketiga konsumen melihat angka yang
//! sama persis. `Condvar` dipakai supaya `/api/wait` bisa menunggu bacaan berikutnya tanpa
//! polling cepat di sisi klien.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// `VERSION` is defined once, in `config`, where `build.rs` injects it from the VERSION file.
pub use crate::config::VERSION;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Reading {
    pub weight: f64,
    pub unit: String,
    pub stable: bool,
    pub raw: String,
    /// "serial" | "simulator" | "none"
    pub source: String,
    /// Waktu baca, RFC3339 dengan zona waktu lokal.
    pub at: String,
    /// Naik satu setiap bacaan baru — dipakai `/api/wait?since=`.
    pub seq: u64,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            weight: 0.0,
            unit: "kg".into(),
            stable: false,
            raw: String::new(),
            source: "none".into(),
            at: String::new(),
            seq: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub reading: Reading,
    pub serial_open: bool,
    /// The operator closed the port on purpose. Tells the GUI which way the toggle points, and
    /// tells the supervisor to leave the reader alone instead of healing it back on.
    pub serial_paused: bool,
    pub simulator_active: bool,
    pub port: String,
    pub frames: u64,
    pub restarts: u64,
    pub last_frame_age_ms: Option<u64>,
    pub last_error: Option<String>,
    pub parser_ok: bool,
    pub uptime_s: u64,
    pub http_addr: String,
    pub lan_enabled: bool,
}

struct Inner {
    reading: Reading,
    serial_open: bool,
    serial_paused: bool,
    simulator_active: bool,
    port: String,
    frames: u64,
    restarts: u64,
    last_frame: Option<Instant>,
    last_error: Option<String>,
    parser_ok: bool,
    started: Instant,
    http_addr: String,
    lan_enabled: bool,
}

pub struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                reading: Reading::default(),
                serial_open: false,
                serial_paused: false,
                simulator_active: false,
                port: String::new(),
                frames: 0,
                restarts: 0,
                last_frame: None,
                last_error: None,
                parser_ok: true,
                started: Instant::now(),
                http_addr: String::new(),
                lan_enabled: false,
            }),
            cv: Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // Mutex ini hanya dijaga untuk beberapa mikrodetik; kalau sampai poisoned berarti
        // ada panic di thread lain, dan meneruskan dengan data apa adanya lebih baik
        // daripada mematikan jembatan timbangan.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Catat bacaan baru dari serial maupun simulator.
    pub fn publish(&self, weight: f64, unit: &str, stable: bool, raw: &str, source: &str) {
        let mut inner = self.lock();
        inner.reading = Reading {
            weight,
            unit: unit.to_string(),
            stable,
            raw: raw.to_string(),
            source: source.to_string(),
            at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            seq: inner.reading.seq + 1,
        };
        inner.last_frame = Some(Instant::now());
        inner.frames += 1;
        inner.last_error = None;
        drop(inner);
        self.cv.notify_all();
    }

    pub fn set_serial(&self, open: bool, port: &str) {
        let mut inner = self.lock();
        inner.serial_open = open;
        inner.port = port.to_string();
        if open {
            inner.last_frame = Some(Instant::now());
        }
    }

    pub fn set_parser_ok(&self, ok: bool) {
        self.lock().parser_ok = ok;
    }

    /// Operator closed the port, or opened it again.
    ///
    /// Kept apart from `serial_open` because the two answer different questions: `serial_open`
    /// means "a handle is held right now", this one means "nobody is supposed to hold it". Without
    /// the distinction the supervisor heals the reader back in one tick and a Disconnect button
    /// looks like it does nothing.
    pub fn set_serial_paused(&self, paused: bool) {
        self.lock().serial_paused = paused;
    }

    /// Simulator aktif atau tidak. Disimpan terpisah dari `reading.source` supaya
    /// status tidak tetap "SIMULATOR" hanya karena bacaan terakhir berasal dari sana.
    pub fn set_simulator(&self, active: bool) {
        self.lock().simulator_active = active;
    }

    /// Buang bacaan terakhir, mis. saat sumber data berganti.
    pub fn clear_reading(&self) {
        self.lock().reading = Reading::default();
    }

    pub fn set_error(&self, message: impl Into<String>) {
        let mut inner = self.lock();
        inner.last_error = Some(message.into());
        inner.serial_open = false;
    }

    pub fn clear_error(&self) {
        self.lock().last_error = None;
    }

    pub fn note_restart(&self) {
        self.lock().restarts += 1;
    }

    /// Dicatat saat server HTTP hidup (atau berubah port/alamat).
    pub fn set_http(&self, addr: &str, lan_enabled: bool) {
        let mut inner = self.lock();
        inner.http_addr = addr.to_string();
        inner.lan_enabled = lan_enabled;
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        Snapshot {
            reading: inner.reading.clone(),
            serial_open: inner.serial_open,
            serial_paused: inner.serial_paused,
            simulator_active: inner.simulator_active,
            port: inner.port.clone(),
            frames: inner.frames,
            restarts: inner.restarts,
            last_frame_age_ms: inner
                .last_frame
                .map(|t| t.elapsed().as_millis().min(u64::MAX as u128) as u64),
            last_error: inner.last_error.clone(),
            parser_ok: inner.parser_ok,
            uptime_s: inner.started.elapsed().as_secs(),
            http_addr: inner.http_addr.clone(),
            lan_enabled: inner.lan_enabled,
        }
    }

    /// Tunggu bacaan dengan `seq` lebih besar dari `since`. `None` = waktu habis.
    pub fn wait_for_newer(&self, since: u64, timeout: Duration) -> Option<Reading> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            if inner.reading.seq > since {
                return Some(inner.reading.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(inner, left)
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_bumps_seq_and_clears_error() {
        let shared = Shared::new();
        shared.set_error("port tertutup");
        assert!(shared.snapshot().last_error.is_some());
        assert_eq!(shared.snapshot().reading.seq, 0);

        shared.publish(12.5, "kg", true, "ST,GS,+0012.5 kg", "serial");
        let snap = shared.snapshot();
        assert_eq!(snap.reading.weight, 12.5);
        assert_eq!(snap.reading.seq, 1);
        assert!(snap.reading.stable);
        assert_eq!(snap.reading.source, "serial");
        assert_eq!(snap.frames, 1);
        assert!(snap.last_error.is_none(), "bacaan sah menghapus error lama");
        assert!(snap.last_frame_age_ms.is_some());
        assert!(!snap.reading.at.is_empty());
    }

    #[test]
    fn wait_for_newer_returns_immediately_when_seq_already_ahead() {
        let shared = Shared::new();
        shared.publish(1.0, "kg", true, "x", "serial");
        let got = shared.wait_for_newer(0, Duration::from_millis(50));
        assert_eq!(got.map(|r| r.weight), Some(1.0));
    }

    #[test]
    fn wait_for_newer_times_out_without_new_reading() {
        let shared = Shared::new();
        shared.publish(1.0, "kg", true, "x", "serial");
        assert!(shared.wait_for_newer(1, Duration::from_millis(80)).is_none());
    }

    #[test]
    fn wait_for_newer_wakes_up_when_published_from_another_thread() {
        let shared = Shared::new();
        let writer = shared.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            writer.publish(7.25, "kg", false, "raw", "serial");
        });
        let got = shared.wait_for_newer(0, Duration::from_millis(2_000));
        assert_eq!(got.map(|r| r.weight), Some(7.25));
    }

    #[test]
    fn set_serial_tracks_connection_state() {
        let shared = Shared::new();
        shared.set_serial(true, "COM3");
        let snap = shared.snapshot();
        assert!(snap.serial_open);
        assert_eq!(snap.port, "COM3");
        shared.set_error("kabel lepas");
        assert!(!shared.snapshot().serial_open);
    }

    #[test]
    fn simulator_state_does_not_depend_on_the_last_reading() {
        let shared = Shared::new();
        shared.publish(12.0, "kg", true, "x", "simulator");
        shared.set_simulator(true);
        assert!(shared.snapshot().simulator_active);

        shared.set_simulator(false);
        shared.clear_reading();
        let snap = shared.snapshot();
        assert!(!snap.simulator_active);
        assert_eq!(snap.reading.source, "none");
        assert_eq!(snap.reading.weight, 0.0);
    }

    #[test]
    fn restart_counter_increments() {
        let shared = Shared::new();
        shared.note_restart();
        shared.note_restart();
        assert_eq!(shared.snapshot().restarts, 2);
    }
}
