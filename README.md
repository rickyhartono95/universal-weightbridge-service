# universal-weightbridge-service

A Windows GUI program that reads a **weighbridge indicator** from a serial port and
exposes it as a **local HTTP endpoint**, so a weighbridge web app can read the weight
without talking to the COM port itself.

Built with Rust. One `.exe`, no installer, no extra runtime.

> **Two versions live in this repository.**
> `main` holds the Rust version — the one in use today, a single `.exe` with no runtime.
> The **`Go`** branch keeps the earlier Go version intact, including its `deploy/` folder
> and its notes on installing it as a Windows service. The Go version is no longer
> developed.

---

## 1. How it works

```
Weighbridge indicator ──RS-232/USB-serial──▶ COM port
                                                │
                                     universal-weightbridge-service_1.0.exe
                                     ├── serial reader  → split frames → extract the number
                                     ├── stability check → "stable" once the value holds
                                     ├── HTTP server    → http://127.0.0.1:17777/api/weight
                                     ├── simulator      → synthetic weighing cycle
                                     └── watchdog       → reopens the port when data stops
                                                │
                                     Weighbridge web app (browser/fetch)
```

The GUI window is only for status and settings. Serial reading and the HTTP server run on
their own threads, so closing or minimizing the window does not stop the scale.

---

## 2. Running it

1. Copy `universal-weightbridge-service_1.0.exe` into any folder (e.g. `C:\Weightbridge\`).
   The file name follows the application version (`_{version}`); the contents are the same program.
2. Double-click it. `weightbridge.config.json` and `weightbridge.log` are created next to
   it, which makes the program **portable** — move it by copying the folder. The admin
   password, if set, lives in `weightbridge.security.json` in the same folder.
3. Click **Admin** (behind the admin password, if one is set) → **Connection** → choose
   the **Port** (e.g. `COM3`) and the **Baud rate** that matches the indicator
   (9600/19200/38400), then **Save & apply**.
4. The operator screen shows **ONLINE** and the weight starts moving.
5. The web app reads: `http://127.0.0.1:17777/api/weight`

No indicator handy? Open **Admin → Simulator**, press **Start simulator**, then adjust the
parameters and **Apply parameters** — the number moves like a real weighing cycle.
Press **Stop simulator** to go back to the serial port.

---

## 3. Requested features and where they live

| Request | How the program delivers it |
|---|---|
| **Universal — configurable for any machine** | Every serial parameter (baud, data bits, parity, stop bits, flow control) plus a frame splitter (CR / LF / CRLF / STX…ETX / no separator) and a **regex pattern** to extract the number. Nothing is hardcoded per brand; even a brand never seen before works by changing the pattern. |
| **Light and reliable** | ~5 MB `.exe`, no runtime. One reused serial connection, size-capped log, configuration written through a temporary file (safe across power loss). |
| **Automatic restart when it hangs** | Three layers: (a) a watchdog inside the serial reader reopens the port after N seconds without a valid frame; (b) a supervisor restarts threads that die on their own; (c) an option to restart the whole process after N failed open attempts (off by default). |
| **Optional configuration password** | No password by default. Set one under **Admin → Security**. Once set, editing settings in the GUI and the write endpoints (`POST /api/config`, `POST /api/simulator`, `POST /api/serial`, `GET /api/config`) refuse requests without it. Reading the weight stays open — that is the point. |
| **Simulator** | **Admin → Simulator**: **Start simulator** / **Stop simulator** buttons take effect immediately (no separate save) and show RUNNING/STOPPED, followed by target, ramp step, interval, jitter, hold time and zero pause. It produces a zero → ramp → hold → fall cycle so the web app can be tested for both "not stable yet" and "stable". It can also be toggled over HTTP. While the simulator runs, **serial reading is stopped** so the number does not alternate between real and synthetic weight. |
| **Local port configurable, LAN access off by default** | Default port **17777**. The *Allow LAN access* checkbox is **unchecked** by default → the server only listens on `127.0.0.1`. When checked → `0.0.0.0`, reachable from other computers on the network. |
| **Hide to system tray** | The X button **hides the window, it does not quit** — weighing keeps running. Tray icon: double-click shows the window; right-click opens *Show window* / *Hide to tray* / *Restart Service* / **Exit**. The program can also start without a window (straight to the tray). |
| **Stop and resume reading the port** | **Disconnect port** stops the serial reader and **holds it shut** — the supervisor will not heal it back on, which is the difference between a real toggle and a button that undoes itself in 400 ms. **Connect port** starts reading again; **Restart service** and *Save & Apply* also release the hold. While the port is closed nothing is read, `source` becomes `none` and the last weight stops being refreshed, so a stale number cannot pass for a live weigh. **While the simulator runs the button reads *Port disabled (simulator)* and cannot be pressed** — the simulator owns the reading and the reader is stopped on purpose, so the same request over HTTP answers `409` with the reason instead of a `202` that would not happen. The same toggle is available over HTTP (`POST /api/serial`). |
| **Minimal operator screen, separate admin panel** | At startup the screen shows only the weight, the connection status (ONLINE / OFFLINE / SIMULATOR) and four buttons: **Restart service**, **Disconnect port** / **Connect port**, **Admin** (behind the password) and **Exit application**. The footer carries the credit *Ricky Hartono · Built with Rust · Version 1.0* on the left and a GitHub icon linking to this repository on the right. The admin panel is split into **Connection, Indicator, Network, Stability, Appearance, Security**, plus the **Simulator** and **Log** tabs. |
| **Real Windows application file** | The `.exe` carries a multi-resolution icon (16 px to 256 px) and version metadata, so Explorer, the taskbar and the file's Properties show the same artwork and version as the window footer. The icon is drawn in code and embedded at build time, so it cannot drift from the window icon. |
| **Selectable appearance** | **Dark** (default) and **Light** themes, switchable under **Admin → Appearance**. Type sizes and spacing are tuned so the weight can be read from a distance. |

---

## 3b. System tray: closing the window is not stopping the bridge

This is deliberate behaviour, and it is often confusing at first:

- **The X button** hides the window to the tray. The program keeps reading the scale and
  keeps serving HTTP. The small tray icon is the sign that it is still alive.
- **Double-click the tray icon** → the window comes back.
- **Right-click the tray icon** → *Show window*, *Hide to tray*, *Restart Service*, **Exit**.
- **Exit** in the tray menu stops the program, exactly like the **Exit application** button
  on the operator screen. If you chose *start hidden*, the tray icon still gets you into
  the admin panel.
- Tray menu items **act immediately** (they do not wait for the window to repaint). This
  matters: a hidden window never runs its UI update, so commands queued there would never
  execute.
- If hiding the window **fails** (e.g. the window cannot be found), the program
  deliberately does **not** hide itself and shows a message. Staying visible beats
  "disappearing" with no way back.
- **Tray icon missing / forgot it is hidden?** Run the `.exe` again: the second copy does
  not start — the already running window is brought up and the new process exits. Only one
  copy may run, so two processes never fight over port 17777 and the same configuration file.
- The X button **always** hides the window; there is no setting to change that. To really
  stop, use **Exit application** on the operator screen or **Exit** in the tray menu.

The tray feature is Windows-only (elsewhere it would pull in GTK/glib, which this program
has nothing to do with). If the tray icon does not appear (Windows without Explorer, or a
policy blocking tray icons), the program does **not** fail: it keeps running and shows a
note on the operator screen that the tray is unavailable — with the consequence that
closing the window will stop the bridge.

---

## 3a. Starting automatically with Windows

This is a windowed application, so the right tool is **Task Scheduler** with an
*At log on* trigger — not a Windows Service (a service has no graphical session).

1. Open **Task Scheduler** → **Create Task**.
2. *General* tab: name it `Universal Weightbridge Service`, choose **Run only when user is logged on**.
3. *Triggers* tab: **New** → *Begin the task*: **At log on**.
4. *Actions* tab: **New** → *Start a program* →
   `C:\Weightbridge\universal-weightbridge-service_1.0.exe`, and set *Start in* to its
   folder (`C:\Weightbridge`) so `weightbridge.config.json` is found.
5. *Settings* tab: tick **Restart the task if it fails** (e.g. every 1 minute).
6. Save. Test with *Run*, then check the Status column after the next login.

A quick alternative without Task Scheduler: create a shortcut to the `.exe` and put it in
`shell:startup` (`Win+R` → `shell:startup`).

---

## 4. HTTP API

All responses are JSON. CORS headers are sent so web pages can call it
(`Access-Control-Allow-Origin` follows `http.cors_origin`, default `*`).

### `GET /api/weight` — latest reading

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

`source` is `serial`, `simulator` or `none`. `stable` comes from the indicator's token when
present, otherwise from how long the value has held (tolerance + time).

### `GET /api/health` — bridge state

```json
{
  "ok": true, "version": "1.0.0", "serial_open": true, "port": "COM3",
  "parser_ok": true, "frames": 12034, "restarts": 0,
  "last_frame_age_ms": 87, "uptime_s": 3600,
  "http_addr": "127.0.0.1:17777", "lan_enabled": false,
  "source": "serial", "last_error": null
}
```

### `GET /api/wait?since=<seq>&timeout_ms=20000` — wait for a new reading

Long-poll: answers immediately when `seq` is already greater than `since`, otherwise waits
for a new reading or until the timeout. Cheaper than fast polling.

### `GET /api/config` · `POST /api/config` · `POST /api/simulator` · `POST /api/serial`

Requires `X-Bridge-Password` when a password is set. `GET /api/config` never returns the
password hash (only `has_password: true/false`).

```bash
# start the simulator towards 25 kg
curl -s -X POST http://127.0.0.1:17777/api/simulator \
     -H "X-Bridge-Password: secret" \
     -d '{"enabled": true, "target": 25.0}'

# stop reading the serial port, and resume it later
curl -s -X POST http://127.0.0.1:17777/api/serial \
     -H "X-Bridge-Password: secret" \
     -d '{"enabled": false}'
```

`POST /api/serial` answers `202`: the reader starts or stops on the engine thread, so give it a
moment before polling `/api/weight`. It answers `409` when asked to open the port while the
simulator is running, because the simulator owns the reading — stop the simulator first (`{"enabled":
false}` on `/api/simulator`), which reopens the port by itself unless the port is held closed. Closing the port is a **manual hold** — nothing reopens it
except `{"enabled": true}`, *Restart service*, or applying settings. `serial_paused` in
`GET /api/health` is that hold; `serial_open` only says whether a handle is held right now.

---

## 5. Frame patterns (the "universal" part)

The only thing you configure is the **regex**. The `weight` group is required; `stable` and
`unit` are optional.

Example indicator frames and their patterns:

```
ST,GS,+000123.4 kg          →  (?i)(?P<stable>ST|US)\s*,\s*(?:GS|NT)\s*,\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?
+000123.4\r\n               →  (?P<weight>[+-]?\d+(?:[.,]\d+)?)
  12.34 kg                  →  (?i)(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)
ST,  1234kg                 →  (?i)(?P<stable>ST|US)\s*[,\s]\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|g|t|lb)?
```

An important note: the default pattern takes the **first number** in the frame. Indicators
that send a thousands separator (`1.234,5`) need a more specific pattern, or send grams and
use **Factor** `0.001` to convert to kilograms.

The unit sent by the indicator does not change the number; if the indicator sends grams and
the application expects kilograms, set **Factor** to `0.001`.

---

## 6. Configuration file

`weightbridge.config.json`, next to the `.exe`. It can be edited by hand while the program
is stopped.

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

Stored enum values keep their original tokens: `theme` is `gelap` (dark) or `terang`
(light).

Impossible values are clamped automatically (e.g. baud 1 → 300), so a typo cannot stop the
program from starting.

The `security` block in that file is always empty. The admin password is stored separately
in `weightbridge.security.json`, so deleting `weightbridge.config.json` does not open the
admin panel. Older configurations that still carry the hash inside the JSON are moved
automatically the first time they are read.

Every save writes to a temporary file and then replaces the original, keeping the previous
version as `weightbridge.config.json.bak`. If a setting goes wrong, the old version can be
restored by copying that `.bak` file back.

---

## 7. Security — what it protects and what it does not

Protected:

- Network access **off by default** (bind `127.0.0.1`).
- The configuration password is stored as a salted SHA-256 with 20,000 rounds; the plain
  password is never written to disk and never sent over HTTP.
- The password lives in `weightbridge.security.json`, not in the configuration. Resetting
  without entering the admin panel means deleting **both** files while the program is
  stopped: the configuration returns to defaults and the password is gone.
- Write endpoints refuse requests without the password once one is set.
- `GET /api/config` never leaks the hash.

Not protected (on purpose, not an oversight):

- **Weight readings are open** to anyone who can reach the port. With LAN enabled, anyone
  on that network can read the scale number.
- This password prevents **casual meddling and misclicks**, not someone with physical or
  administrator access to the machine. Anyone who can delete
  `weightbridge.security.json` can open the admin panel.
- There is no HTTPS. On an untrusted network, put it behind a reverse proxy or leave LAN
  access off.

---

## 8. Building from source

Requires Rust (stable) ≥ 1.80.

**On Windows** (native `.exe`):

```powershell
cargo build --release
# raw output: target\release\WeightbridgeBridge.exe
# release copy: dist\universal-weightbridge-service_1.0.exe
```

**Cross-compiling from Linux** (produces a Windows `.exe`):

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64            # linker provider, and windres for the icon
./build-windows.sh                    # output: dist/universal-weightbridge-service_1.0.exe
```

`app/build.rs` puts the icon and the version stamp into the `.exe`: it draws the same artwork the
window and tray use ([`app/src/icon_art.rs`](app/src/icon_art.rs)) into a multi-resolution `.ico`,
writes a resource script, and lets `windres` compile it. That is what Explorer, the taskbar pin and
the file's **Properties → Details** read; a plain Rust binary has no such resource. The version
strings come from the same `VERSION` file, so the file's Properties, the footer and
`GET /api/status` cannot disagree. Nothing needs to be added to git for this — the `.ico` is
generated at build time, so the artwork has exactly one source.

**Release rule:** every commit pushed to `main` **must** include the freshly built `.exe`
in `dist/`, named `universal-weightbridge-service_{version}.exe`. The version comes from the
[`VERSION`](VERSION) file at the repository root, and that file is the *only* place a version
bump happens: `core/build.rs` injects it into the binary, so the `.exe` filename, the footer,
and `GET /api/status` all report the same label. Bump `VERSION`, then run
`./build-windows.sh` — the `version` field in `Cargo.toml` stays `1.0.0` because Cargo requires
a full `x.y.z` semver and it is not what ships.

**Running the tests** (no window and no serial port needed, safe on any machine):

```bash
cargo test -p weighbridge-core
```

60 tests (56 unit + 2 end-to-end + 2 in the app) cover: frame splitting
(CR/LF/CRLF/STX/no separator), number extraction from many frame shapes, unit conversion,
stability evaluation, password hashing, configuration clamping, the HTTP endpoints
(including refusal without a password), the simulator cycle, the watchdog bringing workers
back, and the full chain configuration → engine → simulator → HTTP over a real socket
(`core/tests/e2e.rs`).

---

## 9. Code layout

```
core/            core library, no GUI — this is what gets tested
  config.rs        configuration structure, defaults, validation, password
  parser.rs        frame splitter + number extraction (regex)
  stability.rs     "stable" evaluation
  serial_worker.rs open/read/reopen the serial port
  simulator.rs     synthetic weighing cycle
  http_api.rs      HTTP server + CORS + password
  engine.rs        supervisor: applies configuration, keeps workers alive
  state.rs         shared state (last reading, counters, errors)
  logging.rs       file log + in-memory summary
app/             GUI (eframe/egui)
  main.rs          operator screen, admin panel (Settings / Simulator / Log)
  theme.rs         dark/light palettes, type sizes, widgets (cards, pills, tabs)
  tray.rs          system tray icon + menu, plus the window icon (drawn as pixels)
test-client.html test page: shows the weight and has simulator buttons
```

---

## 10. Troubleshooting

| Symptom | What to check |
|---|---|
| `NO DATA`, port does not open | Wrong port, or another program is using it (close HyperTerminal, PuTTY, old weighing software). The error appears on the operator screen. |
| Port opens but no number appears | Wrong baud/parity, or the **frame splitter** does not match. Try the `any` mode and look at `raw` in the admin log to see what the indicator actually sends. |
| Number appears but `raw` looks odd | The regex is too loose or too strict. Look at `raw`, then build the pattern around the real frame. |
| Weight is always 0 | `multiplier` or unit mismatch; or the indicator sends `g` while the application expects `kg`. |
| The website cannot reach it | If the web page runs on another computer: enable *Allow LAN access* and open port 17777 in Windows Firewall. |
| Drops out now and then | Normal with a loose cable: the watchdog reopens the port. Watch the **reopen** counter in the admin panel. |
| The window "disappears" after closing | That is the behaviour: it moves to the tray. Double-click the tray icon, or use *Show window*. |
| Tray icon does not appear | The tray needs the Explorer shell. Check the operator screen — if it says "system tray unavailable", closing the window will stop the bridge (disable the tray option so nothing is left to guesswork). |

Full log: `weightbridge.log` next to the `.exe`, or the **Log** tab.

---

## 11. Fixed in this version (needs retesting)

| Fix | What used to happen |
|---|---|
| **Tray menu acts immediately** | The tray menu used to queue commands for the UI update. Once the window was hidden, that update stopped — so *Show window* did not bring it back and *Exit* did not quit. The tray now calls Windows directly from its own thread. |
| **Exit button on the operator screen** | A second way out that does not depend on the tray icon. |
| **Clicking the `.exe` while it is already running** | It used to start a second copy that fought over port 17777 and wrote the same configuration. The existing window is now brought up and the second copy exits. |
| **Saving the configuration a second time on Windows** | It used to fail: `rename` on Windows refuses to overwrite a file. The old file is now moved to `.bak`. Log rotation had the same problem and was fixed too. |
| **`/api/wait` no longer blocks the server** | Every request used to be served by one thread; a client waiting 120 seconds made other requests (including weight polling) hang. Each request now gets its own thread (max 32 at once). |
| **Fast readings are no longer held back** | There used to be a 250 ms pause after every reading, so fast indicators were throttled and the "stable" timing drifted. The pause is only used when there is no data. |
| **A bad regex no longer spins** | The serial reader used to be restarted over and over when the pattern was invalid (log flood, reopen counter climbing). It now stops once and waits for the pattern to be fixed. |
| **Simulator and serial port no longer compete** | While the simulator runs, the serial port is not read, so the number does not alternate between real and synthetic weight. |
| **The HTTP server recovers by itself** | If the port was briefly taken by another program, the server is retried (with a delay) instead of staying dead until restart. |
