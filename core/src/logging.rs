//! Log ringkas: ditulis ke berkas di sebelah executable dan disimpan juga di memori
//! supaya bisa ditampilkan di GUI tanpa membaca berkas.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Berkas log dipotong (bukan dihapus) setelah melewati batas ini, supaya tidak tumbuh
/// tanpa batas pada instalasi yang dibiarkan berbulan-bulan.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const TAIL_CAPACITY: usize = 500;

pub struct Logger {
    path: PathBuf,
    tail: Mutex<VecDeque<String>>,
}

impl Logger {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            tail: Mutex::new(VecDeque::with_capacity(TAIL_CAPACITY)),
        })
    }

    pub fn info(&self, message: impl AsRef<str>) {
        self.write("INFO", message.as_ref());
    }

    pub fn warn(&self, message: impl AsRef<str>) {
        self.write("WARN", message.as_ref());
    }

    pub fn error(&self, message: impl AsRef<str>) {
        self.write("ERROR", message.as_ref());
    }

    fn write(&self, level: &str, message: &str) {
        let line = format!(
            "{} [{level}] {message}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );

        if let Ok(mut tail) = self.tail.lock() {
            if tail.len() == TAIL_CAPACITY {
                tail.pop_front();
            }
            tail.push_back(line.clone());
        }

        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() > MAX_LOG_BYTES {
                let rotated = self.path.with_extension("log.1");
                // Windows tidak mengizinkan `rename` menimpa berkas: hapus dulu yang lama.
                let _ = std::fs::remove_file(&rotated);
                let _ = std::fs::rename(&self.path, rotated);
            }
        }

        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// Baris log terakhir (paling lama lebih dulu).
    pub fn tail(&self, count: usize) -> Vec<String> {
        match self.tail.lock() {
            Ok(tail) => tail.iter().rev().take(count).rev().cloned().collect(),
            Err(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_to_file_and_keeps_tail_in_memory() {
        let dir = std::env::temp_dir().join(format!("wb-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bridge.log");

        let logger = Logger::new(path.clone());
        logger.info("mulai");
        logger.error("port tertutup");

        let tail = logger.tail(10);
        assert_eq!(tail.len(), 2);
        assert!(tail[0].contains("[INFO] mulai"));
        assert!(tail[1].contains("[ERROR] port tertutup"));

        let isi = std::fs::read_to_string(&path).unwrap();
        assert!(isi.contains("mulai") && isi.contains("port tertutup"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tail_is_capped() {
        let dir = std::env::temp_dir().join(format!("wb-log-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.join("x.log"));
        for i in 0..(TAIL_CAPACITY + 50) {
            logger.info(format!("baris {i}"));
        }
        assert_eq!(logger.tail(usize::MAX).len(), TAIL_CAPACITY);
        assert!(logger.tail(1)[0].contains(&format!("baris {}", TAIL_CAPACITY + 49)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
