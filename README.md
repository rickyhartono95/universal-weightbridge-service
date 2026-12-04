# universal-weightbridge-service

Program Windows (GUI) yang membaca **indikator timbangan / weightbridge** dari port serial
lalu menyajikannya sebagai **HTTP lokal**, sehingga aplikasi web timbangan bisa membaca
angka berat tanpa harus berbicara langsung ke COM port.

Dibangun dengan Rust. Satu berkas `.exe`, tanpa installer, tanpa runtime tambahan.

> **Dua versi di repo ini.**
> `main` berisi versi Rust — yang dipakai sekarang, satu `.exe` tanpa runtime.
> Branch **`Go`** menyimpan versi Go sebelumnya secara utuh, termasuk `deploy/` dan catatan
> pemasangan sebagai service Windows di sana. Versi Go tidak lagi dikembangkan.

---

## 1. Ringkas cara kerja

```
Indikator timbangan ──RS-232/USB-serial──▶ COM port
                                              │
                                    universal-weightbridge-service_1.0.exe
                                    ├── pembaca serial  → potong frame → ambil angka
                                    ├── penilai stabil  → "stabil" setelah angka bertahan
                                    ├── server HTTP     → http://127.0.0.1:17777/api/weight
                                    ├── simulator       → siklus menimbang buatan
                                    └── pengawas        → buka ulang port bila data berhenti
                                              │
                                    Aplikasi web timbangan (browser/fetch)
```

Jendela GUI hanya untuk melihat status dan mengubah pengaturan. Pembacaan serial dan
server HTTP berjalan di thread sendiri, jadi menutup/meminimalkan jendela tidak
menghentikan timbangan.

---

## 2. Menjalankan

1. Salin `universal-weightbridge-service_1.0.exe` ke folder mana pun (mis. `C:\Weightbridge\`). Nama berkasnya mengikuti versi aplikasi (`_{versi}`), isi berkasnya tetap program yang sama.
2. Jalankan dengan klik dua kali. Berkas `weightbridge.config.json` dan `weightbridge.log`
   dibuat otomatis di folder yang sama — jadi aplikasi ini **portable**, bisa dipindah
   dengan menyalin foldernya. Kata sandi admin, bila dipasang, tinggal di
   `weightbridge.security.json` di folder yang sama.
3. Tab **Pengaturan** → pilih **Port** (mis. `COM3`), **Baud** sesuai indikator
   (9600/19200/38400), lalu **Simpan & Terapkan**.
4. Tab **Status** akan menampilkan `TERHUBUNG` dan angka berat bergerak.
5. Aplikasi web membaca: `http://127.0.0.1:17777/api/weight`

Tanpa indikator terpasang? Buka tab **Simulator**, centang *Simulator aktif*, lalu
**Terapkan simulator** — angka akan bergerak seperti proses menimbang sungguhan.

---

## 3. Fitur yang diminta, dan di mana letaknya

| Permintaan | Wujudnya di program |
|---|---|
| **Universal, bisa disetting untuk mesin apa pun** | Semua parameter serial (baud, data bit, parity, stop bit, flow control) + pemotong frame (CR / LF / CRLF / STX…ETX / tanpa pemisah) + **pola regex** untuk mengambil angka. Tidak ada kode khusus per merek; merek yang belum pernah dilihat pun bisa dipakai cukup dengan mengubah pola. |
| **Ringan & reliable** | ±5 MB `.exe`, tanpa runtime. Satu koneksi serial yang dipakai ulang, log dipotong otomatis, berkas konfigurasi ditulis lewat berkas sementara (tidak rusak bila listrik mati). |
| **Restart otomatis bila hang** | Tiga lapis: (a) pengawas di dalam pembaca serial membuka ulang port bila tidak ada frame sah selama N detik; (b) supervisor menghidupkan kembali thread yang mati sendiri; (c) opsi menjalankan ulang seluruh proses setelah N kegagalan membuka port (default mati). |
| **Kata sandi konfigurasi opsional** | Default **tanpa kata sandi**. Bisa dipasang di panel **Admin → Security**. Setelah dipasang, penyuntingan pengaturan (GUI) dan endpoint tulis (`POST /api/config`, `POST /api/simulator`, `GET /api/config`) menolak tanpa kata sandi. Pembacaan berat tetap terbuka — itu memang gunanya. |
| **Simulator** | Panel **Admin → Simulator**: tombol **Start simulator** / **Stop simulator** langsung berlaku (tanpa tombol simpan) dengan penanda RUNNING/STOPPED, lalu target, langkah naik, interval, goncangan, lama tahan, jeda di nol. Menghasilkan siklus nol → naik → stabil → turun, sehingga aplikasi web bisa diuji untuk kasus "belum stabil" dan "stabil". Bisa dinyalakan/dimatikan juga lewat HTTP. Selama simulator aktif, **pembacaan port serial dihentikan** supaya angka tidak bergantian antara berat nyata dan berat buatan. |
| **Port lokal bisa diatur, akses LAN default mati** | Port default **17777**. Checkbox *Izinkan akses dari LAN* default **tidak dicentang** → server hanya mendengarkan di `127.0.0.1`. Dicentang → `0.0.0.0` dan bisa diakses dari komputer lain di jaringan. |
| **Sembunyi ke system tray** | Tombol X **menyembunyikan jendela, bukan mematikan program** — pembacaan timbangan berjalan terus. Ikon tray: klik ganda = tampilkan jendela; klik kanan = *Show window* / *Hide to tray* / *Restart Service* / **Exit**. Bisa juga mulai tanpa jendela (langsung ke tray). |
| **Layar operator minimal, panel admin terpisah** | Saat dijalankan hanya ada angka berat, status koneksi (ONLINE / OFFLINE / SIMULATOR), dan tiga tombol: **Restart service**, **Admin** (di balik kata sandi), **Exit application**. Kaki jendela: kredit *Ricky Hartono · Built with Rust · Version 1.0* di kiri dan ikon GitHub menuju repositori di kanan. Panel admin berisi kategori **Connection, Indicator, Network, Stability, Appearance, Security**, plus tab **Simulator** dan **Log**. |
| **Tampilan bisa dipilih** | Tema **Gelap** (default) dan **Terang**, bisa diganti dari **Admin → Appearance**. Ukuran huruf dan jarak dibuat agar angka berat terbaca dari jauh. |

---

## 3b. System tray: menutup jendela ≠ mematikan jembatan

Ini perilaku yang disengaja, dan sering membingungkan pada awalnya:

- **Tombol X** menyembunyikan jendela ke tray. Program tetap membaca timbangan dan tetap
  melayani HTTP. Ikon kecil di tray adalah tanda bahwa ia masih hidup.
- **Klik ganda ikon tray** → jendela muncul kembali.
- **Klik kanan ikon tray** → menu: *Show window*, *Hide to tray*,
  *Restart Service*, **Exit**.
- **Exit** di menu tray menghentikan program, sama seperti tombol **Exit application** di
  layar operator. Kalau Anda memilih *Mulai tanpa jendela*, ikon tray tetap jalan masuk ke
  panel admin.
- Menu tray **langsung bertindak** (tidak menunggu jendela menggambar ulang). Ini penting:
  jendela yang tersembunyi tidak memanggil pembaruan antarmuka sama sekali, jadi perintah
  yang menunggu di sana tidak akan pernah dijalankan.
- Bila penyembunyian jendela **gagal** (mis. jendela tidak ditemukan), program sengaja
  **tidak** menyembunyikan diri dan menampilkan pesan. Lebih baik tetap terlihat daripada
  "hilang" tanpa jalan kembali.
- **Ikon tray hilang / lupa sedang tersembunyi?** Jalankan `.exe` sekali lagi: program kedua
  tidak dijalankan — jendela program yang sudah berjalan dimunculkan lalu keluar sendiri.
  Hanya satu salinan yang boleh hidup, supaya tidak ada dua program yang berebut port 17777
  dan menulis berkas konfigurasi yang sama.
- Tombol X **selalu** menyembunyikan jendela; tidak ada pengaturan untuk mengubahnya. Untuk
  benar-benar berhenti, pakai **Exit application** di layar operator atau **Exit** di menu tray.

Fitur tray hanya dibangun untuk Windows (di sistem lain ia akan menyeret GTK/glib yang
tidak berhubungan dengan program ini). Kalau ikon tray tidak muncul (Windows tanpa shell
Explorer, atau kebijakan sistem yang memblokir ikon tray), program **tidak** ikut gagal: ia berjalan seperti biasa dan
menampilkan catatan di layar operator bahwa tray tidak tersedia — dengan konsekuensi menutup
jendela akan mematikan jembatan.

---

## 3a. Menjalankan otomatis saat Windows menyala

Program ini aplikasi berjendela, jadi cara yang tepat adalah **Task Scheduler** dengan
pemicu *At log on* — bukan sebagai Windows Service (service tidak punya sesi grafis).

1. Buka **Task Scheduler** → **Create Task**.
2. Tab *General*: beri nama `Universal Weightbridge Service`, pilih **Run only when user is logged on**.
3. Tab *Triggers*: **New** → *Begin the task*: **At log on**.
4. Tab *Actions*: **New** → *Start a program* →
   `C:\Weightbridge\universal-weightbridge-service_1.0.exe`, dan isi *Start in* dengan foldernya
   (`C:\Weightbridge`) supaya `weightbridge.config.json` terbaca.
5. Tab *Settings*: centang **Restart the task if it fails** (mis. setiap 1 menit).
6. Simpan. Uji dengan *Run* lalu periksa tab Status setelah login berikutnya.

Alternatif cepat tanpa Task Scheduler: buat *shortcut* `.exe` lalu letakkan di folder
`shell:startup` (`Win+R` → `shell:startup`).

---

## 4. HTTP API

Semua jawaban JSON. Header CORS sudah dikirim agar bisa dipanggil dari halaman web
(`Access-Control-Allow-Origin` mengikuti `http.cors_origin`, default `*`).

### `GET /api/weight` — bacaan terakhir

```json
{
  "ok": true,
  "weight": 12.5,
  "unit": "kg",
  "stable": true,
  "raw": "ST,GS,+0012.5 kg",
  "source": "serial",
  "at": "2026-12-01T16:42:03.517+07:00",
  "seq": 4211,
  "serial_open": true,
  "last_frame_age_ms": 87
}
```

`source` bernilai `serial`, `simulator`, atau `none`. `stable` dihitung dari token
indikator bila ada, kalau tidak dari lamanya angka bertahan (toleransi + waktu).

### `GET /api/health` — keadaan jembatan

```json
{
  "ok": true, "version": "1.0.0", "serial_open": true, "port": "COM3",
  "parser_ok": true, "frames": 12034, "restarts": 0,
  "last_frame_age_ms": 87, "uptime_s": 3600,
  "http_addr": "127.0.0.1:17777", "lan_enabled": false,
  "source": "serial", "last_error": null
}
```

### `GET /api/wait?since=<seq>&timeout_ms=20000` — tunggu bacaan baru

Long-poll: langsung menjawab bila `seq` sudah lebih besar dari `since`, atau menunggu
sampai ada bacaan baru / waktu habis. Lebih hemat daripada polling cepat.

### `GET /api/config` · `POST /api/config` · `POST /api/simulator`

Perlu `X-Bridge-Password` bila kata sandi dipasang. `GET /api/config` tidak pernah
menampilkan hash kata sandi (hanya `has_password: true/false`).

```bash
# nyalakan simulator menuju 25 kg
curl -s -X POST http://127.0.0.1:17777/api/simulator \
     -H "X-Bridge-Password: rahasia" \
     -d '{"enabled": true, "target": 25.0}'
```

---

## 5. Pola frame (bagian "universal")

Yang diatur hanyalah **regex**. Grup `weight` wajib; grup `stable` dan `unit` opsional.

Contoh frame indikator dan polanya:

```
ST,GS,+000123.4 kg          →  (?i)(?P<stable>ST|US)\s*,\s*(?:GS|NT)\s*,\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?
+000123.4\r\n               →  (?P<weight>[+-]?\d+(?:[.,]\d+)?)
  12.34 kg                 →  (?i)(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)
ST,  1234kg                 →  (?i)(?P<stable>ST|US)\s*[,\s]\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?
```

Catatan penting: pola default mengambil **angka pertama** di frame. Indikator yang
mengirim pemisah ribuan (`1.234,5`) perlu pola yang lebih spesifik, atau kirim dalam gram
lalu pakai **Faktor** `0,001` untuk dikonversi ke kilogram.

Satuan yang dikirim indikator tidak mengubah angka; kalau indikator mengirim gram dan
aplikasi memakai kilogram, isi **Faktor** = `0,001`.

---

## 6. Berkas konfigurasi

`weightbridge.config.json`, di samping `.exe`. Bisa disunting manual saat program mati.

```json
{
  "serial":   { "port": "COM3", "baud_rate": 9600, "data_bits": 8, "parity": "none",
                "stop_bits": 1, "flow_control": "none", "read_timeout_ms": 200 },
  "framing":  { "mode": "cr", "max_frame_len": 256, "flush_after_ms": 300 },
  "parser":   { "pattern": "(?P<weight>[+-]?\\d+(?:[.,]\\d+)?)", "unit": "kg",
                "multiplier": 1.0, "decimal_separator": ".",
                "stable_token": "ST", "unstable_token": "US" },
  "http":     { "lan_enabled": false, "port": 17777, "cors_origin": "*" },
  "stability":{ "tolerance": 0.05, "hold_ms": 600 },
  "watchdog": { "no_frame_restart_s": 10, "check_interval_ms": 1000,
                "restart_process_after_failures": 0 },
  "simulator":{ "enabled": false, "target": 25.0, "ramp_step": 1.5, "interval_ms": 200,
                "jitter": 0.02, "hold_ms": 4000, "zero_pause_ms": 3000 },
  "security": { "password_salt": "", "password_hash": "" },
  "ui":       { "theme": "gelap", "minimize_to_tray": true, "start_hidden": false }
}
```

Nilai yang mustahil dijepit otomatis (mis. baud 1 → 300), jadi salah ketik tidak membuat
program gagal start.

Blok `security` di berkas itu selalu kosong. Kata sandi admin disimpan terpisah di
`weightbridge.security.json`, supaya menghapus `weightbridge.config.json` tidak membuka
panel admin. Konfigurasi lama yang masih membawa hash di dalam JSON-nya dipindahkan
otomatis saat pertama kali dibaca.

Setiap penyimpanan menulis ke berkas sementara lalu menggantinya, dan versi sebelumnya
disimpan sebagai `weightbridge.config.json.bak`. Jadi bila ada pengaturan yang salah, versi
lama masih bisa dipulihkan dengan menyalin berkas `.bak` itu.

---

## 7. Keamanan — apa yang dijaga dan apa yang tidak

Dijaga:

- Akses jaringan **mati secara default** (bind `127.0.0.1`).
- Kata sandi konfigurasi disimpan sebagai SHA-256 bersalt dengan 20.000 putaran; kata
  sandi asli tidak pernah ditulis ke disk dan tidak pernah dikirim lewat HTTP.
- Kata sandi berada di `weightbridge.security.json`, bukan di konfigurasi. Mengatur ulang
  tanpa masuk panel admin dilakukan dengan menghapus **kedua** berkas itu saat program
  mati: konfigurasi kembali ke default dan kata sandi hilang.
- Endpoint tulis menolak tanpa kata sandi bila kata sandi dipasang.
- `GET /api/config` tidak membocorkan hash.

Tidak dijaga (sadar, bukan kelalaian):

- **Pembacaan berat terbuka** bagi siapa pun yang bisa menjangkau port. Kalau LAN
  diaktifkan, siapa pun di jaringan itu bisa membaca angka timbangan.
- Kata sandi ini mencegah **iseng dan salah klik**, bukan melindungi dari orang yang punya
  akses fisik/administrator ke komputer. Siapa pun yang bisa menghapus
  `weightbridge.security.json` bisa membuka panel admin.
- Tidak ada HTTPS. Untuk jaringan yang tidak dipercaya, tempatkan di belakang reverse
  proxy atau jangan aktifkan LAN.

---

## 8. Membangun dari kode

Butuh Rust (stable) ≥ 1.80.

**Di Windows** (menghasilkan `.exe` native):

```powershell
cargo build --release
# hasil mentah: target\release\WeightbridgeBridge.exe
# salinan rilis: dist\universal-weightbridge-service_1.0.exe
```

**Cross-compile dari Linux** (menghasilkan `.exe` Windows):

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64            # penyedia linker
./build-windows.sh                    # hasil: dist/universal-weightbridge-service_1.0.exe
```

**Aturan rilis:** setiap commit yang di-push ke `main` **wajib** menyertakan
`.exe` hasil build terbaru di `dist/`, dengan nama
`universal-weightbridge-service_{versi}.exe`. Versi diambil dari berkas
[`VERSION`](VERSION) di akar repo — ubah berkas itu (dan `version` di
`Cargo.toml`) saat menaikkan versi, lalu jalankan `./build-windows.sh`.

**Menjalankan uji** (tidak butuh jendela maupun port serial, aman di mesin mana pun):

```bash
cargo test -p weighbridge-core
```

54 uji (52 unit + 2 end-to-end) mencakup: pemotongan frame (CR/LF/CRLF/STX/tanpa pemisah),
ekstraksi angka dari berbagai bentuk frame, konversi satuan, penilaian stabil, hashing kata
sandi, penjepitan nilai konfigurasi, endpoint HTTP (termasuk penolakan tanpa kata sandi),
siklus simulator, pengawas yang menghidupkan kembali pekerja, serta rantai penuh
konfigurasi → mesin → simulator → HTTP lewat socket sungguhan (`core/tests/e2e.rs`).

---

## 9. Susunan kode

```
core/            pustaka inti, tanpa GUI — inilah yang diuji
  config.rs        struktur konfigurasi, default, validasi, kata sandi
  parser.rs        pemotong frame + pengambil angka (regex)
  stability.rs     penilai "stabil"
  serial_worker.rs buka/baca/buka-ulang port serial
  simulator.rs     siklus menimbang buatan
  http_api.rs      server HTTP + CORS + kata sandi
  engine.rs        supervisor: menerapkan konfigurasi, menghidupkan pekerja
  state.rs         keadaan bersama (bacaan terakhir, penghitung, error)
  logging.rs       log berkas + ringkasan di memori
app/             GUI (eframe/egui)
  main.rs          layar Status / Pengaturan / Simulator / Log
  theme.rs         palet gelap-terang, ukuran huruf, potongan tampilan (kartu, pil, tab)
  tray.rs          ikon system tray + menu, plus ikon jendela (digambar sebagai piksel)
test-client.html halaman uji: menampilkan berat + tombol simulator
```

---

## 10. Kalau ada masalah

| Gejala | Yang diperiksa |
|---|---|
| `TIDAK ADA DATA`, port tidak terbuka | Port salah / dipakai program lain (tutup HyperTerminal, PuTTY, software timbangan lama). Pesan error tampil di tab Status. |
| Terbuka tetapi angka tidak muncul | Baud/parity salah, atau **pemotong frame** tidak cocok. Coba mode `any` lalu lihat `raw` di tab Status untuk melihat apa yang sebenarnya dikirim indikator. |
| Angka muncul tapi `raw` aneh | Pola regex terlalu longgar/ketat. Lihat `raw`, susun pola berdasarkan bentuk frame yang nyata. |
| Berat selalu 0 | `multiplier` atau satuan tidak sesuai; atau indikator mengirim `g` sementara aplikasi mengharapkan `kg`. |
| Website tidak bisa mengakses | Jika halaman web ada di komputer lain: aktifkan *Izinkan akses dari LAN* dan buka port 17777 di Windows Firewall. |
| Kadang putus sendiri | Normal bila kabel longgar: pengawas akan membuka ulang port. Lihat penghitung **buka ulang** di tab Status. |
| Jendela "hilang" setelah ditutup | Itu perilakunya: ia pindah ke tray. Klik ganda ikon tray, atau pakai menu *Tampilkan jendela*. |
| Ikon tray tidak muncul | Tray butuh shell Explorer. Cek tab Status — bila ada catatan "system tray tidak tersedia", tutup jendela akan mematikan jembatan (matikan opsi tray agar tidak mengira-ngira). |

Log lengkap: `weightbridge.log` di samping `.exe`, atau tab **Log**.

---

## 11. Yang diperbaiki di versi ini (perlu diuji ulang)

| Perbaikan | Yang dulu terjadi |
|---|---|
| **Menu tray langsung bertindak** | Menu tray dulu hanya mengantre perintah ke pembaruan antarmuka. Begitu jendela disembunyikan, pembaruan itu berhenti — sehingga *Tampilkan jendela* tidak mengembalikan jendela dan *Keluar* tidak menutup program. Sekarang tray memanggil Windows langsung dari thread-nya sendiri. |
| **Tombol Keluar di tab Status** | Jalan keluar kedua yang tidak bergantung pada ikon tray. |
| **Klik `.exe` saat program sudah hidup** | Dulu menjalankan salinan kedua yang berebut port 17777 dan menulis konfigurasi yang sama. Sekarang jendela yang sudah ada dimunculkan, salinan kedua tidak dijalankan. |
| **Menyimpan konfigurasi kedua kali di Windows** | Dulu gagal: `rename` di Windows menolak menimpa berkas. Sekarang berkas lama dipindah ke `.bak`. Rotasi log punya masalah yang sama dan ikut diperbaiki. |
| **`/api/wait` tidak lagi mengunci server** | Dulu semua permintaan dilayani satu thread; satu klien yang menunggu 120 detik membuat permintaan lain (termasuk polling berat) ikut menggantung. Sekarang tiap permintaan punya thread sendiri (maksimal 32 bersamaan). |
| **Bacaan cepat tidak lagi tertahan** | Dulu ada jeda 250 ms setelah setiap pembacaan, sehingga indikator yang mengirim cepat tertahan dan waktu "stabil" meleset. Jeda hanya dipakai saat tidak ada data. |
| **Pola regex salah tidak lagi berputar** | Dulu pembaca serial dihidupkan ulang terus-menerus saat pola tidak sah (log banjir, penghitung "buka ulang" naik). Sekarang berhenti sekali dan menunggu pola diperbaiki. |
| **Simulator dan port serial tidak berebut** | Selama simulator aktif, port serial berhenti dibaca, supaya angka tidak bergantian antara berat nyata dan berat buatan. |
| **Server HTTP pulih sendiri** | Bila port sempat dipakai program lain, server dicoba dinyalakan lagi (dengan jeda), bukan mati sampai program dijalankan ulang. |
