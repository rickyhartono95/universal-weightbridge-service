//! Uji ujung-ke-ujung: konfigurasi → mesin → simulator → HTTP.
//!
//! Yang diuji di sini adalah rantai yang benar-benar dipakai di lapangan: simulator
//! menghasilkan frame, mesin mempublikasikannya ke keadaan bersama, dan server HTTP
//! menyajikannya lewat socket sungguhan. Tidak ada port serial yang dibutuhkan.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use weighbridge_core::config::{Config, HttpConfig};
use weighbridge_core::engine::{Command, Engine};
use weighbridge_core::{Logger, Shared};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn http_get(addr: &str, path: &str) -> Option<String> {
    let mut stream = std::net::TcpStream::connect(addr).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes())
        .ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    Some(raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string())
}

fn http_post(addr: &str, path: &str, body: &str, password: Option<&str>) -> Option<(u16, String)> {
    let mut stream = std::net::TcpStream::connect(addr).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(password) = password {
        request.push_str(&format!("X-Bridge-Password: {password}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())?;
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string();
    Some((status, body))
}

#[test]
fn simulator_drives_http_endpoint_end_to_end() {
    let dir = std::env::temp_dir().join(format!("wb-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let logger = Logger::new(dir.join("e2e.log"));
    let config_path = dir.join("weightbridge.config.json");

    let port = free_port();
    let mut cfg = Config::default();
    cfg.http = HttpConfig {
        lan_enabled: false,
        port,
        cors_origin: "*".into(),
    };
    cfg.simulator.enabled = true;
    cfg.simulator.target = 5.0;
    cfg.simulator.ramp_step = 2.5;
    cfg.simulator.interval_ms = 30;
    cfg.simulator.jitter = 0.0;
    cfg.simulator.hold_ms = 400;
    cfg.simulator.zero_pause_ms = 50;
    cfg = cfg.normalized();
    cfg.save(&config_path).unwrap();

    let mut engine = Engine::start(config_path.clone(), logger.clone());
    let addr = format!("127.0.0.1:{port}");

    // Tunggu server siap.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && http_get(&addr, "/api/health").is_none() {
        std::thread::sleep(Duration::from_millis(100));
    }

    // Tunggu sampai simulator benar-benar mendorong angka ke endpoint.
    let mut melihat_berat = false;
    let mut melihat_stabil = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !(melihat_berat && melihat_stabil) {
        if let Some(body) = http_get(&addr, "/api/weight") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                if v["source"] == "simulator" && v["weight"].as_f64().unwrap_or(0.0) > 0.0 {
                    melihat_berat = true;
                }
                if v["stable"] == true && v["weight"].as_f64().unwrap_or(0.0) >= 5.0 {
                    melihat_stabil = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    assert!(melihat_berat, "endpoint tidak pernah melaporkan berat dari simulator");
    assert!(melihat_stabil, "endpoint tidak pernah melaporkan berat stabil di target");

    // Simulator bisa dimatikan lewat HTTP, dan perubahan itu benar-benar berlaku.
    let (status, body) = http_post(&addr, "/api/simulator", r#"{"enabled":false}"#, None)
        .expect("perintah simulator harus dijawab");
    assert_eq!(status, 202, "jawaban tak terduga: {body}");
    assert!(body.contains("\"simulator\":false"), "{body}");

    // Kata sandi bisa DIPASANG selama belum ada (default terbuka). Setelah terpasang,
    // endpoint tulis langsung menolak permintaan tanpa kata sandi — sedangkan pembacaan
    // berat tetap terbuka, karena itu inti fungsi jembatan ini.
    let mut berpassword = Config::load(&config_path).unwrap();
    berpassword.security.set_password("uji-123");
    berpassword.simulator.enabled = false;
    let (status, body) = http_post(
        &addr,
        "/api/config",
        &serde_json::to_string(&berpassword).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(status, 202, "pemasangan kata sandi pertama harus diterima: {body}");

    // Menerapkan konfigurasi menghidupkan ulang server; tunggu sampai siap lagi.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && http_get(&addr, "/api/health").is_none() {
        std::thread::sleep(Duration::from_millis(100));
    }

    let (status, body_tanpa_pw) = http_post(&addr, "/api/simulator", r#"{"enabled":true}"#, None).unwrap();
    assert_eq!(status, 401, "tanpa kata sandi harus ditolak, jawaban: {body_tanpa_pw:?}");

    let (status, _) = http_post(&addr, "/api/simulator", r#"{"enabled":true}"#, Some("uji-123")).unwrap();
    assert_eq!(status, 202, "dengan kata sandi benar harus diterima");

    assert!(
        http_get(&addr, "/api/weight").is_some(),
        "pembacaan berat tidak boleh ikut terkunci"
    );
    // GET /api/config ikut terkunci, dan yang terpenting: hash kata sandi tidak pernah
    // ikut terkirim kepada pemanggil yang tidak berhak.
    let cfg_tanpa_pw = http_get(&addr, "/api/config").expect("server harus menjawab");
    assert!(
        !cfg_tanpa_pw.contains("password_hash"),
        "hash kata sandi tidak boleh bocor: {cfg_tanpa_pw}"
    );

    engine.send(Command::Restart);
    engine.stop();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn wait_endpoint_returns_next_reading_instead_of_polling() {
    let dir = std::env::temp_dir().join(format!("wb-e2e-wait-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let logger = Logger::new(dir.join("e2e.log"));
    let config_path = dir.join("weightbridge.config.json");

    let port = free_port();
    let mut cfg = Config::default();
    cfg.http = HttpConfig {
        lan_enabled: false,
        port,
        cors_origin: "*".into(),
    };
    cfg.save(&config_path).unwrap();

    let mut engine = Engine::start(config_path.clone(), logger.clone());
    let addr = format!("127.0.0.1:{port}");
    let shared: Arc<Shared> = engine.shared();

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && http_get(&addr, "/api/health").is_none() {
        std::thread::sleep(Duration::from_millis(100));
    }

    let sejak = shared.snapshot().reading.seq;
    let publisher = shared.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stopper = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        while !stopper.load(Ordering::Relaxed) {
            publisher.publish(42.0, "kg", true, "ST,GS,+0042.0 kg", "serial");
            std::thread::sleep(Duration::from_millis(100));
        }
    });

    let started = Instant::now();
    let body = http_get(&addr, &format!("/api/wait?since={sejak}&timeout_ms=5000")).expect("jawaban /api/wait");
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["timed_out"], false, "{body}");
    assert_eq!(json["weight"], 42.0);
    assert!(started.elapsed() < Duration::from_secs(4), "menunggu terlalu lama");

    stop.store(true, Ordering::Relaxed);
    engine.stop();
    std::fs::remove_dir_all(&dir).ok();
}
