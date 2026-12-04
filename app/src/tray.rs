//! Ikon di system tray + menu klik-kanan.
//!
//! Kenapa tray: program ini harus tetap membaca timbangan walau jendelanya ditutup. Tanpa
//! tray, menutup jendela berarti mematikan jembatan — dan orang akan mengira timbangannya
//! rusak. Dengan tray, tombol X hanya menyembunyikan jendela sementara pembacaan berjalan
//! terus, dan ikonnya menjadi tanda bahwa program masih hidup.
//!
//! Kalau tray gagal dibuat (mis. Windows tanpa shell Explorer), program **tidak** ikut
//! gagal: `Tray::spawn` mengembalikan `Err`, GUI menampilkan catatan, dan sisanya tetap
//! berjalan. Implementasinya hanya ada di Windows — itu memang target program ini; di
//! sistem lain `spawn` mengembalikan `Err` dengan penjelasan, bukan panic.

use eframe::egui;

#[cfg(windows)]
mod platform {
    use crate::win32;
    use eframe::egui;
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};
    use weighbridge_core::{Command, Logger};

    pub struct Tray {
        /// Ikon harus tetap hidup selama aplikasi berjalan; kalau di-drop, ikonnya hilang.
        _icon: TrayIcon,
    }

    /// Menu dan klik ikon dilayani di thread ini dan **langsung dieksekusi**, bukan
    /// diantrekan ke `update()`. Ini inti perbaikannya: jendela yang disembunyikan berhenti
    /// memanggil `update()`, sehingga perintah yang menunggu di sana tidak pernah jalan —
    /// itulah sebabnya dulu jendela tidak bisa dimunculkan lagi dan program tidak bisa
    /// ditutup. Thread ini tidak bergantung pada jendela sama sekali.
    impl Tray {
        pub fn spawn(
            ctx: egui::Context,
            mesin: Sender<Command>,
            logger: Arc<Logger>,
        ) -> Result<Self, String> {
            let menu = Menu::new();
            let item_show = MenuItem::new("Show window", true, None);
            let item_hide = MenuItem::new("Hide to tray", true, None);
            let item_restart = MenuItem::new("Restart Service", true, None);
            let sep1 = PredefinedMenuItem::separator();
            let sep2 = PredefinedMenuItem::separator();
            let item_exit = MenuItem::new("Exit", true, None);

            for item in [
                &item_show as &dyn tray_icon::menu::IsMenuItem,
                &item_hide,
                &sep1,
                &item_restart,
                &sep2,
                &item_exit,
            ] {
                menu.append(item).map_err(|e| format!("tray menu: {e}"))?;
            }

            let (rgba, width, height) = super::icon_rgba(32);
            let icon = tray_icon::Icon::from_rgba(rgba, width, height)
                .map_err(|e| format!("tray icon: {e}"))?;

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Weightbridge Bridge — serial to HTTP")
                .with_icon(icon)
                .build()
                .map_err(|e| format!("tray could not be created: {e}"))?;

            // Right-click menu: executed on this thread.
            let ids = (
                item_show.id().clone(),
                item_hide.id().clone(),
                item_restart.id().clone(),
                item_exit.id().clone(),
            );
            let ctx_menu = ctx.clone();
            let logger_menu = logger.clone();
            std::thread::spawn(move || {
                while let Ok(event) = MenuEvent::receiver().recv() {
                    if event.id == ids.0 {
                        tampilkan(&ctx_menu, &logger_menu);
                    } else if event.id == ids.1 {
                        sembunyikan(&ctx_menu, &logger_menu);
                    } else if event.id == ids.2 {
                        let _ = mesin.send(Command::Restart);
                        logger_menu.info("service restarted from the tray");
                        ctx_menu.request_repaint();
                    } else if event.id == ids.3 {
                        // Quit directly: the window may be hidden, so nothing would poll
                        // a flag and the program could never be closed from the tray.
                        logger_menu.info("exit requested from the tray");
                        std::process::exit(0);
                    }
                }
            });

            // Klik ganda pada ikon = tampilkan jendela (kebiasaan Windows).
            let ctx_klik = ctx;
            let logger_klik = logger;
            std::thread::spawn(move || {
                while let Ok(event) = TrayIconEvent::receiver().recv() {
                    if matches!(event, TrayIconEvent::DoubleClick { .. }) {
                        tampilkan(&ctx_klik, &logger_klik);
                    }
                }
            });

            Ok(Self { _icon: tray })
        }
    }

    pub(super) fn tampilkan(ctx: &egui::Context, logger: &Logger) {
        match win32::show() {
            Ok(()) => ctx.request_repaint(),
            Err(err) => logger.error(format!("window could not be shown: {err}")),
        }
    }

    pub(super) fn sembunyikan(ctx: &egui::Context, logger: &Logger) {
        match win32::hide() {
            Ok(()) => ctx.request_repaint(),
            Err(err) => logger.error(format!("window could not be hidden: {err}")),
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use eframe::egui;
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use weighbridge_core::{Command, Logger};

    pub struct Tray;

    impl Tray {
        /// Ikon tray bergantung pada shell Windows; di sistem lain fitur ini tidak
        /// ditawarkan. Dikembalikan sebagai `Err` supaya GUI tidak menampilkan tombol
        /// "sembunyikan ke tray" yang tidak punya ikon untuk mengembalikan jendela.
        pub fn spawn(
            _ctx: egui::Context,
            _mesin: Sender<Command>,
            _logger: Arc<Logger>,
        ) -> Result<Self, String> {
            Err("the system tray is only available on Windows".into())
        }
    }
}

pub use platform::Tray;

use crate::icon_art::rgba as icon_rgba;

/// Window icon, which Windows also shows in the taskbar.
pub fn window_icon() -> egui::IconData {
    let (rgba, width, height) = icon_rgba(48);
    egui::IconData {
        rgba,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_rounded_and_filled() {
        let (pixels, width, height) = icon_rgba(32);
        assert_eq!(width, 32);
        assert_eq!(height, 32);
        assert_eq!(pixels.len(), 32 * 32 * 4);

        // Pojok harus transparan (kotak membulat), tengah harus berisi warna.
        assert_eq!(pixels[3], 0, "sudut ikon harus transparan");
        let tengah = ((16 * 32 + 16) * 4) as usize;
        assert!(pixels[tengah + 3] > 0, "tengah ikon harus terisi");
    }

    #[test]
    fn window_icon_is_forty_eight_pixels() {
        let icon = window_icon();
        assert_eq!(icon.width, 48);
        assert_eq!(icon.height, 48);
        assert_eq!(icon.rgba.len(), 48 * 48 * 4);
    }
}
