// No console window on Windows when launched by double-click.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

//! Weightbridge bridge GUI.
//!
//! The window only **shows** readings and lets an administrator edit settings; the
//! work (serial reading, HTTP server, simulator) runs in the engine in
//! `weighbridge-core`.
//!
//! The operator screen is deliberately small: current weight, connection state,
//! restart, exit, and a guarded door to the admin panel. Closing the window hides
//! it to the system tray — the bridge keeps running. The only way out is the
//! Exit button.

/// The icon artwork, shared by the window, the tray and (via `build.rs`) the `.exe` resource.
mod icon_art;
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

/// Nama yang dipakai di judul jendela dan di layar operator.
const APP_NAME: &str = "UNIVERSAL WEIGHTBRIDGE SERVICE";
const REPO_URL: &str = "https://github.com/rickyhartono95/universal-weightbridge-service";

/// The version shown in the footer. It comes from the same constant the HTTP payload uses, so the
/// window and `GET /api/status` can never advertise different versions of the same binary.
fn app_version() -> &'static str {
    weighbridge_core::VERSION
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum View {
    Operator,
    Admin,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum AdminTab {
    Settings,
    Simulator,
    Log,
}

impl AdminTab {
    fn label(self) -> &'static str {
        match self {
            AdminTab::Settings => "Settings",
            AdminTab::Simulator => "Simulator",
            AdminTab::Log => "Log",
        }
    }
}

/// Kategori di dalam tab Settings. Satu kategori = satu kartu, supaya halaman
/// pengaturan tidak menjadi daftar panjang yang harus digulir dari atas ke bawah.
#[derive(PartialEq, Eq, Clone, Copy)]
enum SettingsTab {
    Connection,
    Indicator,
    Network,
    Stability,
    Appearance,
    Security,
}

impl SettingsTab {
    const ALL: [Self; 6] = [
        Self::Connection,
        Self::Indicator,
        Self::Network,
        Self::Stability,
        Self::Appearance,
        Self::Security,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Connection => "Connection",
            Self::Indicator => "Indicator",
            Self::Network => "Network",
            Self::Stability => "Stability",
            Self::Appearance => "Appearance",
            Self::Security => "Security",
        }
    }
}

struct App {
    engine: Engine,
    logger: Arc<Logger>,
    snapshot: Snapshot,
    config: Config,
    view: View,
    admin_tab: AdminTab,
    settings_tab: SettingsTab,
    /// Unlocked for this session only; locking returns to the operator screen.
    admin_unlocked: bool,
    login_open: bool,
    login_focus: bool,
    login_error: Option<String>,
    password_input: String,
    new_password: String,
    password_repeat: String,
    ports: Vec<String>,
    ports_refreshed: Instant,
    notice: Option<(String, bool)>,
    tray: Option<Tray>,
    tray_note: Option<String>,
    first_frame: bool,
    /// Actually closing (not hiding) — prevents repeated close requests.
    closing: bool,
    dark: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Only one program may run. Double-clicking the .exe while it is alive brings
        // the existing window forward instead of starting a second copy that fights
        // over the same port and config file.
        if !win32::acquire_single_instance() {
            match win32::show_existing() {
                Ok(()) => {}
                Err(err) => {
                    eprintln!("program is already running, but its window could not be shown: {err}")
                }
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
                logger.warn(format!("system tray unavailable: {err}"));
                (
                    None,
                    Some(format!(
                        "The tray icon could not be created ({err}). Closing the window will quit the bridge."
                    )),
                )
            }
        };

        Self {
            snapshot: engine.shared().snapshot(),
            engine,
            logger,
            config,
            view: View::Operator,
            admin_tab: AdminTab::Settings,
            settings_tab: SettingsTab::Connection,
            admin_unlocked: false,
            login_open: false,
            login_focus: false,
            login_error: None,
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
            dark,
        }
    }

    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn reload_ports(&mut self) {
        self.ports = serial_worker::available_ports();
        self.ports_refreshed = Instant::now();
    }

    fn apply(&mut self) {
        // Invalid patterns are rejected here, not after applying: otherwise the serial
        // reader stops and the operator only sees "no data".
        if let Err(err) = FrameParser::new(&self.config.parser) {
            self.notice = Some((format!("Frame pattern rejected: {err}"), false));
            return;
        }
        let config = self.config.clone().normalized();
        self.config = config.clone();
        self.engine.send(Command::ApplyConfig(Box::new(config)));
        self.notice = Some((
            "Settings applied and saved; the serial port was reopened.".into(),
            true,
        ));
    }

    /// Appearance settings are saved without touching the serial port: changing the
    /// theme must not interrupt a weighing.
    fn save_ui_settings(&mut self, ctx: &egui::Context) {
        let config = self.config.clone().normalized();
        self.config = config.clone();
        self.engine.send(Command::SaveConfigOnly(Box::new(config)));
        theme::apply(ctx, self.dark);
        self.notice = Some(("Appearance saved.".into(), true));
    }

    fn hide_to_tray(&mut self) -> bool {
        if self.tray.is_none() {
            self.notice = Some((
                "The tray icon is unavailable, so the window cannot be hidden.".into(),
                false,
            ));
            return false;
        }
        match win32::hide() {
            Ok(()) => true,
            Err(err) => {
                // Never hide the window when there is no way to bring it back — that is
                // what makes a program look like it vanished.
                self.notice = Some((format!("The window could not be hidden: {err}"), false));
                false
            }
        }
    }

    /// Quit from the Exit button.
    fn quit(&mut self) -> ! {
        self.logger.info("exit requested by the user");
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

        // Closing the window always hides it to the tray. Without a tray there is no
        // way back, so in that case the close goes through.
        if self.tray.is_some() {
            // Cancel the close FIRST: the other order can stop the program while the
            // window is already hidden.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.hide_to_tray() {
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else {
            self.closing = true;
        }
    }

    /// The admin panel is guarded by the admin password. On a fresh install (no
    /// password yet) it opens with a warning, so the password can be set there.
    fn request_admin(&mut self) {
        if self.config.security.has_password() {
            self.login_open = true;
            self.login_focus = true;
            self.login_error = None;
            self.password_input.clear();
        } else {
            self.view = View::Admin;
            self.admin_unlocked = true;
            self.admin_tab = AdminTab::Settings;
            self.notice = Some((
                "No admin password is set yet. Add one under Admin > Security.".into(),
                false,
            ));
        }
    }

    fn lock_admin(&mut self) {
        self.view = View::Operator;
        self.admin_unlocked = false;
        self.admin_tab = AdminTab::Settings;
        self.new_password.clear();
        self.password_repeat.clear();
        self.notice = None;
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.view != View::Admin {
            return;
        }
        let mut picked = None;
        ctx.input_mut(|i| {
            for (key, tab) in [
                (egui::Key::Num1, AdminTab::Settings),
                (egui::Key::Num2, AdminTab::Simulator),
                (egui::Key::Num3, AdminTab::Log),
            ] {
                if i.consume_key(egui::Modifiers::CTRL, key) {
                    picked = Some(tab);
                }
            }
        });
        if let Some(tab) = picked {
            self.admin_tab = tab;
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.snapshot = self.engine.shared().snapshot();
        self.handle_window_state(ctx);
        self.handle_shortcuts(ctx);

        if self.ports_refreshed.elapsed() > Duration::from_secs(5) {
            self.reload_ports();
        }

        // Keep the window alive so the number moves on its own.
        ctx.request_repaint_after(Duration::from_millis(200));

        match self.view {
            View::Operator => self.ui_operator(ctx),
            View::Admin => self.ui_admin(ctx),
        }

        if self.login_open {
            self.ui_login(ctx);
        }
    }
}

impl App {
    // ── operator screen ────────────────────────────────────────────────────

    fn ui_operator(&mut self, ctx: &egui::Context) {
        let p = self.palette();
        let snapshot = self.snapshot.clone();

        egui::TopBottomPanel::top("op-header")
            .frame(
                egui::Frame::none()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(24.0, 16.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(APP_NAME)
                            .size(12.5)
                            .strong()
                            .color(p.dim)
                            .extra_letter_spacing(1.2),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (text, color) = connection_state(&snapshot, &p);
                        theme::status_pill(ui, &text, color);
                    });
                });
            });

        // Credit line bottom-left, repository link bottom-right. Declared before the
        // action bar so this panel owns the very bottom edge of the window.
        egui::TopBottomPanel::bottom("op-footer")
            .frame(
                egui::Frame::none()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(24.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Ricky Hartono · Built with Rust · Version {}",
                            app_version()
                        ))
                        .size(12.0)
                        .color(p.dim),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let icon = egui::RichText::new(egui::special_emojis::GITHUB)
                            .size(19.0)
                            .color(p.text);
                        if ui
                            .add(egui::Button::new(icon).frame(false))
                            .on_hover_text("Open the GitHub repository")
                            .clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl {
                                url: REPO_URL.to_string(),
                                new_tab: true,
                            });
                        }
                    });
                });
            });

        egui::TopBottomPanel::bottom("op-actions")
            .frame(
                egui::Frame::none()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                // The actions are centred as one group, measured from the same font the buttons
                // use so the row sits on the window's centre line. The labels change with state
                // (Connect/Disconnect), so the width is measured from the labels in use.
                let label_w = |text: &str| {
                    ui.painter()
                        .layout_no_wrap(
                            text.to_owned(),
                            egui::FontId::proportional(15.0),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                        + 28.0
                };

                // While the simulator owns the reading the button cannot act at all, so it names the
                // reason instead of inviting a click that would go nowhere. Otherwise it points the
                // way the toggle will go: a closed port means the next press opens it.
                let simulated = self.snapshot.simulator_active;
                let port_label = if simulated {
                    "Port disabled (simulator)"
                } else if self.snapshot.serial_paused {
                    "Connect port"
                } else {
                    "Disconnect port"
                };
                let labels = ["Restart service", port_label, "Admin", "Exit application"];
                let total: f32 = labels.iter().map(|text| label_w(text)).sum::<f32>()
                    + 8.0 * (labels.len() as f32 - 1.0);

                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - total) * 0.5).max(0.0));
                    if theme::secondary_button(ui, &p, "Restart service") {
                        self.engine.send(Command::Restart);
                        self.notice = Some(("Restart requested.".into(), true));
                    }
                    ui.add_space(8.0);
                    // Greying out beats accepting the click and quietly doing nothing.
                    let port_button = ui.add_enabled_ui(!simulated, |ui| {
                        theme::secondary_button(ui, &p, port_label)
                    });
                    if simulated {
                        port_button.response.on_hover_text(
                            "The simulator owns the reading. Stop it under Admin > Simulator to use the serial port.",
                        );
                    } else if port_button.inner {
                        let open = self.snapshot.serial_paused;
                        self.engine.send(Command::SetSerial { enabled: open });
                        self.notice = Some((
                            if open {
                                "Opening the port.".into()
                            } else {
                                "Port closed. Press Connect port to open it again.".into()
                            },
                            true,
                        ));
                    }
                    ui.add_space(8.0);
                    if theme::secondary_button(ui, &p, "Admin") {
                        self.request_admin();
                    }
                    ui.add_space(8.0);
                    if theme::danger_button(ui, &p, "Exit application") {
                        self.quit();
                    }
                });

                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    if let Some((msg, ok)) = &self.notice {
                        let color = if *ok { p.ok } else { p.err };
                        let text = trim_for_display(msg, 64);
                        ui.label(egui::RichText::new(&text).size(12.5).color(color))
                            .on_hover_text(msg);
                    } else if self.tray.is_some() {
                        theme::hint(ui, &p, "Closing the window keeps it running in the tray.");
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg))
            .show(ctx, |ui| {
                let has_reading = !snapshot.reading.raw.is_empty();
                let color = if !has_reading {
                    p.dim
                } else if snapshot.reading.stable {
                    p.ok
                } else {
                    p.warn
                };
                let unit = if snapshot.reading.unit.is_empty() {
                    "kg"
                } else {
                    snapshot.reading.unit.as_str()
                };

                // Centre the block without hard-coding a window height.
                ui.add_space(((ui.available_height() - 230.0) * 0.5).max(8.0));

                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("CURRENT WEIGHT")
                            .size(12.0)
                            .strong()
                            .color(p.dim)
                            .extra_letter_spacing(1.6),
                    );
                    ui.add_space(12.0);

                    // Drawn with the painter so the digit block and the unit are centred
                    // as one group, at exactly the right width.
                    let number = format!("{:.3}", snapshot.reading.weight);
                    let number_galley = ui.painter().layout_no_wrap(
                        number,
                        egui::FontId::monospace(112.0),
                        color,
                    );
                    let unit_galley = ui.painter().layout_no_wrap(
                        unit.to_string(),
                        egui::FontId::proportional(26.0),
                        p.dim,
                    );
                    let gap = 12.0;
                    let width = number_galley.size().x + gap + unit_galley.size().x;
                    let height = number_galley.size().y;
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(width, height),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter();
                    painter.galley(rect.left_top(), number_galley, color);
                    painter.galley(
                        egui::pos2(
                            rect.right() - unit_galley.size().x,
                            rect.bottom() - unit_galley.size().y - 18.0,
                        ),
                        unit_galley,
                        p.dim,
                    );

                    ui.add_space(10.0);

                    if has_reading {
                        let (label, tint) = if snapshot.reading.stable {
                            ("STABLE", p.ok)
                        } else {
                            ("UNSTABLE", p.warn)
                        };
                        theme::badge(ui, label, tint, tint.gamma_multiply(0.16));
                    } else {
                        theme::badge(ui, "NO READING", p.dim, p.dim.gamma_multiply(0.14));
                    }

                    ui.add_space(8.0);
                    let detail = if has_reading {
                        match snapshot.last_frame_age_ms {
                            Some(age) => format!("updated {}", format_age(age)),
                            None => "waiting for data".to_string(),
                        }
                    } else if snapshot.serial_open {
                        "connected, waiting for the indicator".to_string()
                    } else {
                        "no data from the indicator".to_string()
                    };
                    theme::hint(ui, &p, &detail);
                });
            });
    }

    // ── admin screen ──────────────────────────────────────────────────────

    fn ui_admin(&mut self, ctx: &egui::Context) {
        let p = self.palette();
        let snapshot = self.snapshot.clone();

        egui::TopBottomPanel::top("admin-header")
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(20.0, 12.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Admin").size(18.0).strong().color(p.text));
                        ui.label(
                            egui::RichText::new(format!(
                                "Version {} · serial to HTTP bridge",
                                app_version()
                            ))
                            .size(12.0)
                            .color(p.dim),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (text, color) = connection_state(&snapshot, &p);
                        theme::status_pill(ui, &text, color);
                    });
                });
            });

        egui::TopBottomPanel::top("admin-tabs")
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(20.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for tab in [AdminTab::Settings, AdminTab::Simulator, AdminTab::Log] {
                        if theme::tab(ui, &p, self.admin_tab == tab, tab.label()) {
                            self.admin_tab = tab;
                        }
                    }
                });
                ui.add_space(6.0);
            });

        self.ui_admin_bar(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg).inner_margin(egui::Margin {
                left: 16.0,
                right: 16.0,
                top: 10.0,
                bottom: 8.0,
            }))
            .show(ctx, |ui| match self.admin_tab {
                AdminTab::Settings => self.ui_settings(ui),
                AdminTab::Simulator => self.ui_simulator(ui),
                AdminTab::Log => self.ui_log(ui),
            });
    }

    fn ui_login(&mut self, ctx: &egui::Context) {
        let p = self.palette();

        // Dim and block the operator screen while the password is asked for.
        egui::Area::new(egui::Id::new("login-scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(egui::Pos2::ZERO)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    ctx.screen_rect().size(),
                    egui::Sense::click_and_drag(),
                );
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
            });

        let mut submit = false;
        let mut cancel = false;
        let shown = egui::Window::new("Admin access")
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Enter the admin password to change settings, run the simulator, or read the log.",
                    )
                    .size(13.5)
                    .color(p.text),
                );
                ui.add_space(10.0);

                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.password_input)
                        .password(true)
                        .hint_text("Admin password")
                        .desired_width(f32::INFINITY),
                );
                if self.login_focus && !field.has_focus() {
                    field.request_focus();
                    self.login_focus = false;
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }

                if let Some(err) = &self.login_error {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(err).size(12.5).color(p.err));
                }

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if theme::secondary_button(ui, &p, "Cancel") {
                        cancel = true;
                    }
                    if theme::primary_button(ui, &p, "Unlock") {
                        submit = true;
                    }
                });
            });

        if shown.is_none() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if submit {
            if self.config.security.verify(&self.password_input) {
                self.login_open = false;
                self.login_focus = false;
                self.login_error = None;
                self.password_input.clear();
                self.view = View::Admin;
                self.admin_unlocked = true;
                self.admin_tab = AdminTab::Settings;
            } else {
                self.login_error = Some("Wrong password.".into());
                self.login_focus = true;
                self.password_input.clear();
            }
        }
        if cancel {
            self.login_open = false;
            self.login_focus = false;
            self.login_error = None;
            self.password_input.clear();
        }
    }

    /// The action bar at the bottom of every admin tab.
    ///
    /// Back lives here, next to the buttons the operator is already aiming at, instead of in the
    /// far top-right corner: the settings form is long, and the way out should sit where the work
    /// is. Save and Discard stay on the Settings tab only — the Simulator and Log tabs act through
    /// their own buttons and have nothing to save.
    fn ui_admin_bar(&mut self, ctx: &egui::Context) {
        let p = self.palette();
        let settings = self.admin_tab == AdminTab::Settings;

        egui::TopBottomPanel::bottom("admin-actions")
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(20.0, 10.0)),
            )
            .show(ctx, |ui| {
                if let Some((msg, ok)) = &self.notice {
                    let color = if *ok { p.ok } else { p.err };
                    let text = trim_for_display(msg, 120);
                    ui.label(egui::RichText::new(&text).size(12.5).color(color))
                        .on_hover_text(msg);
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    if settings {
                        if theme::primary_button(ui, &p, "Save & apply") {
                            self.commit_settings();
                        }
                        if theme::secondary_button(ui, &p, "Discard changes") {
                            if let Ok(cfg) = self.engine.config().lock().map(|c| c.clone()) {
                                self.config = cfg;
                                self.notice = Some(("Changes discarded.".into(), true));
                            }
                        }
                    }
                    if theme::secondary_button(ui, &p, "Back") {
                        self.lock_admin();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if settings {
                            theme::hint(ui, &p, "Changing the serial port reopens it.");
                        }
                    });
                });
            });
    }

    /// Save the settings form, including a new admin password when one was typed.
    fn commit_settings(&mut self) {
        if !self.new_password.is_empty() || !self.password_repeat.is_empty() {
            if self.new_password != self.password_repeat {
                self.notice = Some(("The new passwords do not match.".into(), false));
                return;
            }
            let new = self.new_password.clone();
            self.config.security.set_password(&new);
            self.new_password.clear();
            self.password_repeat.clear();
            self.admin_unlocked = true; // whoever sets it stays inside
        }
        self.apply();
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let height = ui.available_height();
        let content_width = (ui.available_width() - 184.0).max(320.0);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(176.0, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(6.0);
                    for tab in SettingsTab::ALL {
                        if theme::side_item(ui, &p, self.settings_tab == tab, tab.label()) {
                            self.settings_tab = tab;
                        }
                        ui.add_space(2.0);
                    }
                },
            );

            ui.add_space(4.0);

            ui.allocate_ui_with_layout(
                egui::vec2(content_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add_space(4.0);
                            match self.settings_tab {
                                SettingsTab::Connection => self.settings_connection(ui),
                                SettingsTab::Indicator => self.settings_indicator(ui),
                                SettingsTab::Network => self.settings_network(ui),
                                SettingsTab::Stability => self.settings_stability(ui),
                                SettingsTab::Appearance => self.settings_appearance(ui),
                                SettingsTab::Security => self.settings_security(ui),
                            }
                            ui.add_space(10.0);
                        });
                },
            );
        });
    }

    fn settings_connection(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── serial port ────────────────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Serial port",
                    Some("Match the cable and the indicator on the scale."),
                );
                ui.horizontal(|ui| {
                    ui.label("Port");
                    egui::ComboBox::from_id_salt("port-serial")
                        .selected_text(if self.config.serial.port.is_empty() {
                            "(not selected)".to_string()
                        } else {
                            self.config.serial.port.clone()
                        })
                        .show_ui(ui, |ui| {
                            for port in self.ports.clone() {
                                ui.selectable_value(&mut self.config.serial.port, port.clone(), port);
                            }
                        });
                    if theme::secondary_button(ui, &p, "Rescan") {
                        self.reload_ports();
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.config.serial.port)
                        .hint_text("or type it directly: COM3")
                        .desired_width(240.0),
                );

                ui.add_space(10.0);
                egui::Grid::new("serial-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Baud rate");
                    ui.add(egui::DragValue::new(&mut self.config.serial.baud_rate).range(300..=921_600));
                    ui.label("Data bits");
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

                    ui.label("Stop bits");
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
                    ui.label("Read timeout (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.serial.read_timeout_ms).range(20..=5_000));
                    ui.end_row();
                });
        });
    }

    fn settings_indicator(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── indicator data ─────────────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Indicator data",
                    Some("Only number extraction is configured here — it works with any brand."),
                );
                ui.label("Frame delimiter");
                egui::ComboBox::from_id_salt("framing")
                    .selected_text(self.config.framing.mode.clone())
                    .show_ui(ui, |ui| {
                        for (value, text) in [
                            ("cr", "CR — most common"),
                            ("lf", "LF"),
                            ("crlf", "CR + LF"),
                            ("stx", "STX…ETX"),
                            ("any", "No delimiter (chunked reads)"),
                        ] {
                            ui.selectable_value(&mut self.config.framing.mode, value.to_string(), text);
                        }
                    });

                ui.add_space(10.0);
                theme::label(ui, &p, "regex pattern — must contain a (?P<weight>…) group");
                ui.add(
                    egui::TextEdit::multiline(&mut self.config.parser.pattern)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                ui.horizontal_wrapped(|ui| {
                    theme::hint(ui, &p, "Examples:");
                    for (name, pattern) in PRESETS {
                        if ui.small_button(*name).clicked() {
                            self.config.parser.pattern = (*pattern).to_string();
                        }
                    }
                });

                ui.add_space(10.0);
                egui::Grid::new("parser-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Unit");
                    ui.add(egui::TextEdit::singleline(&mut self.config.parser.unit).desired_width(70.0));
                    ui.label("Multiplier");
                    ui.add(
                        egui::DragValue::new(&mut self.config.parser.multiplier)
                            .speed(0.001)
                            .range(0.000_001..=1_000.0),
                    );
                    ui.end_row();

                    ui.label("Decimal separator");
                    egui::ComboBox::from_id_salt("decimal-sep")
                        .selected_text(self.config.parser.decimal_separator.clone())
                        .show_ui(ui, |ui| {
                            for value in [".", ","] {
                                ui.selectable_value(&mut self.config.parser.decimal_separator, value.to_string(), value);
                            }
                        });
                    theme::hint(ui, &p, "stable / unstable token");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.config.parser.stable_token).desired_width(56.0));
                        ui.add(egui::TextEdit::singleline(&mut self.config.parser.unstable_token).desired_width(56.0));
                    });
                    ui.end_row();
                });
                theme::hint(
                    ui,
                    &p,
                    "A multiplier of 0.001 is used when the indicator sends grams but the app uses kilograms.",
                );
        });
    }

    fn settings_network(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── network ────────────────────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Network",
                    Some("By default the endpoint is reachable only from this computer."),
                );
                ui.checkbox(
                    &mut self.config.http.lan_enabled,
                    "Allow access from the LAN (not just this computer)",
                );
                ui.add_space(8.0);
                egui::Grid::new("http-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("HTTP port");
                    ui.add(egui::DragValue::new(&mut self.config.http.port).range(1..=65_535));
                    ui.label("CORS origin");
                    ui.add(egui::TextEdit::singleline(&mut self.config.http.cors_origin).desired_width(140.0));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    theme::hint(ui, &p, &format!("Will be served at {}", self.config.http.bind_addr()));
                    ui.add_space(8.0);
                    if ui.small_button("Test /api/weight").clicked() {
                        let addr = self.snapshot.http_addr.clone();
                        self.notice = Some(match http_probe(&addr, "/api/weight") {
                            Ok(body) => (
                                format!("Server replied: {}", trim_for_display(&body, 180)),
                                true,
                            ),
                            Err(err) => (format!("Test failed: {err}"), false),
                        });
                    }
                });
        });
    }

    fn settings_stability(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── stability & watchdog ───────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Stability & watchdog",
                    Some("When a number counts as stable, and when the port reopens on its own."),
                );
                egui::Grid::new("watch-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Tolerance");
                    ui.add(
                        egui::DragValue::new(&mut self.config.stability.tolerance)
                            .speed(0.005)
                            .range(0.0..=100.0),
                    );
                    ui.label("Hold stable (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.stability.hold_ms).range(0..=60_000));
                    ui.end_row();

                    ui.label("Reopen when silent (s)");
                    ui.add(egui::DragValue::new(&mut self.config.watchdog.no_frame_restart_s).range(2..=3_600));
                    ui.label("Check every (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.watchdog.check_interval_ms).range(200..=60_000));
                    ui.end_row();
                });
        });
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── appearance & tray ──────────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Appearance & tray",
                    Some("Applies without reopening the serial port."),
                );
                ui.label("Theme");
                egui::ComboBox::from_id_salt("theme")
                    .selected_text(if self.dark { "Dark" } else { "Light" })
                    .show_ui(ui, |ui| {
                        for (value, text) in [("gelap", "Dark"), ("terang", "Light")] {
                            if ui
                                .selectable_value(&mut self.config.ui.theme, value.to_string(), text)
                                .clicked()
                            {
                                self.dark = value == "gelap";
                                self.save_ui_settings(ui.ctx());
                            }
                        }
                    });
                ui.checkbox(
                    &mut self.config.ui.start_hidden,
                    "Start without a window — go straight to the tray",
                );
                theme::hint(
                    ui,
                    &p,
                    "Closing the window always hides it to the tray. Use Exit application to stop the bridge.",
                );
                if self.tray.is_none() {
                    theme::hint(
                        ui,
                        &p,
                        "The tray icon is unavailable on this machine, so closing the window quits the program.",
                    );
                }
        });
    }

    fn settings_security(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();

        // ── admin password ─────────────────────────────────────────────
        theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Admin password",
                    Some("Guards the admin panel on this computer."),
                );
                theme::hint(
                    ui,
                    &p,
                    if self.config.security.has_password() {
                        "A password is set. It lives in weightbridge.security.json, so deleting the configuration keeps it. Leave both fields empty and save to remove it."
                    } else {
                        "No password yet — anyone at this computer can open the admin panel."
                    },
                );
                ui.add_space(8.0);
                egui::Grid::new("pw-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("New password");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_password)
                            .password(true)
                            .desired_width(220.0),
                    );
                    ui.end_row();
                    ui.label("Repeat");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.password_repeat)
                            .password(true)
                            .desired_width(220.0),
                    );
                    ui.end_row();
                });
        });
    }

    /// Nyalakan/matikan simulator dari tombol Start/Stop, lalu simpan keadaannya.
    fn set_simulator(&mut self, enabled: bool) {
        self.config.simulator.enabled = enabled;
        self.engine.send(Command::SetSimulator {
            enabled,
            target: Some(self.config.simulator.target),
        });
        self.engine
            .send(Command::SaveConfigOnly(Box::new(self.config.clone())));
        self.notice = Some((
            if enabled {
                "Simulator started — the readings are simulated.".to_string()
            } else {
                "Simulator stopped — back to the serial port.".to_string()
            },
            true,
        ));
    }

    fn ui_simulator(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            theme::card_full(ui, &p, |ui| {
                theme::section(
                    ui,
                    &p,
                    "Weight simulator",
                    Some("Produces a fake weighing cycle: zero, ramp up, hold, then back down."),
                );
                ui.horizontal(|ui| {
                    let running = self.config.simulator.enabled;
                    ui.add_enabled_ui(!running, |ui| {
                        if theme::primary_button(ui, &p, "Start simulator") {
                            self.set_simulator(true);
                        }
                    });
                    ui.add_space(8.0);
                    ui.add_enabled_ui(running, |ui| {
                        if theme::secondary_button(ui, &p, "Stop simulator") {
                            self.set_simulator(false);
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(if running { "RUNNING" } else { "STOPPED" })
                            .size(12.5)
                            .strong()
                            .color(if running { p.ok } else { p.dim }),
                    );
                });

                ui.add_space(10.0);
                egui::Grid::new("sim-grid").num_columns(4).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Target weight (kg)");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.target)
                            .speed(0.1)
                            .range(0.0..=200_000.0),
                    );
                    ui.label("Ramp step");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.ramp_step)
                            .speed(0.1)
                            .range(0.001..=10_000.0),
                    );
                    ui.end_row();

                    ui.label("Interval (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.interval_ms).range(20..=10_000));
                    ui.label("Jitter (± kg)");
                    ui.add(
                        egui::DragValue::new(&mut self.config.simulator.jitter)
                            .speed(0.005)
                            .range(0.0..=100.0),
                    );
                    ui.end_row();

                    ui.label("Hold at target (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.hold_ms).range(0..=600_000));
                    ui.label("Zero pause (ms)");
                    ui.add(egui::DragValue::new(&mut self.config.simulator.zero_pause_ms).range(0..=600_000));
                    ui.end_row();
                });

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, &p, "Apply parameters") {
                        self.engine
                            .send(Command::ApplyConfig(Box::new(self.config.clone())));
                        self.notice = Some((
                            "Simulator parameters applied and saved.".into(),
                            true,
                        ));
                    }
                });

                ui.add_space(12.0);
                theme::card_alt(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::label(ui, &p, "current reading");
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
                            if reading.stable { "STABLE" } else { "UNSTABLE" },
                            color,
                            color.gamma_multiply(0.18),
                        );
                    });
                });
                // The notice is drawn once, by the action bar at the bottom of every admin tab.
            });
            ui.add_space(10.0);
        });
    }

    fn ui_log(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let log_path = self.engine.config_path().with_file_name("weightbridge.log");
        let lines = self.logger.tail(300);
        ui.add_space(6.0);
        theme::card_full(ui, &p, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Log").size(16.0).strong().color(p.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::hint(ui, &p, &format!("last {} lines", lines.len()));
                });
            });
            theme::hint(ui, &p, &format!("File: {}", log_path.display()));
            if let Some(note) = &self.tray_note {
                theme::hint(ui, &p, note);
            }
            ui.add_space(10.0);
            egui::Frame::none()
                .fill(p.card_alt)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(egui::Rounding::same(10.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    if lines.is_empty() {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            theme::hint(
                                ui,
                                &p,
                                "No entries yet. Serial port and server activity will appear here.",
                            );
                        });
                        ui.add_space(24.0);
                    } else {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .max_height(380.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in &lines {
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
                    }
                });
        });
        ui.add_space(10.0);
    }
}

/// Quick check of the program's own HTTP endpoint.
fn http_probe(addr: &str, path: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    if addr.is_empty() {
        return Err("the HTTP server is not ready".into());
    }
    // When the server binds 0.0.0.0, talk to it over loopback so a firewall does not matter.
    let target = addr.replace("0.0.0.0:", "127.0.0.1:");
    let mut stream = std::net::TcpStream::connect(&target)
        .map_err(|e| format!("cannot reach {target}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes())
        .map_err(|e| format!("could not send the request: {e}"))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|e| format!("could not read the reply: {e}"))?;
    Ok(raw.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string())
}

fn trim_for_display(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// One source of truth for the connection label: operator header and admin header.
fn connection_state(snapshot: &Snapshot, p: &Palette) -> (String, egui::Color32) {
    if !snapshot.parser_ok {
        ("FRAME ERROR".to_string(), p.err)
    } else if snapshot.simulator_active {
        ("SIMULATOR".to_string(), p.warn)
    } else if snapshot.serial_open {
        ("ONLINE".to_string(), p.ok)
    } else {
        ("OFFLINE".to_string(), p.dim)
    }
}

fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

fn format_age(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms ago")
    } else if ms < 60_000 {
        format!("{:.1}s ago", ms as f64 / 1000.0)
    } else {
        format!("{} ago", format_duration(ms / 1000))
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([760.0, 560.0])
            .with_title(APP_NAME)
            .with_icon(tray::window_icon()),
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
