//! Konfigurasi jembatan weightbridge.
//!
//! Semua nilai punya default yang masuk akal, sehingga program bisa dijalankan tanpa
//! berkas konfigurasi sama sekali. Berkas konfigurasi disimpan sebagai JSON di sebelah
//! executable (portable), bukan di registry — supaya mudah dipindah, dicadangkan, dan
//! diperiksa dengan mata.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Version label of the application, taken from the `VERSION` file at the repository root by
/// `build.rs`. Not `CARGO_PKG_VERSION`: Cargo demands `x.y.z`, while the shipped label is `1.0`,
/// and having two of them is what made the GUI and the HTTP payload disagree.
pub const VERSION: &str = env!("WB_VERSION");
/// Port default: tidak dipakai layanan umum lain (80/8080/3000/5000/8000 sudah ramai).
pub const DEFAULT_HTTP_PORT: u16 = 17777;
pub const CONFIG_FILE_NAME: &str = "weightbridge.config.json";

/// Salt + hash disimpan, kata sandi aslinya tidak pernah ditulis ke disk.
const PASSWORD_ROUNDS: u32 = 20_000;

fn hash_password(salt: &str, password: &str) -> String {
    let mut digest = Sha256::digest(format!("{salt}:{password}").as_bytes()).to_vec();
    for _ in 0..PASSWORD_ROUNDS {
        let mut h = Sha256::new();
        h.update(&digest);
        h.update(salt.as_bytes());
        digest = h.finalize().to_vec();
    }
    hex::encode(digest)
}

fn new_salt() -> String {
    // Salt tidak perlu rahasia, hanya harus berbeda tiap kali. Waktu + pid + alamat
    // memori cukup, dan tidak menambah dependensi `rand` hanya untuk ini.
    let seed = format!(
        "{}:{}:{:p}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::process::id(),
        &DEFAULT_HTTP_PORT as *const u16
    );
    hex::encode(&Sha256::digest(seed.as_bytes())[..8])
}

// ─────────────────────────────────────────────────────────── serial

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SerialConfig {
    /// Contoh di Windows: "COM3". Kosong = belum dipilih.
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub parity: String,
    pub stop_bits: u8,
    pub flow_control: String,
    pub read_timeout_ms: u64,
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud_rate: 9600,
            data_bits: 8,
            parity: "none".into(),
            stop_bits: 1,
            flow_control: "none".into(),
            read_timeout_ms: 200,
        }
    }
}

// ─────────────────────────────────────────────────────────── framing

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FramingConfig {
    /// "crlf" | "cr" | "lf" | "stx" (STX…ETX) | "any" (tiap potongan bacaan = satu frame).
    pub mode: String,
    /// Buang frame yang lebih panjang dari ini; melindungi dari buffer tak pernah putus.
    pub max_frame_len: usize,
    /// Berapa lama menunggu delimiter sebelum potongan dianggap frame utuh (mode "any").
    pub flush_after_ms: u64,
}

impl Default for FramingConfig {
    fn default() -> Self {
        Self {
            mode: "cr".into(),
            max_frame_len: 256,
            flush_after_ms: 300,
        }
    }
}

// ─────────────────────────────────────────────────────────── parser

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ParserConfig {
    /// Regex yang punya grup bernama `weight` (wajib) serta opsional `stable` dan `unit`.
    pub pattern: String,
    pub unit: String,
    /// Nilai terbaca × multiplier. Pakai 0.001 bila indikator mengirim gram.
    pub multiplier: f64,
    /// Pemisah desimal yang dipakai indikator: "." atau ",".
    pub decimal_separator: String,
    /// Token yang menandakan timbangan stabil / tidak stabil (mis. "ST" / "US").
    pub stable_token: String,
    pub unstable_token: String,
}

impl Default for ParserConfig {
    fn default() -> Self {
        Self {
            // Default sengaja longgar: ambil angka pertama yang masuk akal. Cocok untuk
            // banyak indikator yang mengirim "+000123.4" atau "  12.34 kg".
            pattern: r"(?P<weight>[+-]?\d+(?:[.,]\d+)?)".into(),
            unit: "kg".into(),
            multiplier: 1.0,
            decimal_separator: ".".into(),
            stable_token: "ST".into(),
            unstable_token: "US".into(),
        }
    }
}

/// Presets offered in the GUI. All of them are plain regexes — there is no
/// brand-specific code, so an unlisted brand can still be used.
pub const PRESETS: &[(&str, &str)] = &[
    (
        "First number (universal)",
        r"(?P<weight>[+-]?\d+(?:[.,]\d+)?)",
    ),
    (
        "Toledo / Mettler: ST,GS,+000123.4 kg",
        r"(?i)(?P<stable>ST|US)\s*,\s*(?:GS|NT)\s*,\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?",
    ),
    (
        "CAS / Excell: ST,  12.34kg",
        r"(?i)(?P<stable>ST|US)\s*[,\s]\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?",
    ),
    (
        "No status, with unit: 12.34 kg",
        r"(?i)(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)",
    ),
];

// ─────────────────────────────────────────────────────────── http

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HttpConfig {
    /// false = hanya 127.0.0.1 yang bisa menghubungi (default). true = seluruh LAN.
    pub lan_enabled: bool,
    pub port: u16,
    /// Origin untuk header CORS. "*" = semua (praktis untuk aplikasi web internal).
    pub cors_origin: String,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            lan_enabled: false,
            port: DEFAULT_HTTP_PORT,
            cors_origin: "*".into(),
        }
    }
}

impl HttpConfig {
    pub fn bind_addr(&self) -> String {
        let host = if self.lan_enabled { "0.0.0.0" } else { "127.0.0.1" };
        format!("{host}:{}", self.port)
    }
}

// ─────────────────────────────────────────────────────────── stabilitas

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StabilityConfig {
    /// Selisih maksimum (dalam satuan timbangan) agar dua bacaan dianggap sama.
    pub tolerance: f64,
    /// Berapa lama nilai harus bertahan sebelum dinyatakan stabil.
    pub hold_ms: u64,
}

impl Default for StabilityConfig {
    fn default() -> Self {
        Self {
            tolerance: 0.05,
            hold_ms: 600,
        }
    }
}

// ─────────────────────────────────────────────────────────── watchdog

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WatchdogConfig {
    /// Tidak ada frame sah selama sekian detik → port dibuka ulang otomatis.
    pub no_frame_restart_s: u64,
    pub check_interval_ms: u64,
    /// Setelah sekian kali buka-ulang berturut-turut gagal, proses dijalankan ulang
    /// penuh (0 = jangan pernah). Berguna bila driver COM port mengunci.
    pub restart_process_after_failures: u32,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            no_frame_restart_s: 10,
            check_interval_ms: 1000,
            restart_process_after_failures: 0,
        }
    }
}

// ─────────────────────────────────────────────────────────── simulator

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SimulatorConfig {
    pub enabled: bool,
    /// Berat tujuan (kg).
    pub target: f64,
    /// Kenaikan per langkah saat mendekati target.
    pub ramp_step: f64,
    pub interval_ms: u64,
    /// Guncangan acak ± nilai ini pada tiap langkah.
    pub jitter: f64,
    /// Lama menahan berat stabil sebelum turun ke nol.
    pub hold_ms: u64,
    /// Lama berhenti di nol sebelum siklus berikutnya.
    pub zero_pause_ms: u64,
}

impl Default for SimulatorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            target: 25.0,
            ramp_step: 1.5,
            interval_ms: 200,
            jitter: 0.02,
            hold_ms: 4000,
            zero_pause_ms: 3000,
        }
    }
}

// ─────────────────────────────────────────────────────────── keamanan

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SecurityConfig {
    pub password_salt: String,
    pub password_hash: String,
}

impl SecurityConfig {
    pub fn has_password(&self) -> bool {
        !self.password_hash.is_empty()
    }

    pub fn set_password(&mut self, password: &str) {
        if password.is_empty() {
            self.clear_password();
            return;
        }
        let salt = new_salt();
        self.password_hash = hash_password(&salt, password);
        self.password_salt = salt;
    }

    pub fn verify(&self, password: &str) -> bool {
        if !self.has_password() {
            return true; // tanpa kata sandi: semua boleh
        }
        let candidate = hash_password(&self.password_salt, password);
        // Perbandingan waktu-tetap sederhana.
        let a = candidate.as_bytes();
        let b = self.password_hash.as_bytes();
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    pub fn clear_password(&mut self) {
        self.password_salt.clear();
        self.password_hash.clear();
    }

    /// Kata sandi disimpan di berkasnya sendiri, bukan di dalam konfigurasi:
    /// menghapus `weightbridge.config.json` tidak boleh membuka panel admin.
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map(Some).map_err(|e| {
                format!("cannot read the password file ({}): {e}", path.display())
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot open the password file: {e}")),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if !self.has_password() {
            // Tanpa kata sandi tidak ada yang perlu disimpan; berkas lama dihapus
            // supaya "hapus kata sandi" benar-benar berlaku.
            return match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("could not remove the password file: {e}")),
            };
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("cannot serialise the password: {e}"))?;
        std::fs::write(path, json).map_err(|e| format!("could not write the password file: {e}"))
    }
}

// ─────────────────────────────────────────────────────────── tampilan

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiConfig {
    /// "gelap" | "terang". Disimpan supaya pilihan tampilan bertahan antar-jalan.
    pub theme: String,
    /// Tombol X menyembunyikan jendela ke tray, bukan menutup program. Ini yang membuat
    /// jembatan tetap berjalan walau pengguna merasa sudah "menutup" aplikasinya.
    pub minimize_to_tray: bool,
    /// Mulai tanpa jendela sama sekali (langsung di tray). Cocok untuk komputer yang
    /// dinyalakan otomatis dan tidak dipakai orang seharian.
    pub start_hidden: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "gelap".into(),
            minimize_to_tray: true,
            start_hidden: false,
        }
    }
}

// ─────────────────────────────────────────────────────────── Config

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub serial: SerialConfig,
    pub framing: FramingConfig,
    pub parser: ParserConfig,
    pub http: HttpConfig,
    pub stability: StabilityConfig,
    pub watchdog: WatchdogConfig,
    pub simulator: SimulatorConfig,
    pub security: SecurityConfig,
    pub ui: UiConfig,
}

impl Config {
    /// Lokasi berkas konfigurasi: di samping executable supaya portable.
    pub fn default_path() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join(CONFIG_FILE_NAME)))
            .unwrap_or_else(|| PathBuf::from(CONFIG_FILE_NAME))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let cfg = match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(|c: Config| c.normalized())
                .map_err(|e| format!("cannot read the configuration ({}): {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default().normalized(),
            Err(e) => return Err(format!("cannot open the configuration: {e}")),
        };
        Ok(cfg.with_stored_security(path))
    }

    /// Berkas kata sandi admin, di samping konfigurasi.
    pub fn security_path(path: &Path) -> PathBuf {
        path.with_file_name("weightbridge.security.json")
    }

    /// Ambil kata sandi dari berkas terpisah. Konfigurasi lama yang masih menyimpan
    /// hash di dalam JSON-nya dipindahkan sekali ke berkas itu.
    pub fn with_stored_security(mut self, path: &Path) -> Self {
        let sec_path = Self::security_path(path);
        match SecurityConfig::load(&sec_path) {
            Ok(Some(sec)) => self.security = sec,
            Ok(None) if self.security.has_password() => {
                let _ = self.security.save(&sec_path);
            }
            _ => {}
        }
        self
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        // Kata sandi ditulis ke berkasnya sendiri lebih dulu, lalu konfigurasi
        // disimpan tanpa hash supaya tidak ada dua sumber kebenaran.
        self.security.save(&Self::security_path(path))?;

        let mut tersimpan = self.clone().normalized();
        tersimpan.security = SecurityConfig::default();

        let json = serde_json::to_string_pretty(&tersimpan)
            .map_err(|e| format!("cannot serialise the configuration: {e}"))?;
        // Tulis ke berkas sementara lalu ganti nama: kalau listrik mati saat menulis,
        // konfigurasi lama tetap utuh.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| format!("could not write the configuration: {e}"))?;

        // Di Windows `rename` MENOLAK menimpa berkas yang sudah ada (berbeda dari Linux),
        // sehingga penyimpanan kedua kali akan gagal. Karena itu berkas lama dipindah ke
        // `.bak` lebih dulu — bukan dihapus, supaya masih bisa dipulihkan.
        let backup = path.with_extension("json.bak");
        if path.exists() {
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(path, &backup)
                .map_err(|e| format!("could not prepare the previous configuration file: {e}"))?;
        }
        std::fs::rename(&tmp, path).map_err(|e| format!("could not save the configuration: {e}"))
    }

    /// Menjepit nilai yang mustahil agar program tidak gagal start karena salah ketik.
    pub fn normalized(mut self) -> Self {
        self.serial.baud_rate = self.serial.baud_rate.clamp(300, 921_600);
        if !(5..=8).contains(&self.serial.data_bits) {
            self.serial.data_bits = 8;
        }
        if !matches!(self.serial.stop_bits, 1 | 2) {
            self.serial.stop_bits = 1;
        }
        self.serial.read_timeout_ms = self.serial.read_timeout_ms.clamp(20, 5_000);
        if self.http.port == 0 {
            self.http.port = DEFAULT_HTTP_PORT;
        }
        if self.parser.multiplier == 0.0 || !self.parser.multiplier.is_finite() {
            self.parser.multiplier = 1.0;
        }
        if self.parser.pattern.trim().is_empty() {
            self.parser.pattern = ParserConfig::default().pattern;
        }
        if self.parser.unit.trim().is_empty() {
            self.parser.unit = "kg".into();
        }
        if self.parser.decimal_separator != "," {
            self.parser.decimal_separator = ".".into();
        }
        self.stability.tolerance = self.stability.tolerance.max(0.0);
        self.framing.max_frame_len = self.framing.max_frame_len.clamp(8, 4_096);
        self.watchdog.no_frame_restart_s = self.watchdog.no_frame_restart_s.clamp(2, 3_600);
        self.watchdog.check_interval_ms = self.watchdog.check_interval_ms.clamp(200, 60_000);
        self.simulator.interval_ms = self.simulator.interval_ms.clamp(20, 10_000);
        self.simulator.ramp_step = self.simulator.ramp_step.max(0.001);
        self.simulator.jitter = self.simulator.jitter.max(0.0);
        if !matches!(self.ui.theme.as_str(), "gelap" | "terang") {
            self.ui.theme = UiConfig::default().theme;
        }
        self
    }

    /// Konfigurasi tanpa rahasia — aman ditampilkan lewat HTTP.
    pub fn masked_json(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or(serde_json::json!({}));
        if let Some(sec) = v.get_mut("security").and_then(|s| s.as_object_mut()) {
            let has = self.security.has_password();
            sec.insert("password_salt".into(), serde_json::Value::String(String::new()));
            sec.insert("password_hash".into(), serde_json::Value::String(String::new()));
            sec.insert("has_password".into(), serde_json::Value::Bool(has));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bind_is_loopback_and_port_is_17777() {
        let cfg = Config::default();
        assert!(!cfg.http.lan_enabled);
        assert_eq!(cfg.http.port, DEFAULT_HTTP_PORT);
        assert_eq!(cfg.http.bind_addr(), "127.0.0.1:17777");
    }

    /// The version has exactly one source, and the crates that report it agree.
    ///
    /// This is not decoration: the GUI footer and `GET /api/status` used to announce `1.0` and
    /// `1.0.0` for the same binary. Anybody reintroducing a second source — a literal, or another
    /// `env!("CARGO_PKG_VERSION")` — fails here instead of shipping two versions of one program.
    #[test]
    fn version_comes_from_the_version_file() {
        let from_file = include_str!("../../VERSION").trim();

        assert_eq!(crate::config::VERSION, from_file, "config must report the VERSION file");
        assert_eq!(crate::state::VERSION, from_file, "state must re-use that constant, not a copy");
        assert!(
            from_file.chars().next().is_some_and(|c| c.is_ascii_digit()),
            "the VERSION file should start with a digit, got {from_file:?}"
        );
    }

    #[test]
    fn lan_toggle_changes_bind_address() {
        let mut cfg = Config::default();
        cfg.http.lan_enabled = true;
        assert_eq!(cfg.http.bind_addr(), "0.0.0.0:17777");
    }

    #[test]
    fn password_roundtrip_and_clear() {
        let mut cfg = Config::default();
        assert!(!cfg.security.has_password());
        assert!(cfg.security.verify("apa saja")); // tanpa kata sandi = terbuka

        cfg.security.set_password("rahasia-123");
        assert!(cfg.security.has_password());
        assert!(cfg.security.verify("rahasia-123"));
        assert!(!cfg.security.verify("salah"));
        assert!(!cfg.security.verify(""));

        // Salt berbeda → hash berbeda untuk kata sandi yang sama.
        let mut lain = Config::default();
        lain.security.set_password("rahasia-123");
        assert_ne!(cfg.security.password_hash, lain.security.password_hash);

        cfg.security.clear_password();
        assert!(!cfg.security.has_password());
        assert!(cfg.security.verify("apa saja"));
    }

    #[test]
    fn deleting_the_config_keeps_the_admin_password() {
        let dir = std::env::temp_dir().join(format!("wb-test-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("weightbridge.config.json");
        let _ = std::fs::remove_file(Config::security_path(&path));

        let mut cfg = Config::default();
        cfg.security.set_password("rahasia-123");
        let hash = cfg.security.password_hash.clone();
        cfg.save(&path).unwrap();

        // Hash tidak ikut ditulis ke JSON konfigurasi.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&hash), "hash tidak boleh ada di konfigurasi");
        assert!(Config::security_path(&path).exists());

        // Hapus konfigurasi: kata sandi harus tetap berlaku.
        std::fs::remove_file(&path).unwrap();
        let back = Config::load(&path).unwrap();
        assert!(back.security.has_password());
        assert!(back.security.verify("rahasia-123"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn removing_the_password_deletes_its_file() {
        let dir = std::env::temp_dir().join(format!("wb-test-pw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cfg.json");
        let _ = std::fs::remove_file(Config::security_path(&path));

        let mut cfg = Config::default();
        cfg.security.set_password("abc");
        cfg.save(&path).unwrap();
        assert!(Config::security_path(&path).exists());

        cfg.security.clear_password();
        cfg.save(&path).unwrap();
        assert!(!Config::security_path(&path).exists());
        std::fs::remove_file(&path).ok();
        assert!(!Config::load(&path).unwrap().security.has_password());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn inline_password_moves_to_its_own_file() {
        let dir = std::env::temp_dir().join(format!("wb-test-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cfg.json");
        let _ = std::fs::remove_file(Config::security_path(&path));

        let mut cfg = Config::default();
        cfg.security.set_password("abc");
        // Berkas lama: hash masih di dalam JSON.
        std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
        assert!(!Config::security_path(&path).exists());

        let back = Config::load(&path).unwrap();
        assert!(back.security.verify("abc"));
        assert!(Config::security_path(&path).exists(), "harus dipindahkan");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_password_means_no_password() {
        let mut cfg = Config::default();
        cfg.security.set_password("ada");
        cfg.security.set_password("");
        assert!(!cfg.security.has_password());
    }

    #[test]
    fn normalized_clamps_impossible_values() {
        let mut cfg = Config::default();
        cfg.serial.baud_rate = 1;
        cfg.serial.data_bits = 3;
        cfg.serial.stop_bits = 7;
        cfg.http.port = 0;
        cfg.parser.multiplier = 0.0;
        cfg.parser.pattern = "   ".into();
        let cfg = cfg.normalized();
        assert_eq!(cfg.serial.baud_rate, 300);
        assert_eq!(cfg.serial.data_bits, 8);
        assert_eq!(cfg.serial.stop_bits, 1);
        assert_eq!(cfg.http.port, DEFAULT_HTTP_PORT);
        assert_eq!(cfg.parser.multiplier, 1.0);
        assert!(!cfg.parser.pattern.trim().is_empty());
    }

    #[test]
    fn masked_json_hides_hash_but_reports_presence() {
        let mut cfg = Config::default();
        cfg.security.set_password("x");
        let v = cfg.masked_json();
        assert_eq!(v["security"]["password_hash"], "");
        assert_eq!(v["security"]["password_salt"], "");
        assert_eq!(v["security"]["has_password"], true);
        assert!(!v.to_string().contains(&cfg.security.password_hash));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("wb-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cfg.json");

        let mut cfg = Config::default();
        cfg.serial.port = "COM7".into();
        cfg.parser.multiplier = 0.001;
        cfg.security.set_password("abc");
        cfg.save(&path).unwrap();

        let back = Config::load(&path).unwrap();
        assert_eq!(back.serial.port, "COM7");
        assert_eq!(back.parser.multiplier, 0.001);
        assert!(back.security.verify("abc"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn saving_twice_overwrites_and_keeps_backup() {
        // Regresi untuk Windows: `rename` di sana tidak menimpa berkas yang ada, sehingga
        // penyimpanan kedua kali dulu gagal.
        let dir = std::env::temp_dir().join(format!("wb-test-save2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cfg.json");

        let mut cfg = Config::default();
        cfg.serial.port = "COM1".into();
        cfg.save(&path).unwrap();

        cfg.serial.port = "COM2".into();
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap().serial.port, "COM2");

        // Berkas .bak menyimpan versi sebelumnya.
        let backup = path.with_extension("json.bak");
        assert!(backup.exists(), "versi lama harus tersimpan sebagai .bak");
        let lama: Config = serde_json::from_str(&std::fs::read_to_string(&backup).unwrap()).unwrap();
        assert_eq!(lama.serial.port, "COM1");

        // Tidak ada berkas sementara yang tertinggal.
        assert!(!path.with_extension("json.tmp").exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_yields_defaults_and_broken_file_yields_error() {
        let dir = std::env::temp_dir().join(format!("wb-test-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nope.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default().normalized());

        let broken = dir.join("broken.json");
        std::fs::write(&broken, "{ bukan json").unwrap();
        assert!(Config::load(&broken).is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ui_defaults_to_dark_and_minimize_to_tray() {
        let cfg = Config::default();
        assert_eq!(cfg.ui.theme, "gelap");
        assert!(cfg.ui.minimize_to_tray, "menutup jendela tidak boleh mematikan jembatan");
        assert!(!cfg.ui.start_hidden);
    }

    #[test]
    fn unknown_theme_falls_back_to_default() {
        let mut cfg = Config::default();
        cfg.ui.theme = "neon-pink".into();
        assert_eq!(cfg.clone().normalized().ui.theme, "gelap");
        cfg.ui.theme = "terang".into();
        assert_eq!(cfg.normalized().ui.theme, "terang");
    }

    #[test]
    fn ui_section_survives_older_config_files_without_it() {
        // Berkas konfigurasi lama belum punya bagian "ui" — harus tetap terbaca.
        let lama = r#"{"serial":{"port":"COM4"},"http":{"port":18000}}"#;
        let cfg: Config = serde_json::from_str(lama).unwrap();
        let cfg = cfg.normalized();
        assert_eq!(cfg.serial.port, "COM4");
        assert_eq!(cfg.http.port, 18000);
        assert_eq!(cfg.ui.theme, "gelap");
        assert!(cfg.ui.minimize_to_tray);
    }

    #[test]
    fn every_preset_regex_compiles_and_has_weight_group() {
        for (name, pattern) in PRESETS {
            let re = regex::Regex::new(pattern).unwrap_or_else(|e| panic!("preset {name}: {e}"));
            assert!(re.capture_names().flatten().any(|n| n == "weight"), "preset {name} tanpa grup weight");
        }
    }
}
