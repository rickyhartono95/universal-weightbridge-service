# universal-weightbridge-service

One small process on the weighbridge PC that owns the indicator's serial port and serves the weight
to everything else over HTTP. It reads any indicator (the protocol is configuration, not code), it
can stand in for one when the hardware is not there yet, it restarts itself when the line goes quiet,
and its settings are open until you decide to lock them.

```
Indikator ──RS232/USB──> agent (127.0.0.1:8765) <──SSE + REST── web app / station UI
                              │
                              └──(opsional)──> backend pusat (tiket, laporan)
```

## Kenapa service terpisah

- **Satu port, satu pemilik.** COM port hanya bisa dipegang satu proses. Tanpa agent, setiap program
  yang ingin bobot harus berebut kabel.
- **Browser tidak bisa membaca COM tanpa Web Serial**, yang hanya ada di Chromium, minta izin per-tab,
  danhilang begitu tab ditutup. Agent hidup sebagai service, tidak peduli ada tab atau tidak.
- **Internet mati tidak menghentikan penimbangan.** Agent tetap membaca; web app bisa meng-queue
  tiketnya sendiri.

## Quick start

```bash
go build -o agent .
./agent                       # menulis config.json default (mode SIMULATOR) lalu jalan
open http://127.0.0.1:8765    # UI station: bobot besar, status, tombol Timbang
```

Dengan indikator sungguhan:

```bash
./agent -print-default-config > config.json
# ubah: source.type = "serial", source.serial.port = "COM3", baud/data/parity/stop sesuai manual
./agent -config config.json
curl -s 127.0.0.1:8765/health          # port_open, frame terakhir, protokol
curl -s 127.0.0.1:8765/frames?limit=5  # frame mentah: pakai ini untuk memastikan profil cocok
```

## Cara web app membacanya

Dua panggilan saja: satu untuk angka yang bergerak, satu untuk angka yang dibayar.

```ts
// bobot live: Server-Sent Events, ~10 Hz, tanpa library
const stream = new EventSource('http://127.0.0.1:8765/live');
stream.addEventListener('frame', (ev) => {
  const f = JSON.parse(ev.data);          // { weight_grams, unit, stable, motion, raw, ... }
  display(f.weight_grams / 1000);
});

// satu angka untuk satu tiket: agent yang memutuskan "stabil", bukan browser
const res = await fetch('http://127.0.0.1:8765/capture', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json', ...(token && { Authorization: `Bearer ${token}` }) },
  body: JSON.stringify({ request_id: crypto.randomUUID() })
});
const ticket = await res.json();          // { capture_id, weight_grams, raw, device_ts_ms, ... }
```

`request_id` adalah idempotency key: kirim ulang seribu kali, tetap satu capture. Berat yang sama di
dalam `capture.lock_seconds` juga mengembalikan capture yang sama, jadi double-click atau dua tab
tidak bisa membuat dua tiket untuk satu truk.

`weight_grams` selalu **integer gram**, tidak pernah float: angka ini berakhir di faktur.

## Protokol: universal karena data, bukan kode

Satu mesin baru = satu blok di `config.json`. Dua cara membaca frame:

- `parse.type = "regex"` — named groups, untuk ASCII ber-delimiter (mayoritas indikator).
- `parse.type = "offset"` — posisi byte tetap, untuk terminal yang mengalirkan 6 digit tanpa pemisah.

Preset siap pakai:

```bash
./agent -list-protocols                          # toledo_continuous, generic_ascii, generic_offset
./agent -print-protocol toledo_continuous        # JSON yang bisa langsung ditempel ke config.protocol
```

**Preset adalah titik awal, bukan kebenaran.** Manual indikator Anda yang berwenang. Cara memastikan:
buka `GET /frames` pada mesin nyata, lihat byte aslinya, lalu sesuaikan `regex`/`offset`, `decimals`,
dan `stable_true_regex`. Tiga hal yang paling sering salah:

1. `decimals` — Toledo Continuous mengirim 6 digit **tanpa titik desimal**; salah set berarti 12.340 kg
   terbaca 1.234 kg.
2. `unit_group` yang menangkap `k`, bukan `kg` (agent memperluas satu huruf menjadi `kg`/`g`/`t`/`lb`).
3. `stability.mode` — `hardware` hanya untuk profil yang punya bit stable/motion. Config **menolak**
   kombinasi yang salah, karena kalau tidak setiap capture akan gagal `MOTION_NOT_STABLE`.

## Konfigurasi

| Bagian | Isi |
|---|---|
| `station_code`, `station_name`, `remarks` | identitas stasiun, ikut di setiap frame |
| `listen.host`/`port` | default `127.0.0.1:8765` |
| `listen.allow_lan_read` | `true` = komputer lain di LAN boleh **membaca** |
| `listen.allow_remote_control` | tare/zero dari mesin lain; **wajib** ada password |
| `listen.allowed_origins` | daftar origin browser yang boleh menulis; `["*"]` untuk bebas |
| `source.type` | `serial` atau `sim` |
| `source.serial` | port, baud, data_bits, parity, stop_bits, read_timeout_ms, reconnect_ms |
| `source.sim` | tick_ms, start_grams, sweep_grams, start_unstable_ms |
| `protocol.*` | framing + parse + decimals/unit/multiplier/checksum + sim + commands |
| `stability.*` | `mode` (hardware/software), window_ms, tolerance_grams, min_frames, min/max_weight_grams |
| `capture.*` | timeout_ms, lock_seconds, require_stable, allow_simulated, max_weight_grams |
| `security.config_password_hash` | kosong = terbuka; diisi lewat `-set-password` |
| `watchdog.*` | enabled, no_frame_seconds, check_interval_seconds, max_reopens, restart_exit_code |
| `log.*` | level, file (kosong = stdout), ring_frames |

Field yang tidak dikenal **ditolak**, bukan diabaikan: typo pada setting serial tidak boleh diam-diam
kembali ke default.

## API

| Endpoint | Arti |
|---|---|
| `GET /` | UI station sederhana (bobot, stabilitas, tombol timbang/tare/zero) |
| `GET /health` | status, umur frame, hitungan frame ok/rusak, watchdog, protokol, password aktif? |
| `GET /current` | frame terakhir (atau `null`) |
| `GET /live` | **SSE** push tiap frame |
| `GET /frames?since=&limit=` | ring buffer untuk diagnosa kabel |
| `POST /capture` | `{request_id}` → satu capture stabil (idempoten) |
| `POST /control` | `{command:"tare"\|"zero"\|"clear"}` — byte-nya dari `protocol.commands` |
| `GET /config` | config aktif (hash password disensor) + daftar preset |
| `PUT /config` | ganti config; semua live kecuali host/port |
| `POST /session` | `{password}` → token untuk endpoint tulis |
| `POST /session/password` | buat/ganti password (dari loopback bila belum ada) |
| `DELETE /session/password` | hapus password → semua terbuka lagi |
| `GET/POST /test/*` | `state`, `weight`, `stable`, `sweep`, `mute` — hanya saat source = sim |

Kode penolakan yang perlu dikenali web app: `NO_FRAMES`, `MOTION_NOT_STABLE`, `WEIGHT_OUT_OF_RANGE`,
`DEVICE_OVERLOAD`, `SIMULATED_SOURCE`, `AUTH_REQUIRED`, `LOOPBACK_ONLY`, `COMMAND_NOT_CONFIGURED`.

## Keamanan: terbuka dulu, terkunci kalau Anda mau

- **Default tanpa password.** Membaca bobot memang terbuka — layar mana pun di station itu boleh
  menampilkannya. Yang dikunci saat password dipasang adalah **tulisan**: config, tare, zero, capture.
- `agent -set-password 'rahasia-panjang'` (minimal 8 karakter, PBKDF2-SHA256 210k iterasi) atau
  `POST /session/password`. Hapus lagi dengan `-clear-password`.
- `listen.allow_remote_control` **ditolak** oleh config bila belum ada password.
- Origin browser diperiksa pada setiap request tulis, supaya halaman asing di browser operator tidak
  bisa mengosongkan timbangan.
- Tanpa TLS (loopback). Kalau harus lintas mesin, taruh di belakang reverse proxy TLS dan batasi
  firewall ke subnet station.

## Operasi

```bash
# systemd (Linux)
sudo cp deploy/weighbridge-agent.service /etc/systemd/system/
sudo systemctl enable --now weighbridge-agent
journalctl -u weighbridge-agent -f
```

Windows (umum di PC jembatan): lihat `deploy/windows-service.md` (nssm, restart otomatis).

**Watchdog** (requirement "restart kalau hang") bekerja dua lapis:

1. Port terbuka tapi tidak ada frame selama `watchdog.no_frame_seconds` → port ditutup dan dibuka lagi.
2. Tetap bisu setelah `max_reopens` percobaan → proses **exit** dengan `restart_exit_code`, dan
   supervisor (systemd/nssm) menyalakan proses baru. Service manager adalah lapisan yang benar untuk
   proses yang macet, bukan sebuah goroutine di dalamnya.

### Kode keluar (bagian dari kontrak dengan supervisor)

| Kode | Arti | Tindakan |
|---|---|---|
| `0` | berhenti karena diminta (SIGTERM/SIGINT) | tidak perlu apa-apa |
| `2` | garis tetap bisu setelah semua reopen (`watchdog.restart_exit_code`) | supervisor menyalakan proses bersih; kalau berulang, periksa kabel/port |
| `3` | listener HTTP gagal bind — biasanya **salinan agent kedua** sudah memegang port itu | hentikan yang lain; satu stasiun hanya boleh punya satu agent |

Membedakan ketiganya penting: `systemctl status` yang hanya says "failed" tidak memberi tahu apakah
yang salah kabel, port, atau dua proses.

## Uji tanpa indikator

```bash
curl -X POST 127.0.0.1:8765/test/weight -d '{"kilograms":12.45}' -H 'Content-Type: application/json'
curl -X POST 127.0.0.1:8765/test/stable -d '{"stable":true}'       -H 'Content-Type: application/json'
curl -X POST 127.0.0.1:8765/test/sweep  -d '{"grams":500}'         -H 'Content-Type: application/json'
curl -X POST 127.0.0.1:8765/test/mute   -d '{"seconds":30}'        -H 'Content-Type: application/json'
curl -s 127.0.0.1:8765/test/state
```

Simulator mengirim **byte protokol asli**, jadi profilnya ikut teruji.
`mute` = kabel dicabut: frame berhenti, status jadi `degraded`, watchdog mencatat reopen.
Capture dari simulator ditolak kecuali `capture.allow_simulated: true`, supaya simulasi tidak pernah
menjadi tiket nyata.

## Batasan yang disengaja

- **Push satu arah (SSE), bukan WebSocket.** Bobot hanya keluar; kanal dua arah berarti mesin yang
  tidak dipakai.
- **Tidak ada TLS, tidak ada user management.** Satu password untuk menulis, bukan sistem akun.
- **Satu indikator per agent.** Dua jembatan = dua agent (atau satu `station_code` per agent).
- **Preset protokol harus diverifikasi** ke mesin nyata lewat `/frames` sebelum dipercaya.

## Lisensi

Belum ditentukan.
