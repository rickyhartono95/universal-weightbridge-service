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
            let item_show = MenuItem::new("Tampilkan jendela", true, None);
            let item_hide = MenuItem::new("Sembunyikan ke tray", true, None);
            let item_restart = MenuItem::new("Buka ulang port && server", true, None);
            let item_quit = MenuItem::new("Keluar", true, None);
            let sep1 = PredefinedMenuItem::separator();
            let sep2 = PredefinedMenuItem::separator();

            for item in [
                &item_show as &dyn tray_icon::menu::IsMenuItem,
                &item_hide,
                &sep1,
                &item_restart,
                &sep2,
                &item_quit,
            ] {
                menu.append(item).map_err(|e| format!("menu tray: {e}"))?;
            }

            let (rgba, width, height) = super::icon_rgba(32);
            let icon = tray_icon::Icon::from_rgba(rgba, width, height)
                .map_err(|e| format!("ikon tray: {e}"))?;

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Weightbridge Bridge — jembatan timbangan")
                .with_icon(icon)
                .build()
                .map_err(|e| format!("tray tidak bisa dibuat: {e}"))?;

            // Menu klik-kanan: dieksekusi di thread ini.
            let ids = (
                item_show.id().clone(),
                item_hide.id().clone(),
                item_restart.id().clone(),
                item_quit.id().clone(),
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
                        logger_menu.info("buka ulang port & server dari tray");
                        ctx_menu.request_repaint();
                    } else if event.id == ids.3 {
                        logger_menu.info("keluar atas permintaan dari tray");
                        // Keluar harus selalu berhasil, bahkan bila loop antarmuka sedang
                        // tidak berjalan (jendela tersembunyi). Konfigurasi sudah tersimpan
                        // setiap kali diubah, jadi tidak ada data yang hilang.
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
            Err(err) => logger.error(format!("jendela tidak bisa ditampilkan: {err}")),
        }
    }

    pub(super) fn sembunyikan(ctx: &egui::Context, logger: &Logger) {
        match win32::hide() {
            Ok(()) => ctx.request_repaint(),
            Err(err) => logger.error(format!("jendela tidak bisa disembunyikan: {err}")),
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
            Err("system tray hanya tersedia di Windows".into())
        }
    }
}

pub use platform::Tray;

/// Ikon jendela (juga dipakai di taskbar Windows).
pub fn window_icon() -> egui::IconData {
    let (rgba, width, height) = icon_rgba(48);
    egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Ikon digambar langsung sebagai piksel: kotak membulat biru dengan lambang neraca.
/// Dibuat begitu supaya tidak perlu membawa berkas .ico di dalam paket.
fn icon_rgba(size: u32) -> (Vec<u8>, u32, u32) {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let bg = [0x25, 0x63, 0xeb, 0xff];
    let fg = [0xff, 0xff, 0xff, 0xff];
    let radius = size as f32 * 0.22;

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Kotak membulat: jarak ke pusat lengkung terdekat. Titik di luar radius
            // (sudut) dibiarkan transparan — rumus lama selalu menganggap sudut "di dalam",
            // sehingga ikon tampil sebagai kotak penuh.
            let cx = fx.clamp(radius, size as f32 - radius);
            let cy = fy.clamp(radius, size as f32 - radius);
            let dx = fx - cx;
            let dy = fy - cy;
            let inside = dx * dx + dy * dy <= radius * radius;
            if inside {
                put(&mut pixels, size, x, y, bg);
            }
        }
    }

    // Palang atas neraca, tiang tengah, dua piringan, gagang, dan alas.
    fill_rect(&mut pixels, size, 0.18, 0.30, 0.82, 0.38, fg);
    fill_rect(&mut pixels, size, 0.46, 0.30, 0.54, 0.62, fg);
    fill_rect(&mut pixels, size, 0.22, 0.52, 0.40, 0.58, fg);
    fill_rect(&mut pixels, size, 0.60, 0.52, 0.78, 0.58, fg);
    fill_rect(&mut pixels, size, 0.24, 0.58, 0.38, 0.66, fg);
    fill_rect(&mut pixels, size, 0.62, 0.58, 0.76, 0.66, fg);
    fill_rect(&mut pixels, size, 0.30, 0.38, 0.32, 0.52, fg);
    fill_rect(&mut pixels, size, 0.68, 0.38, 0.70, 0.52, fg);
    fill_rect(&mut pixels, size, 0.34, 0.72, 0.66, 0.79, fg);

    (pixels, size, size)
}

fn put(pixels: &mut [u8], size: u32, x: u32, y: u32, color: [u8; 4]) {
    if x >= size || y >= size {
        return;
    }
    let index = ((y * size + x) * 4) as usize;
    pixels[index..index + 4].copy_from_slice(&color);
}

/// Isi kotak berdasarkan koordinat relatif (0.0–1.0) terhadap ukuran ikon.
fn fill_rect(pixels: &mut [u8], size: u32, x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 4]) {
    let (px0, py0) = ((x0 * size as f32) as u32, (y0 * size as f32) as u32);
    let (px1, py1) = ((x1 * size as f32) as u32, (y1 * size as f32) as u32);
    for y in py0..py1.min(size) {
        for x in px0..px1.min(size) {
            put(pixels, size, x, y, color);
        }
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
