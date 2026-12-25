# X-Monitor

A macOS menu-bar performance monitor that aggregates CPU, memory, process count, network and disk activity **per application**, so you can see at a glance what is eating resources. Pure Rust standard library + system C / Objective-C FFI, **zero third-party crates** — built for macOS users who want a quick answer in the menu bar without a heavyweight monitoring suite.

English | [简体中文](README.zh-CN.md)

[![CI](https://github.com/coolxtc/X-Monitor/actions/workflows/release.yml/badge.svg)](https://github.com/coolxtc/X-Monitor/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/coolxtc/X-Monitor)](https://github.com/coolxtc/X-Monitor/releases)
[![License](https://img.shields.io/github/license/coolxtc/X-Monitor)](LICENSE)
![macOS](https://img.shields.io/badge/platform-macOS-lightgrey)

> Tracks current `master` · Last updated: 2026-12-24

![Status bar item](docs/screenshot-menubar.png)

![Expanded monitor menu (English UI)](docs/screenshot-menu-en.png)

<details>
<summary>Chinese UI preview</summary>

![Expanded monitor menu (Chinese UI)](docs/screenshot-menu.png)

</details>

## Contents

- [Features](#features)
- [Quick Start](#quick-start)
- [Installation & Build](#installation--build)
- [Usage](#usage)
- [Configuration Reference](#configuration-reference)
- [Metric Definitions](#metric-definitions)
- [How It Works](#how-it-works)
- [FAQ](#faq)
- [Known Limitations](#known-limitations)
- [Contributing](#contributing)
- [License](#license)

## Features

- **Per-app aggregation**: merges a main process with its helpers for CPU, memory, process count, network and disk rates. Supports localized app names (Chinese first on Chinese systems) and color / monochrome app icons, while identity, sorting and quit checks stay based on stable internal names.
- **Fixed-width status bar rotation**: the status item is pinned at 128pt so the menu bar never jumps. An identity-based queue holds at most 3 candidates (per-core CPU ≥ 5% and ≥ 1/4 of the top app, 2.5 pp hysteresis, 2-sample minimum hold), switching every 5 seconds by default. Each displayed app gets its own 11–13 pt font size; only names still too wide at 11 pt are truncated by measured width with "…".
- **Load-driven breathing dot**: the leading `●` fades smoothly between opacity 1.0 and 0.15 at a pace driven by whole-machine CPU (≈ 2.8 s per cycle at 0%, ≈ 0.53 s at 100%), composited by Core Animation with no main-thread animation cost. `●` reflects system-wide load, not a specific app. Toggle **Settings › Dot Breathing Animation** off for a static dot if you prefer no pulsing animation (purely a visual preference, not a CPU-saving feature).
- **Four status bar modes & tooltip**: App Rotation / Total CPU / Mem Pressure / Dot Only (28 pt). Hovering shows whole-machine CPU, memory used/total and pressure band, the current top app, the 1-minute peak app and the rotation candidate list (current item marked with `[ ]`).
- **Lag Analysis**: a three-state machine over 10/60/300s CPU EMAs plus page-ins, disk I/O, thread surge, wait/stall and throttling, attributing up to 2 suspects (empty slots hidden) highlighted in deep red in the ranking rows. A dedicated one-line verdict (`App — cause · suggested action`, derived from the top suspect with a generic reason-to-action mapping) and a 1 s `host_statistics`-only watch timer that escalates to 1 s sampling for 6 ticks when whole-machine CPU in a 1 s window is ≥35% and +20 pp, or when a new firing suspect appears with whole-machine CPU ≥35% or memory pressure at the absolute Warn/Critical band (≥2); 60 s cooldown, 6 s post-window peak recap. Nothing is persisted.
- **App ranking & summaries**: 14 fixed app slots, clickable CPU / Mem / Proc / Net / Disk headers for sorting and direction (persisted). Columns can be selectively hidden under **Settings › Display & Appearance › Hidden Columns** (at least one data column stays visible); the panel width shrinks by 90.4pt per hidden column (760pt with all 5 columns, down to 398.4pt with 1), with the memory/battery/storage board scaled and truncated to fit, followed by "User Apps Total", "System/Background" (expands to the top 20 processes without an `.app` bundle) and "Overall Load".
- **App submenu**: top 3 CPU-burning processes (name + PID + CPU% + memory), Copy Details (plain text including the main process path), Quit (`SIGTERM`) and Force Quit (`SIGKILL`) — single-click action with PID-reuse verification (cached snapshot plus live executable path check) and deferred signal delivery after menu tracking ends.
- **System dashboards**: Memory (pressure band, physical/used/cached/swap, App/Wired/Compressed), Battery (charge, power source, max capacity, cycle count, temperature), Storage (capacity, free space, plus S.M.A.R.T. health, wear percentage and power-on hours), aligned with Activity Monitor definitions.
- **Alerts & leak watch**: High-Load Alerts (off by default) run three independent channels — single-app CPU, whole-machine CPU, and memory pressure — with configurable duration, cooldown and repeat interval, naming the top app; the optional memory-leak watch (off by default) flags apps growing ≥512 MiB over 10 minutes using an in-memory window only.
- **Settings & i18n**: graphical toggles for dashboards, status bar mode, rotation interval, icon style, alert rules, Launch at Login and UI language (English / 简体中文, **defaults to English**), persisted in `NSUserDefaults`. Idle sampling backs off from 5s to 10s; opening the menu never raises the cadence (only the 1 s watch timer's detection — a 1 s CPU jump ≥35% & +20 pp, or a new firing suspect with CPU ≥35% or memory pressure ≥2 — temporarily escalates to 1 s for 6 ticks).

## Quick Start

```bash
git clone https://github.com/coolxtc/X-Monitor.git
cd X-Monitor
./build.sh
open X-Monitor.app
```

Click the `●` in the menu bar to see live per-app data. For development, run `cargo run --release` directly (notifications and Launch at Login are auto-disabled outside a bundled `.app`).

## Installation & Build

### Requirements

| Dependency | Requirement |
|---|---|
| OS | macOS (Intel or Apple Silicon) |
| Build tools | Xcode Command Line Tools |
| Rust | stable, edition 2021 |
| Launch at Login (optional) | macOS 13+ and a signed `.app` bundle |

### Installation options

**1. Release DMG (recommended)**

Download `X-Monitor-<version>.dmg` (universal: x86_64 + arm64) from [Releases](https://github.com/coolxtc/X-Monitor/releases), open it and drag the app into `/Applications`. Release DMGs are produced by GitHub Actions via `./build.sh --universal --dmg`.

**2. Build `.app` from source**

```bash
./build.sh                     # host architecture, outputs ./X-Monitor.app (ad-hoc signed)
./build.sh --universal         # x86_64 + arm64 universal bundle
./build.sh --universal --dmg   # package a DMG into dist/
cp -R X-Monitor.app /Applications/
```

`build.sh` ad-hoc signs the bundle because `SMAppService` requires a valid signature to register a login item, and replaces the bundle atomically so a running binary's inode is never overwritten. For public distribution, replace it with a Developer ID signature and notarization. If Gatekeeper blocks first launch of an ad-hoc build, allow it in System Settings → Privacy & Security.

**3. Run directly (development)**

```bash
cargo run --release
```

## Usage

- Click the menu bar item to open the menu. Items update in place on each sample while open; while closed, only the status bar title updates. Refresh cadence stays at the 5s / 10s adaptive interval — opening the menu does not increase it.
- Click the CPU / Mem / Proc / Net / Disk column headers to sort; click the same column again to toggle direction (arrow marks direction). The App column is not sortable; hidden columns are restored via Settings › Display & Appearance › Hidden Columns.
- Click `›` on an app row for its top 3 processes, Copy Details, or Quit (`SIGTERM`) / Force Quit (`SIGKILL`) — only for processes the current user can signal.
- Click the "System/Background" row to expand a read-only panel with the top 20 processes without an `.app` bundle, in CPU-descending order.
- Settings submenu:

```text
Settings
├ Display & Appearance ›
│  ├ Show Battery / Show Storage / Show Totals / Show Lag Analysis / Show App Icons
│  ├ Icon Style: Color / Monochrome (disabled when app icons are off)
│  └ Hidden Columns › Hide CPU / Memory / Processes / Network / Disk (at least one stays visible)
├ Status Bar ›
│  ├ Status Bar Display: App Rotation / Total CPU / Mem Pressure / Dot Only
│  ├ Rotation Interval: 5s / 8s / 12s
│  └ Dot Breathing Animation (on by default; off = static dot)
├ Alerts ›
│  ├ High-Load Alerts
│  ├ Memory-Leak Watch (alerts on ≥512 MiB growth in 10 min; in-memory only)
│  └ Alert Rules ›
│     ├ System CPU Threshold (exits 10 pts below) › 70% / 75% / 80% / 90%
│     ├ App CPU Threshold (exits 30 pts below) › 100% / 150% / 200% / 300%
│     ├ Duration (continuously above threshold) › 10 / 20 / 30 / 60 s
│     ├ Alert Cooldown (new episode, per channel) › 15 / 30 / 60 minutes
│     └ Repeat Interval (while alert stays active) › 15 / 30 / 60 minutes
└ General ›
   ├ Launch at Login (disabled outside a .app bundle or on macOS < 13)
   └ Language › 简体中文 / English
```

Settings take effect immediately (the menu is rebuilt outside AppKit menu tracking). First enabling High-Load Alerts triggers the system authorization prompt. On desktop Macs without a battery, the Battery dashboard shows placeholder rows; disable it in Settings to hide the section.

### Self-tests

```bash
cargo test                     # 206 unit tests
cargo clippy --all-targets -- -D warnings
cargo run -- --dump            # print one menu snapshot as text lines to stdout
cargo run -- --selftest        # headless check: ObjC target, menu build and update
./X-Monitor.app/Contents/MacOS/x-monitor --notify-test   # notification test (.app only)
```

### Self-overhead benchmark

`--bench <secs>` runs the exact AppKit + `CFRunLoopTimer` path, prints per-tick `BENCH_TICK_JSON` lines and a final `BENCH_JSON` summary (`getrusage(RUSAGE_SELF)` single-core % and whole-machine %, plus `sample` / `menu` / `status` segment timings and physical footprint). `--bench-ctl <path>` is a sequence-tagged control file (line 1: monotonically increasing sequence; line 2: `0`/`1`) read at the end of each tick; the new `XMonDotBreath` state takes effect immediately via `update_breath`, without restarting or rebuilding the menu, and each `BENCH_TICK_JSON` line reports both the intended `flag` and the actually applied `breath` for phase cross-checking.

```bash
cargo build --release
python3 scripts/bench.py --rounds 12 --label "A/B"   # single-process ABBA paired experiment, mean + 95% CI + A-state guard
```

`scripts/bench.py` samples external `WindowServer` CPU by differencing `ps` cumulative CPU time alongside the process's own `RUSAGE_SELF` increments — `--bench` itself cannot observe `WindowServer`. Always use paired alternating A/B rounds; unpaired "before vs after" deltas are dominated by compositor baseline noise. After discarding the first 2 warmup ticks, it also enforces absolute ceilings on A-state mean `sample_ms ≤ 25`, `status_ms ≤ 10` and `self_core_pct ≤ 1.5`, exiting non-zero on violation (used as the 12-round guard in `release.yml` Checks).

## Configuration Reference

All preferences are stored as strings in `NSUserDefaults` (domain `com.echo.x-monitor`). Changes made in the menu apply immediately; terminal changes require a **restart**, and `defaults write` must use `-string`:

| Key | Meaning | Valid values | Default |
|---|---|---|---|
| `XMonLang` | UI language | `en` / `zh` | `en` |
| `XMonStatusMode` | Status bar mode | `rotate` / `cpu` / `mem` / `dot` | `rotate` |
| `XMonRotateInterval` | Rotation dwell in seconds | `5`–`30` | `5` |
| `XMonDotBreath` | Breathing animation on the status dot | `1` / `0` | `1` |
| `XMonShowAppIcons` | Show app icons | `1` / `0` | `1` |
| `XMonIconStyle` | Icon style | `color` / `mono` | `color` |
| `XMonShowBattery` | Show Battery dashboard | `1` / `0` | `1` |
| `XMonShowStorage` | Show Storage dashboard | `1` / `0` | `1` |
| `XMonShowTotals` | Show summary rows | `1` / `0` | `1` |
| `XMonShowLagAnalysis` | Show Lag Analysis | `1` / `0` | `1` |
| `XMonSortKey` | Sort column | `cpu` / `mem` / `count` / `net` / `disk` | `cpu` |
| `XMonSortDir` | Sort direction | `asc` / `desc` | `desc` |
| `XMonAlert` | High-Load Alerts | `1` / `0` | `0` |
| `XMonAlertCpu` | Whole-machine CPU threshold (exit = threshold − 10) | `50`–`99` | `75` |
| `XMonAlertAppCpu` | Single-app CPU threshold (exit = threshold − 30) | `100`–`600` | `150` |
| `XMonAlertForSecs` | Continuous over-limit duration in seconds | `5`–`300` | `10` |
| `XMonAlertCooldownMin` | Cooldown before a new alert episode, in minutes | `1`–`1440` | `15` |
| `XMonAlertRepeatMin` | Repeat interval while an alert stays active, in minutes | `5`–`1440` | `30` |
| `XMonLeakAlert` | Memory-leak watch | `1` / `0` | `0` |

```bash
defaults write com.echo.x-monitor XMonLang -string zh          # switch to Chinese UI
defaults write com.echo.x-monitor XMonIconStyle -string mono   # monochrome icons
defaults write com.echo.x-monitor XMonAlertCpu -string 80      # 80% CPU threshold
```

Launch at Login is managed by `SMAppService` and is not stored in `NSUserDefaults`.

## Metric Definitions

| Metric | Source | Notes |
|---|---|---|
| CPU | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_user_time + ri_system_time` | Delta from the previous sample, normalized by each pid's real elapsed interval, summed per app; one fully loaded core ≈ 100% |
| Memory | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_phys_footprint` | Same basis as Activity Monitor's Memory column (includes compressed/swapped pages); summed over the main process and all helpers; falls back to `ri_resident_size` (RSS) when unavailable |
| Network | private `NetworkStatistics.framework` via `src/netstat_shim.c` (per-source TCP/UDP byte counters) | 1 s snapshots while the menu is open; per-pid real-time rate (B/s) from deltas over the real interval, summed per app; `-` when idle |
| Disk | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_diskio_bytesread/written` | Real-time rate (B/s) from each sample's delta over the real elapsed time; `-` when idle |
| Memory dashboard | `host_statistics64` + `sysctlbyname` | App = anonymous − purgeable; Used = anonymous + wired + compressed; Cached = external + purgeable; swap from `vm.swapusage`; pressure band from `kern.memorystatus_vm_pressure_level` (same basis as Activity Monitor, no misleading percentage) |
| Battery | `ioreg -r -c AppleSmartBattery` | First read synchronously when the menu opens, then background refresh every 30 s; max capacity = `AppleRawMaxCapacity / DesignCapacity` when `MaxCapacity <= 100` (Apple Silicon), otherwise `MaxCapacity / DesignCapacity`; temperature in 1/100 °C |
| Storage | `statfs("/System/Volumes/Data")` (falls back to `statfs("/")`) + `diskutil -plist` | Decimal GB (matching Activity Monitor); S.M.A.R.T. health, wear and power-on hours from a `diskutil` cache refreshed on menu open with a 5-minute TTL |
| Whole-machine CPU | `host_statistics(HOST_CPU_LOAD_INFO)` | RunCat basis, averaged across cores and clamped to 0–99.9%; drives the breathing dot and "Overall Load" |
| Whole-machine memory | `host_statistics64` (same `MemInfo` as the Memory dashboard) | Whole-machine "Memory Used" = anonymous + wired + compressed; only falls back to summing per-app footprints if unavailable (those include shared/compressed/swapped pages and can exceed physical RAM) |
| 1-minute peak | In-memory rolling window (per-app CPU from the last 60 s of samples) | Highest value in the window (`-` below 1%); feeds the tooltip and Lag Analysis, no dedicated menu row |
| Lag Analysis | 10/60/300s CPU EMAs + `PROC_PIDTASKINFO` / `getloadavg` | CPU sustained/spike, page-ins, disk I/O, thread surge, wait/stall and throttling (non-CPU reasons gated by system pressure); 2-sample confirmation, 3-sample hysteresis clear; 60 s cooldown only suppresses repeated reason refreshes; excludes X-Monitor and System/Background; a one-line verdict shows the top suspect and a generic suggested action |
| Memory-leak watch | In-memory 600 s growth window | Alerts on ≥480 s span, ≥512 MiB growth and ≤10% negative growth with ≥6 samples; 2 h per-app cooldown, nothing persisted |

> Network and disk both show real-time rates (B/s) and sort on that basis; the Network/Disk cells of the three summary rows are sums of their group rates. Network and battery collection runs only while the menu is open and stops when it closes.

## How It Works

```text
CFRunLoopTimer (main thread: 5s / 10s idle back-off; no speed-up while menu is open)
  ├─ 1s host_statistics-only watch timer → 1s burst sampling on (u≥35% & +20pp) or
  │    (new Firing && (u≥35% || mem_pressure≥2 Warn/Critical)); 60s cooldown, 6 ticks
  └─ Aggregator::sample()
       ├─ libproc: proc_listallpids + proc_pid_rusage (incl. PROC_PIDTASKINFO)
       ├─ appmeta / procinfo: localized names, icons and process attribution
       ├─ netinfo::read()    ← while menu is open, 1 s snapshots from NetworkStatistics shim
       ├─ battery::read()    ← while menu is open, 30 s refresh (ioreg text parsing)
       ├─ meminfo::read()    ← host_statistics64 + sysctlbyname
       ├─ storage::read()    ← statfs("/System/Volumes/Data") + diskutil -plist cache
       └─ alert / leak::tick ← notification and leak-watch state machines
  ├─ Snapshot::render_rows() → Vec<Row> (UI-decoupled row model)
  └─ MenuBuilder::update()   → updates existing NSMenuItems in place while open
```

| File | Responsibility |
|---|---|
| `src/main.rs` | CFRunLoop timer, adaptive interval, 1 s watch timer & burst sampling, `AppState` (`thread_local` on main thread), alert/leak driving, `--dump` / `--selftest` / `--notify-test` / `--bench` |
| `src/sampler.rs` | Process sampling & per-app aggregation, sorting, rotation queue, Lag Analysis, 1-minute peak window, `Row` model and text rendering, tooltip |
| `src/alert.rs` | High-load alert pure state machine (three independent channels, duration + hysteresis, cooldown/repeat, gap protection) |
| `src/leak.rs` | Memory-leak watch (600 s in-memory window, growth criteria and cooldown) |
| `src/appmeta.rs` | Localized app names and icon paths, caching and background warm-up |
| `src/procinfo.rs` | Task info, throttling state and system load helpers |
| `src/notify.rs` / `src/notify_shim.c` | Notification wrapper / compile-time C shim that `dlopen`s `UserNotifications.framework` and posts via blocks |
| `src/netinfo.rs` / `src/netstat_shim.c` | Per-pid cumulative network bytes & rate deltas / compile-time C shim subscribing to private `NetworkStatistics.framework` TCP/UDP source counters |
| `src/gray_shim.m` | Compile-time Objective-C shim for monochrome icon desaturation |
| `src/battery.rs` | `ioreg` output parsing and background cache |
| `src/meminfo.rs` | Memory statistics, pressure band and swap collection via pure FFI |
| `src/storage.rs` | Data volume capacity (legacy `statfs` ABI) and S.M.A.R.T. cache |
| `src/sysload.rs` | Whole-machine CPU usage and load-driven breath period |
| `src/menu.rs` | Stateful `MenuBuilder`, dynamically registered ObjC target class, header sorting, app submenus, settings and alert rules submenus |
| `src/config.rs` | User settings and sort preference via `NSUserDefaults` |
| `src/i18n.rs` | English / Simplified Chinese message tables (compile-time static, no runtime allocation) |
| `src/layout.rs` | Column definitions, sort keys/direction, header coordinates/size, fixed status bar width, 4 tab-stop groups (single source of layout truth) |
| `src/autostart.rs` | Launch at Login (`SMAppService.mainAppService`, lazy `dlopen`, auto-disabled outside a bundle) |
| `src/objc.rs` | Minimal Objective-C runtime / AppKit FFI wrapper, rich titles, breathing dot and app icons, `NSUserDefaults`, tooltip / clipboard helpers |
| `build.rs` / `build.sh` | Compiles and archives the 3 shims / assembles, ad-hoc signs and packages `X-Monitor.app` (`--universal`, `--dmg`) |

### Design Notes

- **Zero third-party crates, minimal FFI surface**: messages are sent directly via `objc_msgSend`; only two classes are registered dynamically and idempotently (`XMonTarget` for menu actions + `NSMenuDelegate`, and `XMonHeaderCellView` for header clicks). Three compile-time shims (`netstat_shim.c`, `notify_shim.c`, `gray_shim.m`) are built by `build.rs`.
- **Memory management**: each refresh and each rich-text title runs inside an `AutoreleasePool`, and `alloc`/`new` (+1) objects are released when done; fonts and 4 groups of `NSParagraphStyle` attribute dictionaries are cached globally per font size for the process lifetime.
- **Settings changes are deferred**: toggling a setting schedules a one-shot main-run-loop timer that rebuilds the menu outside AppKit menu tracking, instead of replacing a tracked `NSMenu` synchronously from a menu action.
- **On-demand refresh & row mapping**: `NSMenuDelegate` tracks whether the menu is open. The header, 14 app slots, summary and lag slots keep a fixed shape; `build` and `update` consume the same `Row` sequence and update by row index rather than string matching, while Battery/Storage sections are pushed conditionally and the menu is rebuilt on language or dashboard changes.
- **Fixed status bar width with adaptive font size**: `layout::STATUS_WIDTH` (128pt) pins the `NSStatusItem` length. Font size is chosen from the measured width of the worst-case " 100%" suffix in the 11–13 pt range and stays constant per app; only text still too wide at 11 pt is truncated by measured glyph width with "…".
- **Breathing load dot**: `●` is a standalone 8 pt `CALayer` on the status item's button, animated with `CABasicAnimation` on `opacity` (`1.0 ↔ 0.15`, `autoreverses`, `easeInEaseOut`, infinite repeat) and composited by Core Animation — near-zero main-thread cost (versus ~9% CPU when rewriting text alpha at 25 Hz, since each `setAttributedTitle` triggers a ~3.4 ms status bar relayout). `sysload::breath_period` uses a single logistic curve `0.335 + 2.465 / (1 + (usage/100 / 0.4748)^3.30)`: 2.8 s at 0%, 2.36 s at 30%, 0.87 s at 70%, 0.71 s at 80%, 0.60 s at 90%, 0.53 s at 100%, smooth with no kink; duration changes under 0.3 s are ignored so jitter does not reset the phase. Turning off Settings › Dot Breathing Animation removes the animation and pins opacity at 1.0.
- **Child apps follow their parent**: a process is attributed to the outermost user application in its ppid chain, so helpers and sub-apps launched by an app aggregate into the parent; helper bundles are not used for names or icons.
- **Background collection does not block the main thread**: network and battery collection run only while the menu is open and are served from background caches; the first battery read runs synchronously on menu open, all later reads are asynchronous.
- **Single-threaded UI**: timer callbacks, menu actions and header clicks all run on the AppKit main thread; shared state uses `thread_local` with no locks.
- **CI**: The `Checks` step of `.github/workflows/release.yml` runs `cargo fmt --check`, `cargo test`, `clippy -D warnings`, `--selftest`, `--dump`, `cargo build --release` and the 12-round `scripts/bench.py --rounds 12` performance guard on `macos-latest`; the same workflow builds a universal DMG on `v*` tags and uploads it to GitHub Releases.

## FAQ

**Q1: Why do the app memory numbers sum to more than physical RAM?**
A: App rows report each process's `ri_phys_footprint`, which includes shared libraries, compressed and swapped pages — summing per app double-counts them. "Overall Load" therefore uses the whole-machine figure (anonymous + wired + compressed) instead of summing the rows.

**Q2: Why do network and battery stop updating when the menu is closed?**
A: By design, to reduce background overhead. Network snapshots and `ioreg` battery refreshes run only while the menu is open. CPU/memory sampling and the alert state machines keep running at 5s/10s, and the status bar title keeps updating.

**Q3: Why are notifications and Launch at Login unavailable under `cargo run`?**
A: `UNUserNotificationCenter` and `SMAppService` require a bundled `.app`. In a raw binary the notification shim degrades to `available=false` without an authorization prompt or ObjC exception. Use `./build.sh` and `open X-Monitor.app`.

**Q4: macOS says the app "cannot be verified" on first launch.**
A: Local builds are ad-hoc signed and not notarized. Click "Open Anyway" in System Settings → Privacy & Security, or sign with Developer ID and notarize for distribution.

**Q5: Why can a single app show more than 100% CPU?**
A: 100% means one fully loaded core, so multi-core apps can exceed it. "Whole-machine CPU" is averaged across cores (0–99.9%).

## Known Limitations

- macOS only; Launch at Login requires macOS 13+ and a signed `.app`.
- `storage.rs` links the legacy `statfs` ABI (non-INODE64 layout) and allocates the full 2168-byte buffer; if macOS removes that ABI, switch to `statfs$INODE64` and its struct.
- Network monitoring relies on the private `NetworkStatistics.framework` (same source as `nettop`/Activity Monitor); if a future macOS removes or renames its symbols, the Network column silently shows `-` (the shim logs one diagnostic line on failure).
- Battery max-capacity parsing assumes the Apple Silicon `MaxCapacity` (percent) layout when `MaxCapacity <= 100`; verify on new hardware generations if the ioreg schema changes.
- High-load alerts require system notification permission; once denied, no further prompt appears, but enabling permission later in System Settings takes effect without restarting the app.
- The 1-minute peak and Lag Analysis mainly cover sample time (5s/10s cadence); the 1 s watch timer escalates sampling for 6 ticks when a 1 s window has CPU ≥35% and +20 pp, or a new firing suspect appears with CPU ≥35% or memory pressure ≥2 (absolute Warn/Critical band; 60 s cooldown), targeting ≥2 s stalls. The 6 s post-window recap usually spans only one 5s/10s menu tick; sub-second spikes can still be missed.
- "Quit App" is unavailable when the main process cannot be identified or the current user cannot signal it (no submenu is shown).
- Ad-hoc signed local builds may be blocked by Gatekeeper; see [FAQ](#faq).

## Contributing

Open an [Issue](https://github.com/coolxtc/X-Monitor/issues) or a Pull Request ([PRs](https://github.com/coolxtc/X-Monitor/pulls)). Before submitting, run:

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- --selftest
cargo run -- --dump
```

For design trade-offs or feature ideas, start a discussion in [Issues](https://github.com/coolxtc/X-Monitor/issues).

## License

[MIT License](LICENSE) © 2026 coolxtc. Permissive: use, copy, modify, merge, publish, distribute, sublicense and sell, provided the copyright notice and license text are retained.
