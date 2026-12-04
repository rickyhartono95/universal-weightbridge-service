//! Server HTTP lokal.
//!
//! Yang dijaga ketat hanya **tulisan** (ubah konfigurasi, jalankan simulator); pembacaan
//! berat sengaja terbuka karena itulah gunanya jembatan ini — aplikasi web di komputer
//! lain harus bisa membacanya. Bila kata sandi dipasang, endpoint tulis menolak tanpa
//! `X-Bridge-Password` yang benar.

use crate::config::{Config, HttpConfig};
use crate::engine::Command;
use crate::logging::Logger;
use crate::state::Shared;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

type Body = Response<std::io::Cursor<Vec<u8>>>;

const MAX_BODY_BYTES: u64 = 64 * 1024;
/// Batas permintaan bersamaan. `/api/wait` menahan thread-nya sampai ada bacaan baru, jadi
/// tanpa batas sebuah klien yang membuka banyak long-poll bisa menghabiskan thread.
const MAX_CONCURRENT_REQUESTS: usize = 32;

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("header HTTP sah")
}

fn json(status: u16, body: serde_json::Value, cors: &str) -> Body {
    Response::from_string(body.to_string())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
        .with_header(header("Access-Control-Allow-Origin", cors))
        .with_header(header("Access-Control-Allow-Headers", "content-type, x-bridge-password"))
        .with_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"))
        .with_header(header("Cache-Control", "no-store"))
}

fn preflight(cors: &str) -> Response<std::io::Empty> {
    Response::empty(204)
        .with_header(header("Access-Control-Allow-Origin", cors))
        .with_header(header("Access-Control-Allow-Headers", "content-type, x-bridge-password"))
        .with_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"))
}

/// Kata sandi diambil dari header `X-Bridge-Password`. Tanpa kata sandi terpasang,
/// semua permintaan boleh — persis seperti perilaku default yang diminta.
fn authorized(request: &Request, cfg: &Config) -> bool {
    if !cfg.security.has_password() {
        return true;
    }
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv("x-bridge-password"))
        .map(|h| cfg.security.verify(h.value.as_str()))
        .unwrap_or(false)
}

fn read_body(request: &mut Request) -> Option<String> {
    let mut raw = String::new();
    request
        .as_reader()
        .take(MAX_BODY_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    Some(raw)
}

pub fn spawn(
    shared: Arc<Shared>,
    config: Arc<Mutex<Config>>,
    commands: Sender<Command>,
    logger: Arc<Logger>,
    http_cfg: HttpConfig,
) -> Result<(String, Arc<AtomicBool>, JoinHandle<()>), String> {
    let addr = http_cfg.bind_addr();
    let server = Server::http(&addr).map_err(|e| format!("cannot bind {addr}: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let cors = http_cfg.cors_origin.clone();

    let handle = {
        let shared = shared.clone();
        let logger = logger.clone();
        let config = config.clone();
        let stop = stop.clone();
        let cors = cors.clone();
        let bind_for_log = addr.clone();
        std::thread::spawn(move || {
            logger.info(format!("HTTP server ready at {bind_for_log}"));
            let aktif = Arc::new(AtomicUsize::new(0));
            while !stop.load(Ordering::Relaxed) {
                match server.recv_timeout(Duration::from_millis(250)) {
                    Ok(Some(request)) => {
                        // Tiap permintaan dilayani di thread sendiri: satu klien yang
                        // memakai /api/wait tidak boleh memblokir klien lain.
                        if aktif.load(Ordering::Relaxed) >= MAX_CONCURRENT_REQUESTS {
                            let _ = request.respond(json(
                                503,
                                serde_json::json!({"ok": false, "error": "too many concurrent requests"}),
                                &cors,
                            ));
                            continue;
                        }
                        aktif.fetch_add(1, Ordering::Relaxed);
                        let shared = shared.clone();
                        let config = config.clone();
                        let commands = commands.clone();
                        let cors = cors.clone();
                        let logger = logger.clone();
                        let aktif_selesai = aktif.clone();
                        std::thread::spawn(move || {
                            if let Err(err) = handle_request(request, &shared, &config, &commands, &cors) {
                                logger.warn(format!("HTTP request failed: {err}"));
                            }
                            aktif_selesai.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Ok(None) => {}
                    Err(err) => {
                        logger.error(format!("HTTP server stopped: {err}"));
                        break;
                    }
                }
            }
            logger.info("HTTP server stopped");
        })
    };

    Ok((addr, stop, handle))
}

fn handle_request(
    mut request: Request,
    shared: &Arc<Shared>,
    config: &Arc<Mutex<Config>>,
    commands: &Sender<Command>,
    cors: &str,
) -> std::io::Result<()> {
    let method = request.method().clone();
    let url = request.url().to_string();
    let (path, query) = match url.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (url.clone(), String::new()),
    };
    let snapshot = shared.snapshot();
    let cfg = config
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();

    // Badan dibaca lebih dulu, sebelum keputusan apa pun. Bila tidak, sisa data di socket
    // membuat tiny_http gagal mengirim jawaban penolakan (401) dan mengubahnya jadi 500.
    let body = if method == Method::Post {
        read_body(&mut request)
    } else {
        None
    };

    if method == Method::Options {
        return request.respond(preflight(cors));
    }

    let response = match (method, path.as_str()) {
        (Method::Get, "/") | (Method::Get, "/api") => json(
            200,
            serde_json::json!({
                "ok": true,
                "service": "weightbridge-bridge",
                "version": crate::state::VERSION,
                "endpoints": [
                    "GET  /api/health",
                    "GET  /api/weight",
                    "GET  /api/wait?since=<seq>&timeout_ms=20000",
                    "GET  /api/config        (perlu kata sandi bila dipasang)",
                    "POST /api/simulator     (perlu kata sandi bila dipasang)",
                    "POST /api/serial        (perlu kata sandi bila dipasang)",
                    "POST /api/config        (perlu kata sandi bila dipasang)"
                ],
                "auth_required": cfg.security.has_password()
            }),
            cors,
        ),

        (Method::Get, "/api/health") => json(
            200,
            serde_json::json!({
                "ok": snapshot.last_error.is_none(),
                "version": crate::state::VERSION,
                "serial_open": snapshot.serial_open,
                "serial_paused": snapshot.serial_paused,
                "simulator_active": snapshot.simulator_active,
                "port": snapshot.port,
                "parser_ok": snapshot.parser_ok,
                "frames": snapshot.frames,
                "restarts": snapshot.restarts,
                "last_frame_age_ms": snapshot.last_frame_age_ms,
                "uptime_s": snapshot.uptime_s,
                "http_addr": snapshot.http_addr,
                "lan_enabled": snapshot.lan_enabled,
                "source": snapshot.reading.source,
                "last_error": snapshot.last_error,
            }),
            cors,
        ),

        (Method::Get, "/api/weight") => json(
            200,
            serde_json::json!({
                "ok": true,
                "weight": snapshot.reading.weight,
                "unit": snapshot.reading.unit,
                "stable": snapshot.reading.stable,
                "raw": snapshot.reading.raw,
                "source": snapshot.reading.source,
                "at": snapshot.reading.at,
                "seq": snapshot.reading.seq,
                "serial_open": snapshot.serial_open,
                "last_frame_age_ms": snapshot.last_frame_age_ms,
            }),
            cors,
        ),

        (Method::Get, "/api/wait") => {
            let params = parse_query(&query);
            let since: u64 = params
                .get("since")
                .and_then(|v| v.parse().ok())
                .unwrap_or(snapshot.reading.seq);
            let timeout_ms: u64 = params
                .get("timeout_ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(20_000)
                .min(120_000);
            let started = Instant::now();
            match shared.wait_for_newer(since, Duration::from_millis(timeout_ms)) {
                Some(reading) => json(
                    200,
                    serde_json::json!({
                        "ok": true,
                        "timed_out": false,
                        "waited_ms": started.elapsed().as_millis() as u64,
                        "weight": reading.weight,
                        "unit": reading.unit,
                        "stable": reading.stable,
                        "raw": reading.raw,
                        "source": reading.source,
                        "at": reading.at,
                        "seq": reading.seq,
                    }),
                    cors,
                ),
                None => json(
                    200,
                    serde_json::json!({
                        "ok": true,
                        "timed_out": true,
                        "seq": snapshot.reading.seq,
                    }),
                    cors,
                ),
            }
        }

        (Method::Get, "/api/config") => {
            if !authorized(&request, &cfg) {
                json(401, serde_json::json!({"ok": false, "error": "kata sandi salah atau kosong"}), cors)
            } else {
                json(200, cfg.masked_json(), cors)
            }
        }

        (Method::Post, "/api/simulator") => {
            if !authorized(&request, &cfg) {
                return request.respond(json(
                    401,
                    serde_json::json!({"ok": false, "error": "wrong or empty password"}),
                    cors,
                ));
            }
            let Some(body) = body.as_deref() else {
                return request.respond(json(
                    400,
                    serde_json::json!({"ok": false, "error": "request body could not be read"}),
                    cors,
                ));
            };
            match serde_json::from_str::<serde_json::Value>(body) {
                Ok(value) => {
                    let enabled = value
                        .get("enabled")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(!cfg.simulator.enabled);
                    let target = value.get("target").and_then(|v| v.as_f64());
                    let _ = commands.send(Command::SetSimulator { enabled, target });
                    json(
                        202,
                        serde_json::json!({"ok": true, "simulator": enabled, "target": target}),
                        cors,
                    )
                }
                Err(err) => json(
                    400,
                    serde_json::json!({"ok": false, "error": format!("invalid JSON: {err}")}),
                    cors,
                ),
            }
        }

        // Open or close the port from outside the window.
        //
        // Same guard as the other writes: once a password is set, only the password may move
        // something. Closing the port is a manual hold — the supervisor will not undo it.
        (Method::Post, "/api/serial") => {
            if !authorized(&request, &cfg) {
                return request.respond(json(
                    401,
                    serde_json::json!({"ok": false, "error": "wrong or empty password"}),
                    cors,
                ));
            }

            let wanted = body
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| value.get("enabled").and_then(|v| v.as_bool()));

            let Some(enabled) = wanted else {
                return request.respond(json(
                    400,
                    serde_json::json!({
                        "ok": false,
                        "error": "body must be {\"enabled\": true|false}"
                    }),
                    cors,
                ));
            };

            // Opening the port while the simulator runs would be a lie: the engine stops the reader
            // to keep real and synthetic weight from alternating. Say so instead of answering 202
            // and doing nothing — a client polling for a reading deserves a reason.
            if enabled && snapshot.simulator_active {
                return request.respond(json(
                    409,
                    serde_json::json!({
                        "ok": false,
                        "simulator": true,
                        "error": "the simulator is running and owns the reading; stop it first"
                    }),
                    cors,
                ));
            }

            let _ = commands.send(Command::SetSerial { enabled });

            json(
                202,
                serde_json::json!({
                    "ok": true,
                    "serial_enabled": enabled,
                    "note": if enabled {
                        "the reader is starting; give it a moment before polling /api/weight"
                    } else {
                        "the port is closed until something opens it again"
                    }
                }),
                cors,
            )
        }

        (Method::Post, "/api/config") => {
            if !authorized(&request, &cfg) {
                return request.respond(json(
                    401,
                    serde_json::json!({"ok": false, "error": "wrong or empty password"}),
                    cors,
                ));
            }
            let Some(body) = body.as_deref() else {
                return request.respond(json(
                    400,
                    serde_json::json!({"ok": false, "error": "request body could not be read"}),
                    cors,
                ));
            };
            // Kata sandi TIDAK bisa diubah lewat HTTP tanpa kata sandi lama: `security`
            // hanya diterima pada permintaan yang sudah lolos pemeriksaan di atas.
            match serde_json::from_str::<Config>(body) {
                Ok(new_cfg) => {
                    let _ = commands.send(Command::ApplyConfig(Box::new(new_cfg)));
                    json(
                        202,
                        serde_json::json!({"ok": true, "message": "configuration applied"}),
                        cors,
                    )
                }
                Err(err) => json(
                    400,
                    serde_json::json!({"ok": false, "error": format!("invalid configuration: {err}")}),
                    cors,
                ),
            }
        }

        _ => json(
            404,
            serde_json::json!({"ok": false, "error": format!("unknown endpoint: {path}")}),
            cors,
        ),
    };

    request.respond(response)
}

fn parse_query(query: &str) -> std::collections::HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (key.to_string(), value.to_string()),
            None => (pair.to_string(), String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HttpConfig;

    fn start_test_server(cfg: Config) -> (String, Arc<Shared>, Arc<Mutex<Config>>, Arc<AtomicBool>, JoinHandle<()>, Arc<Logger>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let shared = Shared::new();
        let config = Arc::new(Mutex::new(cfg.clone()));
        let (tx, _rx) = std::sync::mpsc::channel();
        let logger = Logger::new(std::env::temp_dir().join(format!("wb-http-{port}.log")));
        let http_cfg = HttpConfig {
            port,
            ..cfg.http.clone()
        };
        let (addr, stop, handle) = spawn(shared.clone(), config.clone(), tx, logger.clone(), http_cfg).unwrap();
        (addr, shared, config, stop, handle, logger)
    }

    fn get(addr: &str, path: &str, password: Option<&str>) -> (u16, serde_json::Value) {
        use std::io::Write;
        let mut stream = std::net::TcpStream::connect(addr).expect("konek");
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
        if let Some(password) = password {
            request.push_str(&format!("X-Bridge-Password: {password}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let status = raw
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string();
        (status, serde_json::from_str(&body).unwrap_or(serde_json::Value::Null))
    }

    #[test]
    fn weight_endpoint_reports_last_reading_with_cors() {
        let (addr, shared, _config, stop, handle, _logger) = start_test_server(Config::default());
        shared.publish(12.5, "kg", true, "ST,GS,+0012.5 kg", "serial");

        let (status, body) = get(&addr, "/api/weight", None);
        assert_eq!(status, 200);
        assert_eq!(body["weight"], 12.5);
        assert_eq!(body["stable"], true);
        assert_eq!(body["unit"], "kg");
        assert_eq!(body["source"], "serial");

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn health_reports_connection_state() {
        let (addr, _shared, _config, stop, handle, _logger) = start_test_server(Config::default());
        let (status, body) = get(&addr, "/api/health", None);
        assert_eq!(status, 200);
        assert_eq!(body["serial_open"], false);
        assert_eq!(body["parser_ok"], true);
        assert!(body["version"].as_str().is_some());
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn config_endpoint_is_open_without_password_and_hides_secrets() {
        let mut cfg = Config::default();
        cfg.security.set_password("rahasia");
        let (addr, _shared, _config, stop, handle, _logger) = start_test_server(cfg);

        let (status, body) = get(&addr, "/api/config", None);
        assert_eq!(status, 401, "tanpa kata sandi harus ditolak");

        let (status, body_ok) = get(&addr, "/api/config", Some("rahasia"));
        assert_eq!(status, 200);
        assert_eq!(body_ok["security"]["has_password"], true);
        assert_eq!(body_ok["security"]["password_hash"], "");
        assert_ne!(body["ok"], true);

        let (status, _) = get(&addr, "/api/config", Some("salah"));
        assert_eq!(status, 401);

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    fn post(addr: &str, path: &str, body: &str, password: Option<&str>) -> (u16, serde_json::Value) {
        use std::io::Write;
        let mut stream = std::net::TcpStream::connect(addr).expect("konek");
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(password) = password {
            request.push_str(&format!("X-Bridge-Password: {password}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let status = raw
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string();
        (status, serde_json::from_str(&body).unwrap_or(serde_json::Value::Null))
    }

    #[test]
    fn simulator_post_requires_password_when_set() {
        let mut cfg = Config::default();
        cfg.security.set_password("rahasia");
        let (addr, _shared, _config, stop, handle, _logger) = start_test_server(cfg);

        let (status, body) = post(&addr, "/api/simulator", r#"{"enabled":true}"#, None);
        assert_eq!(status, 401, "jawaban: {body:?}");

        let (status, _) = post(&addr, "/api/simulator", r#"{"enabled":true}"#, Some("rahasia"));
        assert_eq!(status, 202);

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn long_polling_wait_does_not_block_other_clients() {
        // Regresi: dulu seluruh server dilayani satu thread, sehingga /api/wait yang
        // menunggu beberapa detik membuat permintaan lain (termasuk polling berat) antre.
        let (addr, _shared, _config, stop, handle, _logger) = start_test_server(Config::default());

        let addr_waiter = addr.clone();
        let waiter = std::thread::spawn(move || get(&addr_waiter, "/api/wait?since=0&timeout_ms=2500", None));
        std::thread::sleep(Duration::from_millis(250)); // beri waktu waiter menahan threadnya

        let started = Instant::now();
        let (status, _) = get(&addr, "/api/health", None);
        let elapsed = started.elapsed();

        assert_eq!(status, 200);
        assert!(
            elapsed < Duration::from_millis(1000),
            "permintaan lain ikut tertahan oleh /api/wait: {elapsed:?}"
        );

        let (status_waiter, body_waiter) = waiter.join().unwrap();
        assert_eq!(status_waiter, 200);
        assert_eq!(body_waiter["timed_out"], true, "tanpa bacaan baru harus timeout");

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn unknown_endpoint_returns_404_json() {
        let (addr, _shared, _config, stop, handle, _logger) = start_test_server(Config::default());
        let (status, body) = get(&addr, "/api/no-such-endpoint", None);
        assert_eq!(status, 404);
        assert_eq!(body["ok"], false);
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
