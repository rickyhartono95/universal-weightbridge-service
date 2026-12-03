// Tanpa jendela konsol hitam di Windows saat dijalankan dengan klik dua kali.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

//! GUI jembatan weightbridge.
//!
//! Jendela ini hanya **menampilkan** dan **mengubah pengaturan**; seluruh pekerjaan
//! (membaca serial, melayani HTTP, simulator) dijalankan mesin di `weighbridge-core`.
//! Karena itu menutup jendela tidak mematikan timbangan — ia hanya menyembunyikan diri ke
//! system tray, dan ikon di tray menjadi penanda bahwa jembatan masih hidup.

mod theme;
mod tray;
mod win32;

use eframe::egui;
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::Palette;
use tray::Tray;
use weighbridge_core::config::PRESETS;
use weighbridge_core::parser::FrameParser;
use weighbridge_core::serial_worker;
use weighbridge_core::{Command, Config, Engine, Logger, Snapshot};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Status,
    Pengaturan,
    Simulator,
    Log,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Status => "Status",
            Tab::Pengaturan => "Pengaturan",
            Tab::Simulator => "Simulator",
            Tab::Log => "Log",
        }
    }
}

struct App {
    engine: Engine,
    logger: Arc<Logger>,
    snapshot: Snapshot,
    config: Config,
    tab: Tab,
    dark: bool,
    // Kata sandi: hanya untuk membuka kunci penyuntingan pada sesi ini.
    unlocked: bool,
    password_input: String,
    new_password: String,
    password_repeat: String,
    ports: Vec<String>,
    ports_refreshed: Instant,
    notice: Option<(String, bool)>,
    tray: Option<Tray>,
    tray_note: Option<String>,
    first_frame: bool,
    /// Sedang benar-benar ditutup (bukan disembunyikan) — mencegah permintaan tutup berulang.
    closing: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Satu program saja yang boleh berjalan. Klik dua kali pada .exe saat program sudah
        // hidup akan memunculkan jendelanya, bukan menjalankan salinan kedua yang berebut
        // port dan berkas konfigurasi yang sama.
        if !win32::acquire_single_instance() {
            match win32::show_existing() {
                Ok(()) => {}
                Err(err) => eprintln!("program sudah berjalan, tetapi jendelanya tidak bisa ditampilkan: {err}"),
            }
            std::process::exit(0);
        }

        let config_path = Config::default_path();
        let logger = Logger::new(config_path.with_file_name("weightbridge.log"));
        let engine = Engine::start(config_path, logger.clone());
        let config = engine
            .config()
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default();

        let dark = config.ui.theme != "terang";
        theme::apply(&cc.egui_ctx, dark);

        let (tray, tray_note) = match Tray::spawn(cc.egui_ctx.clone(), engine.sender(), logger.clone()) {
            Ok(tray) => (Some(tray), None),
            Err(err) => {
                logger.warn(format!("system tray tidak tersedia: {err}"));
                (
                    None,
                    Some(format!(
                        "Ikon tray tidak bisa dibuat ({err}). Program tetap berjalan; \
                         menutup jendela akan mematikan jembatan."
                    )),
                )
            }
        };

        Self {
            snapshot: engine.shared().snapshot(),
            engine,
            logger,
            config,
            tab: Tab::Status,
            dark,
            unlocked: false,
            password_input: String::new(),
            new_password: String::new(),
            password_repeat: String::new(),
            ports: serial_worker::available_ports(),
            ports_refreshed: Instant::now(),
            notice: None,
            tray,
            tray_note,
            first_frame: true,
            closing: false,
        }
    }

    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn locked(&self) -> bool {
        self.config.security.has_password() && !self.unlocked
    }

    fn reload_ports(&mut self) {
        self.ports = serial_worker::available_ports();
        self.ports_refreshed = Instant::now();
    }

    fn apply(&mut self) {
        // Pola yang tidak sah ditolak di sini, bukan setelah diterapkan: kalau lolos,
        // pembaca serial akan berhenti dan pengguna hanya melihat "tidak ada data".
        if let Err(err) = FrameParser::new(&self.config.parser) {
            self.notice = Some((format!("Pola frame ditolak: {err}"), false));
            return;
        }
        let config = self.config.clone().normalized();
        self.config = config.clone();
        self.engine.send(Command::ApplyConfig(Box::new(config)));
        self.notice = Some((
            "Konfigurasi diterapkan dan disimpan; port serial dibuka ulang.".into(),
            true,
        ));
    }

    /// Pengaturan tampilan disimpan tanpa menyentuh port serial: mengubah tema tidak boleh
    /// membuat pembacaan timbangan terputus sesaat.
    fn save_ui_settings(&mut self, ctx: &egui::Context) {
        let config = self.config.clone().normalized();
        self.config = config.clone();
        self.engine.send(Command::SaveConfigOnly(Box::new(config)));
        theme::apply(ctx, self.dark);
        self.notice = Some(("Pengaturan tampilan disimpan.".into(), true));
    }

    fn hide_to_tray(&mut self) -> bool {
        if self.tray.is_none() {
            self.notice = Some((
                "Ikon tray tidak tersedia, jendela tidak bisa disembunyikan.".into(),
                false,
            ));
            return false;
        }
        match win32::hide() {
            Ok(()) => true,
            Err(err) => {
                // Jangan pernah menyembunyikan jendela bila tidak ada jalan untuk
                // memunculkannya lagi — itu yang membuat program tampak "hilang".
                self.notice = Some((format!("Jendela tidak bisa disembunyikan: {err}"), false));
                false
            }
        }
    }

    /// Keluar dari dalam jendela (alternatif menu tray).
    fn quit(&mut self) -> ! {
        self.logger.info("keluar atas permintaan pengguna");
        self.engine.stop();
        std::process::exit(0);
    }

    fn handle_window_state(&mut self, ctx: &egui::Context) {
        if self.first_frame {
            self.first_frame = false;
            if self.config.ui.start_hidden {
                self.hide_to_tray();
            }
        }

        if self.closing || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }

        // Menutup jendela = pindah ke tray, tetapi hanya bila penyembunyiannya berhasil.
        if self.config.ui.minimize_to_tray && self.tray.is_some() {
            // Batalkan penutupan LEBIH DULU: kalau urutannya dibalik, aplikasi bisa telanjur
            // berhenti saat jendela sudah tersembunyi.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.hide_to_tray() {
                // Penyembunyian gagal: sungguh tutup, jangan tinggalkan jendela "hilang".
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.snapshot = self.engine.shared().snapshot();
        self.handle_window_state(ctx);

        if self.ports_refreshed.elapsed() > Duration::from_secs(5) {
            self.reload_ports();
        }
        // Jendela ikut hidup walau tidak disentuh, supaya angka bergerak sendiri.
        ctx.request_repaint_after(Duration::from_millis(200));

        self.ui_header(ctx);
        self.ui_tabs(ctx);

        let latar = self.palette().bg;
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(latar).inner_margin(egui::Margin::same(16.0)))
            .show(ctx, |ui| match self.tab {
            Tab::Status => self.ui_status(ui),
            Tab::Pengaturan => self.ui_pengaturan(ui),
            Tab::Simulator => self.ui_simulator(ui),
            Tab::Log => self.ui_log(ui),
        });
    }
}

impl App {
    fn ui_header(&mut self, ctx: &egui::Context) {
        let p = self.palette();
        let snapshot = self.snapshot.clone();

        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(20.0, 14.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("Weightbridge Bridge")
                                .size(19.0)
                                .strong()
                                .color(p.text),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "v{} · jembatan timbangan serial ke HTTP",
                                weighbridge_core::VERSION
                            ))
                            .size(12.0)
                            .color(p.dim),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Keadaan timbangan: yang paling sering dilihat orang di lapangan.
                        let (teks, warna) = if !snapshot.parser_ok {
                            ("POLA FRAME SALAH".to_string(), p.err)
                        } else if snapshot.reading.source == "simulator" {
                            ("SIMULATOR AKTIF".to_string(), p.warn)
                        } else if snapshot.serial_open {
                            (
                                match snapshot.last_frame_age_ms {
                                    Some(age) => format!("TERHUBUNG · {} lalu", format_age(age)),
                                    None => "TERHUBUNG".to_string(),
                                },
                                p.ok,
                            )
                        } else {
                            ("MENUNGGU PERANGKAT".to_string(), p.dim)
                        };
                        ui.label(egui::RichText::new(teks).size(12.5).strong().color(warna));
                        let (titik, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(titik.center(), 4.5, warna);

                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(if self.dark { "Tema: Gelap" } else { "Tema: Terang" })
                                        .size(13.0)
                                        .color(p.text),
                                )
                                .fill(p.card_alt)
                                .stroke(egui::Stroke::new(1.0_f32, p.border))
                                .rounding(egui::Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            self.dark = !self.dark;
                            self.config.ui.theme = if self.dark { "gelap".into() } else { "terang".into() };
                            self.save_ui_settings(ctx);
                        }

                        if self.tray.is_some()
                            && ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Sembunyikan ke tray").size(13.0).color(p.text),
                                    )
                                    .fill(p.card_alt)
                                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                                    .rounding(egui::Rounding::same(8.0)),
                                )
                                .clicked()
                        {
                            self.hide_to_tray();
                        }
                    });
                });
            });
    }

    fn ui_tabs(&mut self, ctx: &egui::Context) {
        let p = self.palette();
        egui::TopBottomPanel::top("tabs")
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(20.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for tab in [Tab::Status, Tab::Pengaturan, Tab::Simulator, Tab::Log] {
                        if theme::tab(ui, &p, self.tab == tab, tab.label()) {
                            self.tab = tab;
                        }
                    }
                });
                ui.add_space(6.0);
            });
    }

    fn ui_status(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let snapshot = self.snapshot.clone();

        let port_teks = if snapshot.port.is_empty() {
            "—".to_string()
        } else {
            snapshot.port.clone()
        };
        let http_teks = if snapshot.http_addr.is_empty() {
            "—".to_string()
        } else {
            format!("http://{}", snapshot.http_addr)
        };

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(8.0);

            // ── kartu bacaan ────────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        theme::label(ui, &p, "berat terbaca");
                        ui.horizontal(|ui| {
                            let color = if snapshot.reading.stable { p.ok } else { p.warn };
                            ui.label(
                                egui::RichText::new(format!("{:>9.3}", snapshot.reading.weight))
                                    .monospace()
                                    .size(64.0)
                                    .extra_letter_spacing(-1.5)
                                    .strong()
                                    .color(color),
                            );
                            ui.add_space(2.0);
                            ui.label(egui::RichText::new(&snapshot.reading.unit).size(22.0).color(p.dim));
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let (teks, warna) = if snapshot.reading.stable {
                                ("STABIL", p.ok)
                            } else {
                                ("BELUM STABIL", p.warn)
                            };
                            theme::pill(ui, teks, warna, warna.gamma_multiply(0.18));
                            ui.add_space(6.0);
                            theme::hint(
                                ui,
                                &p,
                                &match snapshot.last_frame_age_ms {
                                    Some(age) => format!("bacaan {} lalu", format_age(age)),
                                    None => "belum ada bacaan".to_string(),
                                },
                            );
                        });
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
                        ui.vertical(|ui| {
                            theme::label(ui, &p, "frame mentah");
                            ui.add_space(4.0);
                            egui::Frame::none()
                                .fill(p.card_alt)
                                .stroke(egui::Stroke::new(1.0_f32, p.border))
                                .rounding(egui::Rounding::same(8.0))
                                .inner_margin(egui::Margin::symmetric(12.0, 9.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(if snapshot.reading.raw.is_empty() {
                                            "(belum ada)".to_string()
                                        } else {
                                            snapshot.reading.raw.clone()
                                        })
                                        .monospace()
                                        .size(13.0)
                                        .color(p.dim),
                                    );
                                });
                        });
                    });
                });
            });

            ui.add_space(12.0);

            // ── grid informasi ─────────────────────────────────────────────
            egui::Grid::new("status-info")
                .num_columns(3)
                .spacing([10.0, 10.0])
                .show(ui, |ui| {
                    theme::kv(ui, &p, "port serial", &port_teks, None);
                    theme::kv(ui, &p, "sumber", &snapshot.reading.source, None);
                    theme::kv(ui, &p, "alamat http", &http_teks, None);
                    ui.end_row();

                    theme::kv(
                        ui,
                        &p,
                        "akses",
                        if snapshot.lan_enabled { "lokal + LAN" } else { "lokal saja" },
                        None,
                    );
                    theme::kv(ui, &p, "frame diterima", &snapshot.frames.to_string(), None);
                    theme::kv(
                        ui,
                        &p,
                        "buka ulang otomatis",
                        &snapshot.restarts.to_string(),
                        if snapshot.restarts > 0 { Some(p.warn) } else { None },
                    );
                    ui.end_row();

                    theme::kv(
                        ui,
                        &p,
                        "kata sandi",
                        if self.config.security.has_password() { "terpasang" } else { "tidak ada" },
                        None,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "pola frame",
                        if snapshot.parser_ok { "sah" } else { "tidak sah" },
                        if snapshot.parser_ok { None } else { Some(p.err) },
                    );
                    theme::kv(ui, &p, "berjalan", &format_duration(snapshot.uptime_s), None);
                    ui.end_row();
                });

            if let Some(err) = &snapshot.last_error {
                ui.add_space(12.0);
                egui::Frame::none()
                    .fill(p.err.gamma_multiply(0.12))
                    .stroke(egui::Stroke::new(1.0_f32, p.err.gamma_multiply(0.5)))
                    .rounding(egui::Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(14.0, 11.0))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(err).size(13.5).color(p.err));
                    });
            }

            if let Some(note) = &self.tray_note {
                ui.add_space(12.0);
                theme::hint(ui, &p, note);
            }

            if let Some((msg, ok)) = &self.notice {
                ui.add_space(12.0);
                let color = if *ok { p.ok } else { p.err };
                ui.label(egui::RichText::new(msg).size(13.5).color(color));
            }

            ui.add_space(16.0);
            ui.horizontal_wrapped(|ui| {
                if theme::secondary_button(ui, &p, "Buka ulang port & server") {
                    self.engine.send(Command::Restart);
                    self.notice = Some(("Permintaan buka ulang dikirim.".into(), true));
                }
                if theme::secondary_button(ui, &p, "Uji endpoint /api/weight") {
                    let addr = self.snapshot.http_addr.clone();
                    self.notice = Some(match http_probe(&addr, "/api/weight") {
                        Ok(body) => (format!("Jawaban server: {}", trim_for_display(&body, 260)), true),
                        Err(err) => (format!("Uji gagal: {err}"), false),
                    });
                }
                if theme::secondary_button(ui, &p, "Muat ulang dari berkas") {
                    let path = self.engine.config_path().clone();
                    match Config::load(&path) {
                        Ok(cfg) => {
                            self.config = cfg;
                            self.notice = Some(("Konfigurasi dibaca ulang dari berkas.".into(), true));
                        }
                        Err(err) => self.notice = Some((err, false)),
                    }
                }
                if self.tray.is_some() && theme::secondary_button(ui, &p, "Sembunyikan ke tray") {
                    self.hide_to_tray();
                }
                if theme::secondary_button(ui, &p, "Keluar") {
                    self.quit();
                }
            });
            ui.add_space(8.0);
        });
    }

    fn ui_pengaturan(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        if self.locked() {
            self.ui_unlock(ui);
            return;
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(8.0);

            // ── port serial ────────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Port serial",
                    Some("Sesuaikan dengan kabel dan indikator timbangan Anda."),
                );
                ui.horizontal(|ui| {
                    ui.label("Port");
                    egui::ComboBox::from_id_salt("port-serial")
                        .selected_text(if self.config.serial.port.is_empty() {
                            "(belum dipilih)".to_string()
                        } else {
                            self.config.serial.port.clone()
                        })
                        .show_ui(ui, |ui| {
                            for port in self.ports.clone() {
                                ui.selectable_value(&mut self.config.serial.port, port.clone(), port);
                            }
                        });
                    if theme::secondary_button(ui, &p, "Pindai ulang") {
                        self.reload_ports();
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.config.serial.port)
                        .hint_text("atau ketik langsung: COM3")
                        .desired_width(240.0),
                );

                ui.add_space(10.0);
                egui::Grid::new("serial-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Baud");
                    ui.add(egui::DragValue::new(&mut self.config.serial.baud_rate).range(300..=921_600));
                    ui.label("Data bit");
                    egui::ComboBox::from_id_salt("data-bits")
                        .selected_text(self.config.serial.data_bits.to_string())
                        .show_ui(ui, |ui| {
                            for bits in [5u8, 6, 7, 8] {
                                ui.selectable_value(&mut self.config.serial.data_bits, bits, bits.to_string());
                            }
                        });
                    ui.label("Parity");
                    egui::ComboBox::from_id_salt("parity")
                        .selected_text(self.config.serial.parity.clone())
                        .show_ui(ui, |ui| {
                            for value in ["none", "even", "odd"] {
                                ui.selectable_value(&mut self.config.serial.parity, value.to_string(), value);
                            }
                        });
                    ui.end_row();

                    ui.label("Stop bit");
                    egui::ComboBox::from_id_salt("stop-bits")
                        .selected_text(self.config.serial.stop_bits.to_string())
                        .show_ui(ui, |ui| {
                            for value in [1u8, 2] {
                                ui.selectable_value(&mut self.config.serial.stop_bits, value, value.to_string());
                            }
                        });
                    ui.label("Flow control");
                    egui::ComboBox::from_id_salt("flow-control")
                        .selected_text(self.config.serial.flow_control.clone())
                        .show_ui(ui, |ui| {
                            for value in ["none", "software", "hardware"] {
                                ui.selectable_value(&mut self.config.serial.flow_control, value.to_string(), value);
                            }
                        });
                    ui.label("Batas baca (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.serial.read_timeout_ms).range(20..=5_000));
                    ui.end_row();
                });
            });

            ui.add_space(12.0);

            // ── bentuk data ────────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Bentuk data dari indikator",
                    Some("Yang diatur hanya pola pengambilan angka — berlaku untuk merek apa pun."),
                );
                ui.label("Pemotong frame");
                egui::ComboBox::from_id_salt("framing")
                    .selected_text(self.config.framing.mode.clone())
                    .show_ui(ui, |ui| {
                        for (value, text) in [
                            ("cr", "CR — paling umum"),
                            ("lf", "LF"),
                            ("crlf", "CR + LF"),
                            ("stx", "STX…ETX"),
                            ("any", "tanpa pemisah (potongan bacaan)"),
                        ] {
                            ui.selectable_value(&mut self.config.framing.mode, value.to_string(), text);
                        }
                    });

                ui.add_space(10.0);
                theme::label(ui, &p, "pola regex — wajib punya grup (?P<weight>…)");
                ui.add(
                    egui::TextEdit::multiline(&mut self.config.parser.pattern)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                ui.horizontal_wrapped(|ui| {
                    theme::hint(ui, &p, "Contoh:");
                    for (name, pattern) in PRESETS {
                        if ui.small_button(*name).clicked() {
                            self.config.parser.pattern = (*pattern).to_string();
                        }
                    }
                });

                ui.add_space(10.0);
                egui::Grid::new("parser-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Satuan");
                    ui.add(egui::TextEdit::singleline(&mut self.config.parser.unit).desired_width(70.0));
                    ui.label("Faktor");
                    ui.add(
                        egui::DragValue::new(&mut self.config.parser.multiplier)
                            .speed(0.001)
                            .range(0.000_001..=1_000.0),
                    );
                    ui.end_row();

                    ui.label("Pemisah desimal");
                    egui::ComboBox::from_id_salt("decimal-sep")
                        .selected_text(self.config.parser.decimal_separator.clone())
                        .show_ui(ui, |ui| {
                            for value in [".", ","] {
                                ui.selectable_value(&mut self.config.parser.decimal_separator, value.to_string(), value);
                            }
                        });
                    theme::hint(ui, &p, "token stabil / tidak stabil");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.config.parser.stable_token).desired_width(56.0));
                        ui.add(egui::TextEdit::singleline(&mut self.config.parser.unstable_token).desired_width(56.0));
                    });
                    ui.end_row();
                });
                theme::hint(
                    ui,
                    &p,
                    "Faktor 0,001 dipakai bila indikator mengirim gram tetapi aplikasi memakai kilogram.",
                );
            });

            ui.add_space(12.0);

            // ── jaringan ───────────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(ui, &p, "Jaringan", Some("Default-nya hanya bisa diakses dari komputer ini."));
                ui.checkbox(
                    &mut self.config.http.lan_enabled,
                    "Izinkan akses dari LAN (bukan hanya komputer ini)",
                );
                ui.add_space(8.0);
                egui::Grid::new("http-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Port HTTP");
                    ui.add(egui::DragValue::new(&mut self.config.http.port).range(1..=65_535));
                    ui.label("CORS origin");
                    ui.add(egui::TextEdit::singleline(&mut self.config.http.cors_origin).desired_width(140.0));
                    ui.end_row();
                });
                theme::hint(ui, &p, &format!("Akan dilayani di {}", self.config.http.bind_addr()));
            });

            ui.add_space(12.0);

            // ── kestabilan & pengawasan ────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Kestabilan & pengawasan",
                    Some("Kapan angka dianggap stabil, dan kapan port dibuka ulang sendiri."),
                );
                egui::Grid::new("watch-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Toleransi");
                    ui.add(
                        egui::DragValue::new(&mut self.config.stability.tolerance)
                            .speed(0.005)
                            .range(0.0..=100.0),
                    );
                    ui.label("Tahan stabil (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.stability.hold_ms).range(0..=60_000));
                    ui.end_row();

                    ui.label("Buka ulang bila diam (detik)");
                    ui.add(egui::DragValue::new(&mut self.config.watchdog.no_frame_restart_s).range(2..=3_600));
                    ui.label("Periksa tiap (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.watchdog.check_interval_ms).range(200..=60_000));
                    ui.end_row();
                });
            });

            ui.add_space(12.0);

            // ── tampilan & tray ────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Tampilan & system tray",
                    Some("Berlaku tanpa membuka ulang port serial."),
                );
                ui.label("Tema");
                egui::ComboBox::from_id_salt("theme")
                    .selected_text(if self.dark { "Gelap" } else { "Terang" })
                    .show_ui(ui, |ui| {
                        for (value, text) in [("gelap", "Gelap"), ("terang", "Terang")] {
                            if ui.selectable_value(&mut self.config.ui.theme, value.to_string(), text).clicked() {
                                self.dark = value == "gelap";
                            }
                        }
                    });
                ui.checkbox(
                    &mut self.config.ui.minimize_to_tray,
                    "Menutup jendela menyembunyikan ke tray (pembacaan tetap jalan)",
                );
                ui.checkbox(
                    &mut self.config.ui.start_hidden,
                    "Mulai tanpa jendela — langsung ke tray saat program dijalankan",
                );
                if self.tray.is_none() {
                    theme::hint(ui, &p, "Ikon tray tidak tersedia di mesin ini, jadi dua pilihan di atas tidak berlaku.");
                }
                ui.add_space(8.0);
                if theme::secondary_button(ui, &p, "Simpan pengaturan tampilan") {
                    self.save_ui_settings(ui.ctx());
                }
            });

            ui.add_space(12.0);

            // ── kata sandi ─────────────────────────────────────────────────
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Kata sandi konfigurasi",
                    Some("Mencegah pengaturan diubah orang lain di komputer ini."),
                );
                theme::hint(
                    ui,
                    &p,
                    if self.config.security.has_password() {
                        "Kata sandi terpasang. Kosongkan kedua kolom lalu simpan untuk menghapusnya."
                    } else {
                        "Belum ada kata sandi — siapa pun yang memakai komputer ini bisa mengubah pengaturan."
                    },
                );
                ui.add_space(8.0);
                egui::Grid::new("pw-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Kata sandi baru");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_password)
                            .password(true)
                            .desired_width(220.0),
                    );
                    ui.end_row();
                    ui.label("Ulangi");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.password_repeat)
                            .password(true)
                            .desired_width(220.0),
                    );
                    ui.end_row();
                });
            });

            if let Some((msg, ok)) = &self.notice {
                ui.add_space(12.0);
                ui.label(egui::RichText::new(msg).color(if *ok { p.ok } else { p.err }));
            }

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, &p, "Simpan & Terapkan") {
                    if !self.new_password.is_empty() || !self.password_repeat.is_empty() {
                        if self.new_password != self.password_repeat {
                            self.notice = Some(("Kata sandi baru tidak sama saat diulang.".into(), false));
                        } else {
                            let baru = self.new_password.clone();
                            self.config.security.set_password(&baru);
                            self.new_password.clear();
                            self.password_repeat.clear();
                            self.unlocked = true; // yang baru memasang tidak perlu mengetik ulang
                            self.apply();
                        }
                    } else {
                        self.apply();
                    }
                }
                if theme::secondary_button(ui, &p, "Batalkan perubahan") {
                    if let Ok(cfg) = self.engine.config().lock().map(|c| c.clone()) {
                        self.config = cfg;
                        self.notice = Some(("Perubahan dibatalkan.".into(), true));
                    }
                }
            });
            ui.add_space(10.0);
        });
    }

    fn ui_unlock(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        ui.add_space(50.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new("Pengaturan terkunci").size(20.0).strong().color(p.text));
            ui.add_space(4.0);
            theme::hint(ui, &p, "Masukkan kata sandi konfigurasi untuk membuka penyuntingan.");
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 330.0).max(0.0) / 2.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.password_input)
                        .password(true)
                        .hint_text("kata sandi")
                        .desired_width(210.0),
                );
                if theme::primary_button(ui, &p, "Buka") {
                    if self.config.security.verify(&self.password_input) {
                        self.unlocked = true;
                        self.password_input.clear();
                        self.notice = Some(("Pengaturan dibuka untuk sesi ini.".into(), true));
                    } else {
                        self.notice = Some(("Kata sandi salah.".into(), false));
                    }
                }
            });
            if let Some((msg, ok)) = &self.notice {
                ui.add_space(12.0);
                ui.label(egui::RichText::new(msg).color(if *ok { p.ok } else { p.err }));
            }
            ui.add_space(12.0);
            theme::hint(ui, &p, "Pembacaan berat dan endpoint HTTP tetap berjalan selama pengaturan terkunci.");
        });
    }

    fn ui_simulator(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(8.0);
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Simulator timbangan",
                    Some("Menghasilkan siklus menimbang buatan: nol, naik, stabil, lalu turun."),
                );
                ui.checkbox(&mut self.config.simulator.enabled, "Simulator aktif");

                ui.add_space(10.0);
                egui::Grid::new("sim-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Berat target (kg)");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.target)
                            .speed(0.1)
                            .range(0.0..=200_000.0),
                    );
                    ui.label("Langkah naik");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.ramp_step)
                            .speed(0.1)
                            .range(0.001..=10_000.0),
                    );
                    ui.end_row();

                    ui.label("Interval (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.interval_ms).range(20..=10_000));
                    ui.label("Goncangan (± kg)");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.jitter)
                            .speed(0.005)
                            .range(0.0..=100.0),
                    );
                    ui.end_row();

                    ui.label("Tahan di target (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.hold_ms).range(0..=600_000));
                    ui.label("Diam di nol (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.zero_pause_ms).range(0..=600_000));
                    ui.end_row();
                });

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, &p, "Terapkan simulator") {
                        self.engine.send(Command::SetSimulator {
                            enabled: self.config.simulator.enabled,
                            target: Some(self.config.simulator.target),
                        });
                        self.notice = Some((
                            "Simulator diperbarui. Tekan \"Simpan & Terapkan\" di tab Pengaturan agar tersimpan permanen."
                                .into(),
                            true,
                        ));
                    }
                    if theme::secondary_button(ui, &p, "Matikan simulator") {
                        self.config.simulator.enabled = false;
                        self.engine.send(Command::SetSimulator {
                            enabled: false,
                            target: None,
                        });
                        self.notice = Some(("Simulator dimatikan.".into(), true));
                    }
                });

                ui.add_space(12.0);
                theme::card_alt(&p).show(ui, |ui| {
                    theme::label(ui, &p, "bacaan sekarang");
                    let reading = &self.snapshot.reading;
                    ui.horizontal(|ui| {
                        let color = if reading.stable { p.ok } else { p.warn };
                        ui.label(
                            egui::RichText::new(format!("{:>9.3}", reading.weight))
                                .monospace()
                                .size(34.0)
                                .strong()
                                .color(color),
                        );
                        ui.label(egui::RichText::new(&reading.unit).size(16.0).color(p.dim));
                        ui.add_space(10.0);
                        theme::pill(
                            ui,
                            if reading.stable { "STABIL" } else { "BELUM STABIL" },
                            color,
                            color.gamma_multiply(0.18),
                        );
                    });
                });

                if let Some((msg, ok)) = &self.notice {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(msg).color(if *ok { p.ok } else { p.err }));
                }
            });
            ui.add_space(10.0);
        });
    }

    fn ui_log(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let log_path = self.engine.config_path().with_file_name("weightbridge.log");
        ui.add_space(8.0);
        theme::card_full(ui, &p, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Log").size(16.0).strong().color(p.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_button(ui, &p, "Muat ulang") {
                        self.notice = Some(("Log dimuat ulang dari memori.".into(), true));
                    }
                });
            });
            theme::hint(ui, &p, &format!("Berkas: {}", log_path.display()));
            ui.add_space(10.0);
            egui::Frame::none()
                .fill(p.card_alt)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(egui::Rounding::same(10.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_height(380.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in self.logger.tail(300) {
                                let color = if line.contains("[ERROR]") {
                                    p.err
                                } else if line.contains("[WARN]") {
                                    p.warn
                                } else {
                                    p.dim
                                };
                                ui.label(egui::RichText::new(line).monospace().size(12.5).color(color));
                            }
                        });
                });
        });
        ui.add_space(10.0);
    }
}

/// Panggil endpoint HTTP program sendiri untuk uji cepat dari GUI.
fn http_probe(addr: &str, path: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    if addr.is_empty() {
        return Err("server HTTP belum siap".into());
    }
    // Bila server mengikat 0.0.0.0, hubungi lewat loopback agar tidak bergantung firewall.
    let target = addr.replace("0.0.0.0:", "127.0.0.1:");
    let mut stream = std::net::TcpStream::connect(&target)
        .map_err(|e| format!("tidak bisa menghubungi {target}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes())
        .map_err(|e| format!("gagal mengirim permintaan: {e}"))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|e| format!("gagal membaca jawaban: {e}"))?;
    Ok(raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string())
}

fn trim_for_display(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn format_duration(seconds: u64) -> String {
    let jam = seconds / 3600;
    let menit = (seconds % 3600) / 60;
    let detik = seconds % 60;
    if jam > 0 {
        format!("{jam} jam {menit} mnt")
    } else if menit > 0 {
        format!("{menit} mnt {detik} dtk")
    } else {
        format!("{detik} dtk")
    }
}

fn format_age(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} detik", ms as f64 / 1000.0)
    } else {
        format_duration(ms / 1000)
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([800.0, 580.0])
            .with_title("Weightbridge Bridge")
            .with_icon(tray::window_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Weightbridge Bridge",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
