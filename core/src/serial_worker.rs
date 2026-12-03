//! Pembaca port serial.
//!
//! Satu thread mengurus seluruh siklus hidup port: membuka, membaca, dan — ini yang
//! membuatnya tahan dibiarkan berhari-hari — menutup lalu membuka ulang sendiri ketika
//! kabel dicabut, driver mengunci, atau indikator berhenti mengirim.

use crate::config::{Config, SerialConfig};
use crate::logging::Logger;
use crate::parser::{FrameParser, FrameSplitter};
use crate::stability::StabilityTracker;
use crate::state::Shared;
use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Daftar port yang tersedia di mesin ini (Windows: "COM1", "COM3", …).
pub fn available_ports() -> Vec<String> {
    match serialport::available_ports() {
        Ok(ports) => {
            let mut names: Vec<String> = ports.into_iter().map(|p| p.port_name).collect();
            names.sort();
            names
        }
        Err(_) => Vec::new(),
    }
}

fn data_bits(bits: u8) -> DataBits {
    match bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        _ => DataBits::Eight,
    }
}

fn parity(name: &str) -> Parity {
    match name.to_lowercase().as_str() {
        "odd" => Parity::Odd,
        "even" => Parity::Even,
        _ => Parity::None,
    }
}

fn stop_bits(bits: u8) -> StopBits {
    if bits == 2 {
        StopBits::Two
    } else {
        StopBits::One
    }
}

fn flow_control(name: &str) -> FlowControl {
    match name.to_lowercase().as_str() {
        "software" | "xonxoff" => FlowControl::Software,
        "hardware" | "rtscts" => FlowControl::Hardware,
        _ => FlowControl::None,
    }
}

pub fn open_port(cfg: &SerialConfig) -> Result<Box<dyn SerialPort>, String> {
    let port = cfg.port.trim();
    if port.is_empty() {
        return Err("port serial belum dipilih".into());
    }
    serialport::new(port, cfg.baud_rate)
        .data_bits(data_bits(cfg.data_bits))
        .parity(parity(&cfg.parity))
        .stop_bits(stop_bits(cfg.stop_bits))
        .flow_control(flow_control(&cfg.flow_control))
        .timeout(Duration::from_millis(cfg.read_timeout_ms))
        .open()
        .map_err(|e| format!("tidak bisa membuka {port}: {e}"))
}

pub fn spawn(
    shared: Arc<Shared>,
    logger: Arc<Logger>,
    cfg: Config,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || run(shared, logger, cfg, stop))
}

fn run(shared: Arc<Shared>, logger: Arc<Logger>, cfg: Config, stop: Arc<AtomicBool>) {
    let parser = match FrameParser::new(&cfg.parser) {
        Ok(parser) => {
            shared.set_parser_ok(true);
            parser
        }
        Err(err) => {
            // Pola yang salah tidak boleh membuat proses berputar sia-sia: laporkan sekali,
            // tandai di GUI, lalu berhenti. Pengguna memperbaiki polanya di tab Pengaturan.
            let message = format!("pola frame tidak bisa dipakai: {err}");
            logger.error(&message);
            shared.set_parser_ok(false);
            shared.set_error(message);
            return;
        }
    };

    let mut splitter = FrameSplitter::new(&cfg.framing);
    let mut tracker = StabilityTracker::new(&cfg.stability);
    let mut port: Option<Box<dyn SerialPort>> = None;
    let mut buffer = [0u8; 512];
    let mut last_frame_at = Instant::now();
    let mut open_failures: u32 = 0;
    let mut invalid_frames: u64 = 0;
    let watchdog_timeout = Duration::from_secs(cfg.watchdog.no_frame_restart_s);
    let idle_sleep = Duration::from_millis(cfg.watchdog.check_interval_ms.min(250));

    logger.info(format!(
        "pembaca serial mulai: port '{}', {} baud, frame mode '{}'",
        if cfg.serial.port.is_empty() { "<belum dipilih>" } else { &cfg.serial.port },
        cfg.serial.baud_rate,
        cfg.framing.mode
    ));

    while !stop.load(Ordering::Relaxed) {
        // ── buka port bila belum terbuka ───────────────────────────────────────
        if port.is_none() {
            match open_port(&cfg.serial) {
                Ok(opened) => {
                    logger.info(format!("port {} terbuka", cfg.serial.port));
                    shared.clear_error();
                    shared.set_serial(true, &cfg.serial.port);
                    if open_failures > 0 {
                        shared.note_restart();
                    }
                    open_failures = 0;
                    last_frame_at = Instant::now();
                    splitter.reset();
                    tracker.reset();
                    port = Some(opened);
                }
                Err(err) => {
                    open_failures += 1;
                    if open_failures == 1 || open_failures % 15 == 0 {
                        logger.error(format!("{err} (percobaan ke-{open_failures})"));
                    }
                    shared.set_error(err);
                    if cfg.watchdog.restart_process_after_failures > 0
                        && open_failures >= cfg.watchdog.restart_process_after_failures
                    {
                        restart_process(&logger);
                    }
                    sleep_interruptible(Duration::from_secs(2), &stop);
                    continue;
                }
            }
        }

        let Some(active_port) = port.as_mut() else {
            continue;
        };

        // ── baca ───────────────────────────────────────────────────────────────
        let now = Instant::now();
        let mut frames: Vec<String> = Vec::new();
        let mut ada_data = false;
        match active_port.read(&mut buffer) {
            Ok(0) => {}
            Ok(count) => {
                ada_data = true;
                frames.extend(splitter.push(&buffer[..count], now));
            }
            Err(err) if err.kind() == ErrorKind::TimedOut => {}
            Err(err) => {
                // Kabel dicabut / adaptor USB dilepas: tutup dan coba lagi. Ini kejadian
                // paling umum di lapangan, jadi tidak boleh membuat proses berhenti.
                let message = format!("port {} terputus: {err}", cfg.serial.port);
                logger.warn(&message);
                shared.set_error(message);
                port = None;
                splitter.reset();
                continue;
            }
        }
        if let Some(frame) = splitter.poll(Instant::now()) {
            frames.push(frame);
        }

        for frame in frames {
            if frame.is_empty() {
                continue;
            }
            match parser.parse(&frame) {
                Some(parsed) => {
                    // Status dari frame dipakai bila ada; kalau tidak, disimpulkan dari
                    // seberapa lama angkanya bertahan.
                    let tracked = tracker.update(parsed.weight, Instant::now());
                    let stable = parsed.stable.unwrap_or(tracked);
                    shared.publish(parsed.weight, &parsed.unit, stable, &frame, "serial");
                    last_frame_at = Instant::now();
                }
                None => {
                    invalid_frames += 1;
                    if invalid_frames == 1 || invalid_frames % 100 == 0 {
                        logger.warn(format!(
                            "frame tidak bisa dibaca (ke-{invalid_frames}): {:?}",
                            frame.chars().take(40).collect::<String>()
                        ));
                    }
                }
            }
        }

        // ── pengawas: tidak ada frame sah selama batas → buka ulang ────────────
        if last_frame_at.elapsed() > watchdog_timeout {
            logger.warn(format!(
                "tidak ada frame sah selama {} detik — port {} dibuka ulang",
                cfg.watchdog.no_frame_restart_s, cfg.serial.port
            ));
            shared.set_error(format!(
                "tidak ada data selama {} detik; port dibuka ulang",
                cfg.watchdog.no_frame_restart_s
            ));
            port = None;
            splitter.reset();
            tracker.reset();
            shared.note_restart();
            last_frame_at = Instant::now();
            continue;
        }

        // Saat data mengalir, jangan tidur: pembacaan berikutnya harus segera diambil.
        // Tidur panjang hanya untuk keadaan diam supaya CPU tidak berputar.
        if !ada_data {
            sleep_interruptible(idle_sleep, &stop);
        }
    }

    shared.set_serial(false, "");
    logger.info("pembaca serial berhenti");
}

/// Jalan terakhir bila port terus-menerus gagal dibuka (biasanya driver COM yang mengunci):
/// jalankan executable yang sama, lalu keluar. Default mati (`restart_process_after_failures`
/// = 0) karena di GUI ini akan terlihat seperti aplikasi menutup diri sendiri.
fn restart_process(logger: &Logger) -> ! {
    logger.error("batas percobaan membuka port terlampaui — menjalankan ulang proses");
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
    std::process::exit(3);
}

fn sleep_interruptible(total: Duration, stop: &AtomicBool) {
    let started = Instant::now();
    while started.elapsed() < total {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let left = total.saturating_sub(started.elapsed());
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_port_name_is_rejected_with_clear_message() {
        let cfg = SerialConfig::default();
        let err = open_port(&cfg).unwrap_err();
        assert!(err.contains("belum dipilih"), "{err}");
    }

    #[test]
    fn unavailable_port_reports_the_port_name() {
        let cfg = SerialConfig {
            port: "COM99-TIDAK-ADA".into(),
            ..Default::default()
        };
        let err = open_port(&cfg).unwrap_err();
        assert!(err.contains("COM99-TIDAK-ADA"), "pesan harus menyebut port: {err}");
    }

    #[test]
    fn port_enumeration_does_not_panic() {
        let ports = available_ports();
        assert!(ports.iter().all(|p| !p.is_empty()));
    }

    #[test]
    fn setting_mapping_matches_config_strings() {
        assert!(matches!(parity("even"), Parity::Even));
        assert!(matches!(parity("ODD"), Parity::Odd));
        assert!(matches!(parity("none"), Parity::None));
        assert!(matches!(stop_bits(2), StopBits::Two));
        assert!(matches!(stop_bits(1), StopBits::One));
        assert!(matches!(data_bits(7), DataBits::Seven));
        assert!(matches!(data_bits(9), DataBits::Eight));
        assert!(matches!(flow_control("hardware"), FlowControl::Hardware));
        assert!(matches!(flow_control("software"), FlowControl::Software));
        assert!(matches!(flow_control("none"), FlowControl::None));
    }
}
