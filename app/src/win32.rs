//! Sembunyikan / tampilkan jendela lewat API Windows.
//!
//! **Kenapa tidak memakai perintah egui saja** (`ViewportCommand::Visible`)? Karena jendela
//! yang sudah disembunyikan berhenti menerima permintaan gambar, sehingga `update()` tidak
//! pernah dipanggil lagi. Akibatnya perintah "tampilkan" dan "keluar" yang diantre di dalam
//! egui **tidak akan pernah dieksekusi** — persis bug yang membuat program tidak bisa
//! dimunculkan kembali dan tidak bisa ditutup.
//!
//! Karena itu tray memanggil Windows langsung dari thread-nya sendiri, tanpa menunggu loop
//! antarmuka. Di luar Windows fungsi-fungsi ini mengembalikan `Err` supaya pemanggil tahu
//! bahwa jendela tidak bisa disembunyikan dan tidak perlu mencoba.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
        SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOWNORMAL,
    };

    static DITEMUKAN: AtomicIsize = AtomicIsize::new(0);
    static TERLIHAT: AtomicIsize = AtomicIsize::new(0);

    /// Cari jendela utama milik proses ini.
    ///
    /// Jendela bantu milik pustaka tray tidak punya judul dan pesan-jendela (message-only)
    /// tidak ikut terdaftar di `EnumWindows`, jadi penyaringan "punya judul" sudah cukup.
    /// Jendela yang sedang terlihat diutamakan; kalau semuanya tersembunyi (keadaan setelah
    /// disembunyikan ke tray) yang pertama ditemukan tetap dipakai — jendela tersembunyi
    /// masih terdaftar di `EnumWindows`, sehingga tetap bisa dimunculkan kembali.
    unsafe extern "system" fn kandidat(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != lparam as u32 || unsafe { GetWindowTextLengthW(hwnd) } == 0 {
            return 1;
        }
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            TERLIHAT.store(hwnd as isize, Ordering::Relaxed);
            return 0; // sudah dapat yang terlihat: hentikan pencarian
        }
        if DITEMUKAN.load(Ordering::Relaxed) == 0 {
            DITEMUKAN.store(hwnd as isize, Ordering::Relaxed);
        }
        1
    }

    fn cari_jendela() -> Option<HWND> {
        DITEMUKAN.store(0, Ordering::Relaxed);
        TERLIHAT.store(0, Ordering::Relaxed);
        let pid = std::process::id();
        unsafe { EnumWindows(Some(kandidat), pid as LPARAM) };
        let terlihat = TERLIHAT.load(Ordering::Relaxed);
        let hwnd = if terlihat != 0 {
            terlihat
        } else {
            DITEMUKAN.load(Ordering::Relaxed)
        };
        if hwnd == 0 {
            None
        } else {
            Some(hwnd as HWND)
        }
    }

    /// Judul jendela utama. Dipakai untuk menemukan jendela milik instance lain.
    const JUDUL: &str = "Weightbridge Bridge";

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Penjaga satu-instance. Mengembalikan `false` bila salinan lain sudah berjalan.
    ///
    /// Tanpa ini, klik dua kali pada `.exe` akan menjalankan program kedua yang berebut port
    /// 17777 dan menulis berkas konfigurasi yang sama.
    pub fn acquire_single_instance() -> bool {
        let nama = utf16("WeightbridgeBridge_SingleInstance");
        // Handle sengaja tidak pernah ditutup: ia harus hidup selama proses berjalan.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, nama.as_ptr()) };
        if handle.is_null() {
            return true; // tidak bisa membuat mutex: jangan halangi pengguna menjalankan program
        }
        // Handle sengaja tidak pernah ditutup (tidak ada CloseHandle): ia harus hidup selama
        // proses berjalan sebagai penanda "satu instance".
        let _handle_dijaga = handle;
        unsafe { GetLastError() != ERROR_ALREADY_EXISTS }
    }

    /// Tampilkan jendela milik instance lain yang sedang berjalan (dicari lewat judul,
    /// karena jendela itu milik proses yang berbeda).
    pub fn show_existing() -> Result<(), String> {
        let judul = utf16(JUDUL);
        let hwnd = unsafe { FindWindowW(std::ptr::null(), judul.as_ptr()) };
        if hwnd.is_null() {
            return Err("the running program's window could not be found".into());
        }
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    pub fn hide() -> Result<(), String> {
        let hwnd = cari_jendela().ok_or_else(|| "the program window could not be found".to_string())?;
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        Ok(())
    }

    pub fn show() -> Result<(), String> {
        let hwnd = cari_jendela().ok_or_else(|| "the program window could not be found".to_string())?;
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    /// Di luar Windows tidak ada penjaga instance (program ini memang untuk Windows).
    pub fn acquire_single_instance() -> bool {
        true
    }

    #[allow(dead_code)] // dipanggil jalur Windows saja
    pub fn show_existing() -> Result<(), String> {
        Err("only supported on Windows".into())
    }

    pub fn hide() -> Result<(), String> {
        Err("hiding the window is only supported on Windows".into())
    }

    #[allow(dead_code)] // dipanggil tray, yang hanya dibangun untuk Windows
    pub fn show() -> Result<(), String> {
        Err("showing the window is only supported on Windows".into())
    }
}

#[allow(unused_imports)] // sebagian hanya dipakai jalur Windows
pub use imp::{acquire_single_instance, hide, show, show_existing};
