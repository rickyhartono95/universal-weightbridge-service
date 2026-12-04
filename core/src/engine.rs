//! Pengawas seluruh bagian program.
//!
//! Satu thread memegang kendali atas tiga pekerja: pembaca serial, simulator, dan server
//! HTTP. Tugasnya dua — menerapkan perubahan konfigurasi tanpa menjalankan ulang aplikasi,
//! dan menghidupkan kembali pekerja yang mati tanpa diketahui (inilah "restart service
//! jika hang" yang diminta: yang di-restart adalah bagian yang bermasalah, bukan seluruh
//! program, sehingga koneksi web yang sedang berjalan tidak ikut terputus).

use crate::config::Config;
use crate::logging::Logger;
use crate::state::Shared;
use crate::{http_api, serial_worker, simulator};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Debug)]
pub enum Command {
    /// Nyalakan/matikan simulator, boleh sekaligus mengubah target berat.
    SetSimulator { enabled: bool, target: Option<f64> },
    /// Terapkan konfigurasi baru (dari GUI atau dari `POST /api/config`).
    ApplyConfig(Box<Config>),
    /// Simpan konfigurasi tanpa menghidupkan ulang pekerja. Dipakai untuk pengaturan yang
    /// hanya menyangkut tampilan (tema, tray): mengubah tema tidak boleh membuat port
    /// serial tertutup sesaat.
    SaveConfigOnly(Box<Config>),
    /// Buka ulang port & server tanpa mengubah konfigurasi.
    Restart,
    /// The operator opened or closed the port on purpose.
    ///
    /// Different from `Restart` in intent: closing is a manual hold. The supervisor heals a reader
    /// that died on its own, so without this flag a Disconnect button would come back on within one
    /// supervisor tick and look broken.
    SetSerial { enabled: bool },
}

struct Children {
    serial_stop: Option<Arc<AtomicBool>>,
    serial: Option<JoinHandle<()>>,
    sim_stop: Option<Arc<AtomicBool>>,
    sim: Option<JoinHandle<()>>,
    http_stop: Option<Arc<AtomicBool>>,
    http: Option<JoinHandle<()>>,
}

impl Children {
    fn stop_serial(&mut self) {
        if let Some(stop) = self.serial_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.serial.take() {
            let _ = handle.join();
        }
    }

    fn stop_sim(&mut self) {
        if let Some(stop) = self.sim_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.sim.take() {
            let _ = handle.join();
        }
    }

    fn stop_http(&mut self) {
        if let Some(stop) = self.http_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.http.take() {
            let _ = handle.join();
        }
    }

    fn stop_all(&mut self) {
        self.stop_serial();
        self.stop_sim();
        self.stop_http();
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    logger: Arc<Logger>,
    config: Arc<Mutex<Config>>,
    tx: Sender<Command>,
    stop: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
    config_path: PathBuf,
}

impl Engine {
    pub fn start(config_path: PathBuf, logger: Arc<Logger>) -> Engine {
        let cfg = match Config::load(&config_path) {
            Ok(cfg) => cfg,
            Err(err) => {
                logger.error(format!("{err} — using default settings"));
                Config::default()
                    .normalized()
                    .with_stored_security(&config_path)
            }
        };
        logger.info(format!(
            "weightbridge v{} · configuration {}",
            crate::state::VERSION,
            config_path.display()
        ));

        let shared = Shared::new();
        let config = Arc::new(Mutex::new(cfg.clone()));
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut children = Children {
            serial_stop: None,
            serial: None,
            sim_stop: None,
            sim: None,
            http_stop: None,
            http: None,
        };
        start_children(&mut children, &shared, &logger, &config, &cfg, &tx, true);

        let supervisor = {
            let shared = shared.clone();
            let logger = logger.clone();
            let config = config.clone();
            let stop = stop.clone();
            let config_path = config_path.clone();
            let tx = tx.clone();
            let mut cfg = cfg;
            std::thread::spawn(move || {
                let mut http_failures: u32 = 0;
                // Closed by the operator on purpose. Survives until someone opens it again, until
                // settings are applied, or until Restart is pressed.
                let mut serial_paused = false;
                while !stop.load(Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(400)) {
                        Ok(Command::SetSimulator { enabled, target }) => {
                            cfg.simulator.enabled = enabled;
                            if let Some(target) = target {
                                cfg.simulator.target = target;
                            }
                            logger.info(format!(
                                "simulator {} (target {:.3})",
                                if enabled { "started" } else { "stopped" },
                                cfg.simulator.target
                            ));
                            if enabled {
                                children.stop_serial();
                            } else if !serial_paused {
                                // A port the operator closed must not reopen just because the
                                // simulator was switched off.
                                spawn_serial(&mut children, &shared, &logger, &cfg);
                            }
                            restart_simulator(&mut children, &shared, &logger, &config, &cfg);
                            if let Ok(mut guard) = config.lock() {
                                *guard = cfg.clone();
                            }
                        }
                        Ok(Command::ApplyConfig(new_cfg)) => {
                            let new_cfg = new_cfg.normalized();
                            // Applying settings is an explicit "run it like this", so it also
                            // releases a port the operator had closed by hand.
                            serial_paused = false;
                            shared.set_serial_paused(false);
                            if let Err(err) = new_cfg.save(&config_path) {
                                logger.error(&err);
                            } else {
                                logger.info(format!("configuration saved to {}", config_path.display()));
                            }
                            if let Ok(mut guard) = config.lock() {
                                *guard = new_cfg.clone();
                            }
                            // Server HTTP hanya disentuh bila alamat/port/CORS berubah.
                            // Mengubah baud rate atau pola frame tidak boleh memutus
                            // koneksi aplikasi web yang sedang memantau timbangan.
                            let http_berubah = cfg.http != new_cfg.http
                                || children.http.is_none();
                            cfg = new_cfg;
                            children.stop_serial();
                            children.stop_sim();
                            if http_berubah {
                                children.stop_http();
                            }
                            start_children(&mut children, &shared, &logger, &config, &cfg, &tx, http_berubah);
                        }
                        Ok(Command::SaveConfigOnly(new_cfg)) => {
                            let new_cfg = new_cfg.normalized();
                            if let Err(err) = new_cfg.save(&config_path) {
                                logger.error(&err);
                            }
                            if let Ok(mut guard) = config.lock() {
                                *guard = new_cfg.clone();
                            }
                            cfg = new_cfg;
                        }
                        Ok(Command::Restart) => {
                            logger.info("restart requested");
                            // Restart means "make it work again", so it also lifts a manual
                            // hold — otherwise the button would do nothing on a closed port.
                            serial_paused = false;
                            shared.set_serial_paused(false);
                            children.stop_all();
                            start_children(&mut children, &shared, &logger, &config, &cfg, &tx, true);
                            shared.note_restart();
                        }
                        Ok(Command::SetSerial { enabled }) => {
                            serial_paused = !enabled;
                            shared.set_serial_paused(serial_paused);

                            if enabled {
                                if cfg.simulator.enabled {
                                    logger.warn(
                                        "port not opened: the simulator is running and owns the reading",
                                    );
                                } else {
                                    logger.info(format!("port opened by operator: '{}'", cfg.serial.port));
                                    children.stop_serial();
                                    spawn_serial(&mut children, &shared, &logger, &cfg);
                                }
                            } else {
                                logger.info("port closed by operator");
                                children.stop_serial();
                                // The last frame is no longer being refreshed; publishing a zero
                                // keeps a stale number from reading as a live weigh.
                                shared.publish(0.0, &cfg.parser.unit, false, "", "none");
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }

                    // Pekerja yang mati tanpa diminta dihidupkan lagi. Kalau thread-nya
                    // selesai sendiri (port hilang total, pola salah), ini yang membuat
                    // jembatan pulih tanpa perlu disentuh manusia.
                    if children.serial.as_ref().is_some_and(|h| h.is_finished()) {
                        children.serial = None;
                        children.serial_stop = None;
                        if shared.snapshot().parser_ok {
                            logger.warn("serial reader stopped on its own — restarting");
                            spawn_serial(&mut children, &shared, &logger, &cfg);
                            shared.note_restart();
                        }
                        // Pola salah bukan keadaan yang bisa pulih sendiri: menghidupkan
                        // ulang hanya akan mengulang kegagalan yang sama. Biarkan berhenti
                        // sampai pengguna memperbaiki polanya (ApplyConfig).
                    }
                    // Server HTTP yang mati (mis. port sempat direbut program lain) dicoba
                    // dinyalakan lagi; tanpa ini jembatan tetap "hidup" tetapi tidak bisa
                    // dihubungi sampai ada orang yang mengubah konfigurasi.
                    if children.http.as_ref().map_or(true, |h| h.is_finished()) {
                        children.http = None;
                        children.http_stop = None;
                        match spawn_http_server(&mut children, &shared, &logger, &config, &cfg, &tx) {
                            Ok(()) => {
                                shared.clear_error();
                                http_failures = 0;
                            }
                            Err(err) => {
                                http_failures += 1;
                                if http_failures == 1 || http_failures % 20 == 0 {
                                    logger.error(format!(
                                        "HTTP server could not start (attempt {http_failures}): {err}"
                                    ));
                                }
                                shared.set_error(format!("HTTP server failed: {err}"));
                            }
                        }
                    }

                    if cfg.simulator.enabled && children.sim.as_ref().is_some_and(|h| h.is_finished()) {
                        logger.warn("simulator stopped on its own — restarting");
                        restart_simulator(&mut children, &shared, &logger, &config, &cfg);
                    }
                }
                children.stop_all();
            })
        };

        Engine {
            shared,
            logger,
            config,
            tx,
            stop,
            supervisor: Some(supervisor),
            config_path,
        }
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    pub fn logger(&self) -> Arc<Logger> {
        self.logger.clone()
    }

    pub fn config(&self) -> Arc<Mutex<Config>> {
        self.config.clone()
    }

    pub fn config_path(&self) -> &PathBuf {
        &self.config_path
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    /// Salinan pengirim perintah. Dipakai tray, yang harus bisa bertindak walau jendela
    /// sedang disembunyikan (saat itu `update()` tidak pernah dipanggil).
    pub fn sender(&self) -> Sender<Command> {
        self.tx.clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.supervisor.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start_children(
    children: &mut Children,
    shared: &Arc<Shared>,
    logger: &Arc<Logger>,
    config: &Arc<Mutex<Config>>,
    cfg: &Config,
    tx: &Sender<Command>,
    spawn_http: bool,
) {
    // Mode uji: simulator mengambil alih. Port serial tidak dibaca selama simulator aktif
    // supaya angka tidak bergantian antara dua sumber (yang membuat aplikasi web menerima
    // berat yang kadang nyata, kadang buatan).
    if cfg.simulator.enabled {
        children.stop_serial();
    } else {
        spawn_serial(children, shared, logger, cfg);
    }

    if cfg.simulator.enabled {
        restart_simulator(children, shared, logger, config, cfg);
    } else {
        children.stop_sim();
        shared.publish(0.0, &cfg.parser.unit, false, "", "none");
    }

    if !spawn_http {
        return;
    }

    if let Err(err) = spawn_http_server(children, shared, logger, config, cfg, tx) {
        logger.error(format!("HTTP server failed: {err}"));
        shared.set_error(format!("HTTP server failed: {err}"));
        shared.set_http("", cfg.http.lan_enabled);
    }
}

/// Menyalakan server HTTP dan mencatat hasilnya. Dipakai saat start maupun saat mencoba
/// memulihkan server yang mati (mis. port sempat dipakai program lain).
fn spawn_http_server(
    children: &mut Children,
    shared: &Arc<Shared>,
    logger: &Arc<Logger>,
    config: &Arc<Mutex<Config>>,
    cfg: &Config,
    tx: &Sender<Command>,
) -> Result<(), String> {
    let (addr, stop, handle) = http_api::spawn(
        shared.clone(),
        config.clone(),
        tx.clone(),
        logger.clone(),
        cfg.http.clone(),
    )?;
    shared.set_http(&addr, cfg.http.lan_enabled);
    children.http_stop = Some(stop);
    children.http = Some(handle);
    logger.info(format!(
        "HTTP listening on http://{addr} ({})",
        if cfg.http.lan_enabled {
            "LAN accessible"
        } else {
            "this computer only"
        }
    ));
    Ok(())
}

fn spawn_serial(
    children: &mut Children,
    shared: &Arc<Shared>,
    logger: &Arc<Logger>,
    cfg: &Config,
) {
    let stop = Arc::new(AtomicBool::new(false));
    let handle = serial_worker::spawn(shared.clone(), logger.clone(), cfg.clone(), stop.clone());
    children.serial_stop = Some(stop);
    children.serial = Some(handle);
}

fn restart_simulator(
    children: &mut Children,
    shared: &Arc<Shared>,
    logger: &Arc<Logger>,
    _config: &Arc<Mutex<Config>>,
    cfg: &Config,
) {
    if let Some(stop) = children.sim_stop.take() {
        stop.store(true, Ordering::Relaxed);
    }
    if let Some(handle) = children.sim.take() {
        let _ = handle.join();
    }
    shared.set_simulator(cfg.simulator.enabled);
    if cfg.simulator.enabled {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = simulator::spawn(shared.clone(), logger.clone(), cfg.simulator.clone(), stop.clone());
        children.sim_stop = Some(stop);
        children.sim = Some(handle);
    } else {
        // Bacaan terakhir berasal dari simulator; jangan biarkan angka palsu itu
        // terus tampil seolah-olah datang dari timbangan.
        shared.clear_reading();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HttpConfig;
    use std::io::{Read, Write};

    fn free_port() -> u16 {
        // tiny_http tidak menerima port 0 untuk konfigurasi, jadi cari port kosong
        // dengan mengikat socket sementara lalu melepasnya.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    fn http_get(addr: &str, path: &str) -> String {
        let mut stream = std::net::TcpStream::connect(addr).expect("konek");
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes())
            .unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        raw
    }

    fn http_post(addr: &str, path: &str, body: &str) -> String {
        let mut stream = std::net::TcpStream::connect(addr).expect("konek");
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream
            .write_all(
                format!(
                    "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        raw
    }

    /// Closing the port is a HOLD, not an event.
    ///
    /// The supervisor heals a reader that died on its own within one tick (400 ms). A Disconnect
    /// button that only stopped the thread would therefore look like it did nothing: the reader
    /// would be back before the operator let go of the mouse. This pins the behaviour that makes
    /// the button real — while closed, the reader is not respawned, and the weight is not left
    /// looking fresh.
    #[test]
    fn closing_the_port_holds_it_shut_until_someone_opens_it() {
        let dir = std::env::temp_dir().join(format!("wb-engine-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("engine.log");
        let logger = Logger::new(log_path.clone());
        let path = dir.join("weightbridge.config.json");

        let mut cfg = Config::default();
        cfg.http.port = free_port();
        cfg.save(&path).unwrap();

        let mut engine = Engine::start(path.clone(), logger.clone());
        let shared = engine.shared();
        let addr = format!("127.0.0.1:{}", cfg.http.port);

        // Tunggu server HTTP siap sebelum menembaknya.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if std::net::TcpStream::connect(&addr).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let reader_starts = || {
            std::fs::read_to_string(&log_path)
                .unwrap_or_default()
                .matches("serial reader started")
                .count()
        };

        // The reader logs from inside its own thread, so its line can land a moment after the
        // listener is up; wait for it instead of racing it.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && reader_starts() == 0 {
            std::thread::sleep(Duration::from_millis(50));
        }

        let awal = reader_starts();
        assert!(awal >= 1, "pembaca serial tidak pernah start");

        let response = http_post(&addr, "/api/serial", r#"{"enabled":false}"#);
        assert!(response.contains("202"), "respons tak terduga: {response:?}");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && !shared.snapshot().serial_paused {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(shared.snapshot().serial_paused, "status pause tidak tercatat");

        // Beberapa kali tick supervisor: penanda harus bertahan dan pembaca tidak boleh hidup lagi.
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(shared.snapshot().serial_paused, "hold dilepas sendiri oleh supervisor");
        assert_eq!(
            reader_starts(),
            awal,
            "pembaca dihidupkan lagi padahal port ditutup operator"
        );
        assert_eq!(
            shared.snapshot().reading.source,
            "none",
            "bacaan lama tidak boleh tampil seolah masih segar"
        );
        assert!(!shared.snapshot().serial_open);

        // Dan Connect harus benar-benar membuka lagi.
        let response = http_post(&addr, "/api/serial", r#"{"enabled":true}"#);
        assert!(response.contains("202"), "respons tak terduga: {response:?}");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && shared.snapshot().serial_paused {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!shared.snapshot().serial_paused, "port tidak dibuka lagi");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && reader_starts() == awal {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(reader_starts() > awal, "pembaca tidak dijalankan ulang setelah Connect");

        engine.stop();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// While the simulator runs, opening the port must be refused, not silently ignored.
    ///
    /// The engine stops the serial reader on purpose when simulation starts, to keep real and
    /// synthetic weight from alternating. A `202 Accepted` for a request that cannot happen is a
    /// lie a polling client has no way to see; the API answers 409 with the reason instead.
    #[test]
    fn the_port_cannot_be_opened_while_the_simulator_runs() {
        let dir = std::env::temp_dir().join(format!("wb-engine-simport-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("engine.log");
        let logger = Logger::new(log_path.clone());
        let path = dir.join("weightbridge.config.json");

        let mut cfg = Config::default();
        cfg.http.port = free_port();
        cfg.save(&path).unwrap();

        let mut engine = Engine::start(path.clone(), logger.clone());
        let shared = engine.shared();
        let addr = format!("127.0.0.1:{}", cfg.http.port);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && std::net::TcpStream::connect(&addr).is_err() {
            std::thread::sleep(Duration::from_millis(100));
        }

        engine.send(Command::SetSimulator {
            enabled: true,
            target: None,
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && !shared.snapshot().simulator_active {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(shared.snapshot().simulator_active, "simulator tidak menyala");

        let response = http_post(&addr, "/api/serial", r#"{"enabled":true}"#);
        assert!(
            response.contains("409"),
            "permintaan membuka port saat simulator hidup harus ditolak: {response:?}"
        );
        assert!(
            !shared.snapshot().serial_paused,
            "penolakan tidak boleh ikut mengubah status tahanan port"
        );

        // Mematikan simulator mengembalikan bacaan ke port serial, jadi tombol Connect pun kembali
        // berarti. Periksa lewat API bahwa permintaan yang sama sekarang diterima.
        engine.send(Command::SetSimulator {
            enabled: false,
            target: None,
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && shared.snapshot().simulator_active {
            std::thread::sleep(Duration::from_millis(50));
        }

        let response = http_post(&addr, "/api/serial", r#"{"enabled":true}"#);
        assert!(
            response.contains("202"),
            "setelah simulator mati, membuka port harus diterima: {response:?}"
        );

        engine.stop();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn engine_starts_and_serves_http_then_stops_cleanly() {
        let dir = std::env::temp_dir().join(format!("wb-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.join("engine.log"));
        let path = dir.join("weightbridge.config.json");

        let port = free_port();
        let mut cfg = Config::default();
        cfg.http = HttpConfig {
            lan_enabled: false,
            port,
            cors_origin: "*".into(),
        };
        cfg.save(&path).unwrap();

        let mut engine = Engine::start(path.clone(), logger.clone());
        let addr = format!("127.0.0.1:{port}");

        // Server HTTP dinyalakan oleh supervisor; beri waktu singkat lalu tanya.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut response = String::new();
        while std::time::Instant::now() < deadline {
            if let Ok(raw) = std::net::TcpStream::connect(&addr).map(|_| http_get(&addr, "/api/health")) {
                if raw.contains("\"version\"") {
                    response = raw;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        assert!(response.contains("200 OK"), "respons tak terduga: {response:?}");
        assert!(response.contains("\"parser_ok\":true"), "{response:?}");
        assert!(engine.config().lock().unwrap().http.port == port);

        engine.stop();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_only_command_persists_without_restarting_workers() {
        let dir = std::env::temp_dir().join(format!("wb-engine-saveonly-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.join("engine.log"));
        let path = dir.join("weightbridge.config.json");

        let mut cfg = Config::default();
        cfg.http.port = free_port();
        cfg.save(&path).unwrap();

        let mut engine = Engine::start(path.clone(), logger.clone());
        let shared = engine.shared();
        shared.publish(1.0, "kg", true, "x", "serial");
        let frame_awal = shared.snapshot().frames;
        let restart_awal = shared.snapshot().restarts;

        let mut baru = cfg.clone();
        baru.ui.theme = "terang".into();
        engine.send(Command::SaveConfigOnly(Box::new(baru)));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut tersimpan = false;
        while std::time::Instant::now() < deadline {
            if Config::load(&path).map(|c| c.ui.theme == "terang").unwrap_or(false) {
                tersimpan = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        assert!(tersimpan, "pengaturan tampilan tidak tersimpan");
        // Pekerja tidak boleh ikut dihidupkan ulang hanya karena tema berubah.
        assert_eq!(shared.snapshot().restarts, restart_awal);
        assert_eq!(shared.snapshot().frames, frame_awal);

        engine.stop();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn apply_config_command_persists_new_settings() {
        let dir = std::env::temp_dir().join(format!("wb-engine-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.join("engine.log"));
        let path = dir.join("weightbridge.config.json");

        let mut cfg = Config::default();
        cfg.http.port = free_port();
        cfg.save(&path).unwrap();

        let mut engine = Engine::start(path.clone(), logger.clone());

        let mut baru = cfg.clone();
        baru.serial.baud_rate = 19_200;
        baru.framing.mode = "crlf".into();
        engine.send(Command::ApplyConfig(Box::new(baru)));

        // Tunggu sampai supervisor menulis berkas.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut tersimpan = None;
        while std::time::Instant::now() < deadline {
            if let Ok(cfg_disk) = Config::load(&path) {
                if cfg_disk.serial.baud_rate == 19_200 && cfg_disk.framing.mode == "crlf" {
                    tersimpan = Some(cfg_disk);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        assert!(tersimpan.is_some(), "konfigurasi baru tidak tersimpan ke disk");
        engine.stop();
        std::fs::remove_dir_all(&dir).ok();
    }
}
