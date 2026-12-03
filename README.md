# Clarix — Digital Signage + Fleet Management Desktop App

Clarix is a fully native desktop application for managing **digital signage screens** and **truck fleets** from a single control center. Written in **Rust** with an **egui (eframe) GUI**, a self-contained **SQLite** database, and an embedded **axum** controller server — no Node.js, no webview, no external servers or Docker needed.

For cross-machine setup, one-time player pairing, firewall guidance, and troubleshooting, see [testing_guide.md](./testing_guide.md). For offline LAN router setup, including TP-Link Archer C20 examples and Samsung QB55C URL Launcher steps, see [docs/offline-router-setup.md](./docs/offline-router-setup.md). Use packaged players for signage. The browser player at `/player` is not included in the native app yet.

---

## ✨ What's Inside

| Area | Details |
|------|---------|
| **GUI** | Native window (egui 0.37) with login, admin pages and an in-app player mode |
| **Screens** | Register displays (name, location, IP, orientation, resolution), pair them, choose purpose: playlist / truck gate / production dashboard, operating hours |
| **Content** | Import images, videos, docs, Excel/CSV; web-app URLs; per-item durations; thumbnails in the library |
| **Playlists** | Ordered items with per-item weekday/time/date schedules and transition overrides |
| **Schedule** | Per-screen schedule slots (priority, weekday sets, durations) that override playlists live |
| **Trucks** | Token gate board per gate, queue moves/reorders, alerts, dispatch summary persistence |
| **Marquee** | Scrolling notice broadcast to every player, speed clamped ≥ 15 px/s |
| **Production** | Import Excel/CSV reports, build dashboards, publish them to screens |
| **Analytics** | Play/Complete event roll-ups + timeline charts |
| **Database** | Browse tables, export CSV, back up the content library to ZIP |
| **Team** | Only for SuperAdmins — invites, roles, password resets |
| **LAN Sync** | axum controller on fixed port **7420** + mDNS discovery + event streams (`/v1/events`, `/v1/truck-alerts`) |
| **Video** | Frame-accurate playback via bundled-by-sidecar ffmpeg piping into a texture |

---

## 🔧 What You Need Before Starting

| # | Tool | Why You Need It | How To Check If Installed |
|---|------|-----------------|---------------------------|
| 1 | **Rust** | Compiles the whole app | Terminal → `rustc --version` |
| 2 | **Git** | Downloads the project | Terminal → `git --version` |

On Windows, Rust's default toolchain (MSVC) needs the free [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **"Desktop development with C++"** workload. On macOS run `xcode-select --install`.

Install Rust via [https://rustup.rs](https://rustup.rs) (accept the default, then restart your terminal).

---

## 🚀 Setup & Run

```bash
# 1. Get the code
git clone https://github.com/dabhivijay2478/clarix-digital-signage-system.git
cd clarix-digital-signage-system

# 2. Run (first build compiles everything — expect a few minutes)
cargo run
```

Subsequent launches start almost instantly. For a packaged build:

```bash
cargo build --release
# binary: target/release/clarix.exe (Windows) / clarix (macOS/Linux)
```

### First Sign-In

On a fresh install the app asks you to create the admin account (password of 8 characters or more). **Team → invites** create the other accounts. No credentials are compiled into the app.

Optional, for scripted setups: set `ADMIN_USER=email,password,name,role,is_developer` as an environment variable or in a `.env` file next to the executable (see `admin_users.example.txt`). It is applied at every start, so it also resets that account's password.

### Where Data Lives

| Item | Location |
|------|----------|
| Database | `%APPDATA%/com.clarix.app/clarix.db` (Windows; `~/Library/Application Support/com.clarix.app` on macOS) |
| Content library | `com.clarix.app/content/` (also the media root served to players) |
| Truck gates config | `com.clarix.app/gates.json` |
| Backups | `com.clarix.app/backups/` (set `CLARIX_BACKUP_DIR` to use another drive) |

### Backup and Restore

The app saves a copy of the database and gate settings every day it runs and keeps the last 14. **Settings → Database backups → Back up now** makes an extra copy (the last 5 are kept). Images and videos are not included; use the content library ZIP in the Database page. A backup holds password hashes and sign-in sessions, so protect it like the database.

To restore:

1. Close Clarix on this PC.
2. In the data folder, move `clarix.db`, `clarix.db-wal` and `clarix.db-shm` somewhere safe (do not delete them until the restore is checked).
3. Copy the chosen `backups/clarix-<date>.db` into the data folder and rename it `clarix.db`.
4. Copy the matching `backups/gates-<date>.json` over `gates.json`.
5. Start Clarix and check the queue, screens and users.

### Gate Entry Details, Long-Wait Alert and Support File

- **Add/Edit truck** has optional driver phone, transporter and purpose. They stay on the controller and are never sent to TV players. Details of a truck removed without being dispatched are deleted. CSV/Excel import reads them from `driver_phone`, `transporter` and `purpose` columns when present; an invalid phone number is skipped, not the truck.
- **Settings → Driver phone numbers** can delete numbers a set number of days after dispatch (default 0 = keep). Backup copies made earlier still contain them.
- A paired gate screen that has not reached the controller for 15 seconds says the list may be out of date.
- Screens can read the queue over the network but cannot change it (`POST /api/trucks` was removed).
- **Settings → Truck alerts** sets when a waiting truck is flagged (default 60 minutes, 0 = off): a notice in the app and a line on the Trucks page, on the controller only. There is no sound.
- **Settings → Support → Export support file** saves the app log and a setup summary as a ZIP. It has no database, passwords or driver details, but does include screen names and network addresses. Logs are in `com.clarix.app/logs/` (5 MB, plus one older file).

### Trucks per Gate

**Screens → gate setup → Trucks at once** sets how many trucks at the front of a gate's queue may be marked Loading in or out (1 to 10, default 2). It also drives the estimated wait.

### Browser Gate Board

Open `http://<controller-ip>:7420/player` in a browser or the Samsung receiver. It shows a pairing code; approve it on the controller like any player and choose a screen. It then shows that screen's gates (assigned gates, else every gate), the trucks loading and waiting, and a full-screen call when a truck starts loading. **It is a truck board only: it does not play signage content, playlists or marquee**, and it makes no sound. To pair it again, clear the browser's site data.

### Installing and Upgrading on Windows

The **Windows installer** workflow (GitHub Actions, run by hand or on a `v*` tag) builds `clarix-setup-<version>.exe` from `packaging/windows/clarix.iss`. It offers a desktop shortcut, start at sign-in and a firewall rule for port 7420. It is not code-signed, so Windows will warn before running it. There is no automatic updater: run the newer installer over the old one.

Before a newer version changes an existing database it saves `backups/before-upgrade-<time>.db` (with the gate settings) and keeps it. If that copy cannot be made, the app does not start and nothing is changed.

### Phone Gate Page

For a guard or dock supervisor. On the controller, turn on **Settings → Phone access**, then open the shown address (`http://<controller-ip>:7420/phone`) on a phone on the same network and sign in with an app account (the session lasts 12 hours). It can add a truck and mark **Loading in** and **Loading out**, with the same two-per-gate rule, TV alerts and voice calls as the desktop. It cannot undo, edit, reorder or delete. Activity shows these changes as `email (phone)`.

It is off by default. **The connection is not encrypted**, so passwords can be read by anyone able to watch that network: use it only on the plant's own protected Wi-Fi, never on a guest network or the internet. Five wrong passwords lock that e-mail on the phone page for a minute.

### Gate Pass

**Add truck → Add and print pass**, or **Print gate pass** in a truck's details, opens the pass in the browser and starts printing. It has the truck number, gate, queue time, transporter, purpose and a QR code with the same basics as plain text. The driver's phone number is not printed. The layout is 72 mm wide, so it sits in the corner of an A4 page. Pass files are in `com.clarix.app/passes/` and removed after a day.

### Voice Announcements

Turn on **Settings → Voice announcements → Announce truck calls on this PC** on the one PC connected to the speaker (controller or player). A truck is announced when it is marked **Loading in**; **Call again** in its details repeats it. Every gate's calls are announced.

With no recordings, the computer's own voice speaks in English (Windows and macOS include one; Linux needs `spd-say`). With recordings, Hindi, Gujarati and English play in that order, for each language that has the clips the call needs.

Put the files in `com.clarix.app/voice/hi`, `voice/gu` and `voice/en`:

| File | Say |
|------|-----|
| `start.wav` | the words before the truck number ("Truck number") |
| `0.wav` … `9.wav` | each digit |
| `a.wav` … `z.wav` | each letter |
| `gate.wav` | the words between truck number and gate ("come to gate") |
| `end.wav` (optional) | any closing words, such as the Hindi equivalent of "please come" |

All files must be uncompressed 16-bit WAV (PCM), and every file in one language must have the same sample rate and channels (for example 22050 Hz mono). Phone voice memos are usually not WAV; convert them first.

### Truck Report and Activity

**Trucks → Report** shows trucks dispatched today, yesterday, or in the last 7 or 30 days, with waiting, loading and total times, per gate, and CSV export. The clock starts when a truck is added to the queue. Transporter and purpose appear in the report and CSV when entered. **Trucks → Activity** lists who added, moved, changed or removed trucks, starting from the version that introduced it.

---

## 🖥 Player Pairing (overview)

1. On the sign days, open **Screens → Add screen** on the controller and click **Pair** — a code is shown.
2. Start the player on the target machine, choose **Pair**, enter the code. The player fetches `/api/info`, joins `/v1/pairing/requests`, and approves itself against the controller on port **7420**.
3. Pairing writes the controller URL into the player's local settings; every subsequent launch pulls `/v1/sync/manifest`, downloads assets from `/v1/assets/{sha256}`, and acknowledges `/v1/sync/ack`.

Full details, firewall rules, and the Samsung Tizen receiver flow: [testing_guide.md](./testing_guide.md) and [tizen/](./tizen/).

## 🧭 Controller API (port 7420)

- `GET /v1/health`, `GET /status` — identity + revision
- `GET /v1/sync/manifest`, `GET /v1/assets/{sha256}`, `POST /v1/sync/ack` — offline sync
- `GET /player` — browser truck gate board; `GET /phone` — phone gate page (off by default)
- `POST /v1/pairing/requests` (+`GET …/{id}`), `POST /v1/players/heartbeat` — pairing/heartbeat
- `GET /v1/events`, `GET /v1/truck-alerts` — SSE streams
- `GET /v1/trucks/state` — queue and gate settings; paired players read it every 2 seconds
- `GET /api/{screens,playlists,content,schedule,marquee,trucks,production/*}` — JSON snapshots
- `GET /media/{filename}`, `GET /presentation/{filename}` — files

Health, pairing and `/api/info` are open. Everything else needs the token of an approved device (`Authorization: Bearer` or `?token=`).

## 📦 Repository Layout

```
Cargo.toml / build.rs     Rust crate (eframe/egui, axum, rusqlite, mdns-sd, ffmpeg-sidecar)
src/main.rs               entry point, runtime spawn, window icon
src/app.rs                eframe App shell: sidebar, topbar, pages, toasts
src/ui/                   every page (dashboard, screens, content, playlists, schedule,
                          trucks, marquee, production, analytics, database, settings, team, player)
src/backend/              SQLite-backed command layer
src/lan/, src/scheduler/  controller server, mDNS discovery, schedule engine
src/db/, src/state.rs     connection pool + shared AppCore
tizen/                    Samsung Tizen receiver source
docs/, outputs/           guides and generated artifacts
```

## 🤝 Contributing

Keep `cargo check --all-targets` green. egui is pinned to `0.37.0`; consult the vendored crate source in `~/.cargo/registry` when unsure about an API. See [AGENTS.md](./AGENTS.md) for coding conventions.

## 📜 License

Internal MG Enterprise tooling — all rights reserved.
