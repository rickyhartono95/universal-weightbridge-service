//! Membaca frame dari indikator timbangan.
//!
//! Dua lapis, dan pemisahannya disengaja:
//!
//! * [`FrameSplitter`] memotong aliran byte menjadi frame. Bentuk frame berbeda-beda
//!   antar merek (CR, LF, CRLF, STX…ETX, atau tanpa pemisah sama sekali).
//! * [`FrameParser`] mengambil angka berat dari satu frame memakai regex yang bisa
//!   diatur. Karena polanya regex — bukan kode per merek — indikator yang belum pernah
//!   dilihat pun bisa dipakai tanpa mengubah program.

use crate::config::{FramingConfig, ParserConfig};
use regex::Regex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFrame {
    pub weight: f64,
    pub unit: String,
    /// `Some(true/false)` hanya bila frame menyebut statusnya sendiri.
    pub stable: Option<bool>,
    pub raw: String,
}

#[derive(Debug)]
pub struct FrameParser {
    re: Regex,
    cfg: ParserConfig,
}

impl FrameParser {
    pub fn new(cfg: &ParserConfig) -> Result<Self, String> {
        let re = Regex::new(&cfg.pattern).map_err(|e| format!("pola regex tidak sah: {e}"))?;
        if !re.capture_names().flatten().any(|n| n == "weight") {
            return Err("pola regex wajib punya grup bernama (?P<weight>…)".into());
        }
        Ok(Self {
            re,
            cfg: cfg.clone(),
        })
    }

    pub fn parse(&self, raw: &str) -> Option<ParsedFrame> {
        let caps = self.re.captures(raw)?;
        let text = caps.name("weight")?.as_str().trim();
        // Indikator bisa memakai koma sebagai pemisah desimal; semuanya dinormalkan.
        let normalized = text.replace(',', ".").replace(' ', "");
        let value: f64 = normalized.parse().ok()?;
        if !value.is_finite() {
            return None;
        }

        let unit = caps
            .name("unit")
            .map(|m| m.as_str().to_lowercase())
            .unwrap_or_else(|| self.cfg.unit.clone());

        // Status stabilitas: kalau frame menyebutnya sendiri (grup `stable`), pakai itu.
        // Kalau tidak, cari token ST/US di dalam frame. Kalau tetap tidak ada, `None` —
        // artinya penilaian stabil diserahkan ke StabilityTracker (toleransi + waktu).
        let stable = if let Some(m) = caps.name("stable") {
            let token = m.as_str().trim().to_uppercase();
            Some(token != self.cfg.unstable_token.to_uppercase())
        } else {
            let upper = raw.to_uppercase();
            let unstable = !self.cfg.unstable_token.is_empty()
                && upper.contains(&self.cfg.unstable_token.to_uppercase());
            let stable = !self.cfg.stable_token.is_empty()
                && upper.contains(&self.cfg.stable_token.to_uppercase());
            match (unstable, stable) {
                (true, _) => Some(false),
                (false, true) => Some(true),
                _ => None,
            }
        };

        Some(ParsedFrame {
            weight: value * self.cfg.multiplier,
            unit,
            stable,
            raw: raw.trim().to_string(),
        })
    }
}

/// Memotong aliran byte menjadi frame sesuai `framing.mode`.
pub struct FrameSplitter {
    mode: String,
    max_frame_len: usize,
    flush_after: Duration,
    buffer: Vec<u8>,
    inside_stx: bool,
    last_push: Option<Instant>,
}

impl FrameSplitter {
    pub fn new(cfg: &FramingConfig) -> Self {
        Self {
            mode: cfg.mode.to_lowercase(),
            max_frame_len: cfg.max_frame_len,
            flush_after: Duration::from_millis(cfg.flush_after_ms),
            buffer: Vec::new(),
            inside_stx: false,
            last_push: None,
        }
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
        self.inside_stx = false;
        self.last_push = None;
    }

    /// Masukkan potongan bacaan serial; hasilnya nol atau lebih frame utuh.
    pub fn push(&mut self, chunk: &[u8], now: Instant) -> Vec<String> {
        self.last_push = Some(now);
        let mut frames = Vec::new();

        match self.mode.as_str() {
            "any" => {
                self.buffer.extend_from_slice(chunk);
                self.drain_oversized(&mut frames);
            }
            "stx" => {
                for &b in chunk {
                    match b {
                        0x02 => {
                            self.buffer.clear();
                            self.inside_stx = true;
                        }
                        0x03 => {
                            if self.inside_stx {
                                frames.push(self.take_buffer());
                            }
                            self.inside_stx = false;
                        }
                        _ => {
                            if self.inside_stx {
                                self.buffer.push(b);
                                self.drain_oversized(&mut frames);
                            }
                        }
                    }
                }
            }
            _ => {
                // "cr" | "lf" | "crlf": semuanya diterima, karena indikator sering
                // mengirim CR walau dokumennya menulis CRLF.
                let mut start = 0usize;
                for (i, &b) in chunk.iter().enumerate() {
                    if b == b'\r' || b == b'\n' {
                        if i > start {
                            self.buffer.extend_from_slice(&chunk[start..i]);
                        }
                        if !self.buffer.is_empty() {
                            frames.push(self.take_buffer());
                        }
                        start = i + 1;
                    }
                }
                if start < chunk.len() {
                    self.buffer.extend_from_slice(&chunk[start..]);
                }
                self.drain_oversized(&mut frames);
            }
        }

        frames
    }

    /// Buffer yang tumbuh melewati `max_frame_len` tanpa pernah bertemu delimiter dipotong
    /// menjadi beberapa frame. Tanpa ini, indikator yang mengirim terus-menerus tanpa
    /// pemisah akan membuat satu "frame" raksasa yang isinya bukan satu bacaan.
    fn drain_oversized(&mut self, frames: &mut Vec<String>) {
        while self.buffer.len() >= self.max_frame_len {
            let rest = self.buffer.split_off(self.max_frame_len);
            let chunk = std::mem::replace(&mut self.buffer, rest);
            frames.push(String::from_utf8_lossy(&chunk).trim().to_string());
        }
    }

    /// Dipanggil berkala: untuk mode "any", potongan yang diam sekian lama dianggap
    /// frame utuh. Tanpa ini, indikator yang tidak memakai pemisah tidak akan pernah
    /// menghasilkan bacaan.
    pub fn poll(&mut self, now: Instant) -> Option<String> {
        if self.mode != "any" || self.buffer.is_empty() {
            return None;
        }
        match self.last_push {
            Some(t) if now.duration_since(t) < self.flush_after => None,
            _ => Some(self.take_buffer()),
        }
    }

    fn take_buffer(&mut self) -> String {
        let bytes = std::mem::take(&mut self.buffer);
        String::from_utf8_lossy(&bytes).trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser(cfg: ParserConfig) -> FrameParser {
        FrameParser::new(&cfg).expect("parser")
    }

    #[test]
    fn plain_number_is_read() {
        let p = parser(ParserConfig::default());
        let f = p.parse("+000123.4").unwrap();
        assert_eq!(f.weight, 123.4);
        assert_eq!(f.unit, "kg");
        assert_eq!(f.stable, None);
    }

    #[test]
    fn comma_decimal_and_spaces_are_tolerated() {
        let p = parser(ParserConfig::default());
        // Pola default mengambil angka PERTAMA, jadi "1.234,5" dibaca 1.234 — itulah
        // sebabnya indikator dengan pemisah ribuan perlu pola yang lebih spesifik.
        assert_eq!(p.parse("  1.234,5 kg").unwrap().weight, 1.234);
        assert_eq!(p.parse("1234,5").unwrap().weight, 1234.5);
        assert_eq!(p.parse("-12,25").unwrap().weight, -12.25);
        assert_eq!(p.parse("+ 000.0").unwrap().weight, 0.0);
    }

    #[test]
    fn multiplier_converts_grams_to_kilograms() {
        let mut cfg = ParserConfig::default();
        cfg.multiplier = 0.001;
        let p = parser(cfg);
        let f = p.parse("0001234 g").unwrap();
        assert_eq!(f.weight, 1.234);
        assert_eq!(f.unit, "kg"); // satuan dari konfigurasi
    }

    #[test]
    fn toledo_frame_gives_stability_and_unit() {
        let cfg = ParserConfig {
            pattern: r"(?i)(?P<stable>ST|US)\s*,\s*(?:GS|NT)\s*,\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?".into(),
            ..Default::default()
        };
        let p = parser(cfg);
        let stable = p.parse("ST,GS,+000123.4 kg").unwrap();
        assert_eq!(stable.weight, 123.4);
        assert_eq!(stable.stable, Some(true));
        assert_eq!(stable.unit, "kg");

        let unstable = p.parse("US,GS,+000119.8 kg").unwrap();
        assert_eq!(unstable.stable, Some(false));
    }

    #[test]
    fn stability_token_detected_without_named_group() {
        let mut cfg = ParserConfig::default();
        cfg.stable_token = "ST".into();
        cfg.unstable_token = "US".into();
        let p = parser(cfg);
        assert_eq!(p.parse("ST 12.34 kg").unwrap().stable, Some(true));
        assert_eq!(p.parse("US 12.34 kg").unwrap().stable, Some(false));
        assert_eq!(p.parse("12.34").unwrap().stable, None);
    }

    #[test]
    fn invalid_regex_or_missing_group_is_rejected() {
        let mut cfg = ParserConfig::default();
        cfg.pattern = "(?P<weight>[0-9".into();
        assert!(FrameParser::new(&cfg).is_err());

        cfg.pattern = r"(\d+)".into();
        let err = FrameParser::new(&cfg).unwrap_err();
        assert!(err.contains("weight"), "pesan harus menyebut grup weight: {err}");
    }

    #[test]
    fn frame_without_number_is_ignored() {
        let p = parser(ParserConfig::default());
        assert!(p.parse("ST,GS,OL kg").is_none());
        assert!(p.parse("").is_none());
        assert!(p.parse("no digits here").is_none());
        assert!(p.parse("ERR").is_none());
    }

    #[test]
    fn splitter_cr_lf_and_crlf() {
        for mode in ["cr", "lf", "crlf"] {
            let mut s = FrameSplitter::new(&FramingConfig {
                mode: mode.into(),
                ..Default::default()
            });
            let now = Instant::now();
            let mut frames = s.push(b"ST,GS,+0012.3", now);
            assert!(frames.is_empty(), "{mode}: frame setengah jadi belum boleh keluar");
            frames = s.push(b" kg\r\n", now);
            assert_eq!(frames, vec!["ST,GS,+0012.3 kg".to_string()], "{mode}");
        }
    }

    #[test]
    fn splitter_handles_many_frames_in_one_read() {
        let mut s = FrameSplitter::new(&FramingConfig::default()); // mode "cr"
        let frames = s.push(b"12.1\r12.2\r12.3\r", Instant::now());
        assert_eq!(frames, vec!["12.1", "12.2", "12.3"]);
    }

    #[test]
    fn splitter_stx_etx_ignores_noise_between_frames() {
        let mut s = FrameSplitter::new(&FramingConfig {
            mode: "stx".into(),
            ..Default::default()
        });
        let frames = s.push(b"\x02+0012.3\r\x03junk\x02+0013.0\r\x03", Instant::now());
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].trim_end_matches('\r'), "+0012.3");
    }

    #[test]
    fn splitter_any_mode_flushes_after_quiet_period() {
        let mut s = FrameSplitter::new(&FramingConfig {
            mode: "any".into(),
            flush_after_ms: 100,
            ..Default::default()
        });
        let t0 = Instant::now();
        assert!(s.push(b"+0012.3", t0).is_empty());
        assert!(s.poll(t0 + Duration::from_millis(50)).is_none());
        assert_eq!(s.poll(t0 + Duration::from_millis(150)).as_deref(), Some("+0012.3"));
    }

    #[test]
    fn splitter_protects_against_never_ending_stream() {
        let mut s = FrameSplitter::new(&FramingConfig {
            mode: "cr".into(),
            max_frame_len: 16,
            ..Default::default()
        });
        let frames = s.push(&vec![b'7'; 40], Instant::now());
        assert!(!frames.is_empty());
        assert!(frames.iter().all(|f| f.len() <= 16));
    }
}
