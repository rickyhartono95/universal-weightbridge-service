//! Inti jembatan weightbridge.
//!
//! Dipisah dari GUI supaya logika yang menentukan angka (pemotongan frame, pembacaan
//! angka, penilaian stabil, pengawasan port) bisa diuji tanpa membuka jendela — dan
//! supaya GUI hanya tinggal menampilkan keadaan yang sudah dihitung di sini.

pub mod config;
pub mod engine;
pub mod http_api;
pub mod logging;
pub mod parser;
pub mod serial_worker;
pub mod simulator;
pub mod stability;
pub mod state;

pub use config::{Config, DEFAULT_HTTP_PORT, VERSION};
pub use engine::{Command, Engine};
pub use logging::Logger;
pub use state::{Reading, Shared, Snapshot};
