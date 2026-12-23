# X-Monitor

English | [简体中文](README.zh-CN.md)

A macOS menu-bar performance monitor that aggregates CPU, memory, processes, disk and network **per application**. Pure Rust standard library + system C APIs / Objective-C runtime FFI (plus a tiny compile-time C shim), **zero third-party crates**; the release binary is ~400 KB.

![Status bar item](docs/screenshot-menubar.png)

![Expanded monitor menu](docs/screenshot-menu-en.png)

## Features

- **Status bar title**: fixed width (128pt), so rotating between different app names never makes the menu bar jump. Rotates through the top 3 apps with CPU ≥ 10% (app name + CPU% in a monospaced-digit font whose size adapts between 9 and 13 pt to the measured text width — short names grow to 13 pt to use the fixed width, long names shrink to 9 pt to show more characters, and only names still too wide at 9 pt are truncated by measured pixel width with a trailing "…"); when all are below 10%, shows the single highest one. The leading `●` breathes (smooth opacity fade between 1.0 and 0.15) at a pace driven by whole-machine CPU usage (same `host_statistics(HOST_CPU_LOAD_INFO)` basis as RunCat): whole-machine CPU usage: up to 30% counts as light load and stays around 2.8–2.4 s per cycle, then speeds up markedly (≈ 1.46 s at 50%, ≈ 0.87 s at 70%) and keeps accelerating under high load (≈ 0.71 s at 80%, ≈ 0.60 s at 90%) to about 0.53 s per cycle at full load; a single logistic curve, smooth with no piecewise kink. `●` reflects system-wide load, not a specific app.
- **Status bar display modes & tooltip**: besides the default "App Rotation", Settings can switch the status bar to whole-machine CPU (`CPU 46%`), memory pressure (`Mem Normal/Warning/Critical`) or dot-only (the status item narrows to 28 pt). Hovering the status item shows a tooltip with whole-machine CPU, memory used/total and pressure band, the current top app and the 1-minute peak app.
- **1-minute peak**: a 60-second in-memory rolling window (nothing persisted) rendered as a fixed "1m Peak <App> <CPU%>" row under Overall Load; it only sees sample-time values (5s/10s cadence) and shows `-` when the best is below 1%.
- **App ranking**: aggregates CPU, memory, process count, network and disk per application (Helper processes included; network/disk show real-time rates). Defaults to CPU descending; click any column header to sort by it, click the same column again to toggle ascending/descending (arrow marks direction). Sort preference is persisted in `NSUserDefaults`. Sampling interval backs off from 5s to 10s when idle.
- **Overall load row**: below the per-app totals, an "Overall Load" row summarises the whole machine — CPU from `host_statistics` (same basis as the breathing dot, 0–100% across cores), memory as whole-machine "Memory Used" (anonymous + wired + compressed, same source as the Memory dashboard below, never exceeding physical RAM; the per-app rows above report each process's physical footprint including shared/compressed/swapped pages, so summing them can exceed physical RAM — this row deliberately does not sum them), plus process count, network and disk summed across all rows.
- **App submenu**: each app row opens a submenu with its top 3 CPU-burning processes (process name + CPU%), "Copy Details" (summary row + main PID + top processes as plain text copied to the clipboard), "Quit <App>" (`SIGTERM` to the main process) and "Force Quit <App>" (`SIGKILL`, for hung apps).
- **System dashboards**: Memory (pressure band, physical/used/cached/swap, App/Wired/Compressed), Battery (charge, power source, max capacity, cycle count, temperature), Storage (usage, used/total, progress bar), aligned with Activity Monitor definitions.
- **Settings submenu**: switch the status bar display mode (App Rotation / Total CPU / Mem Pressure / Dot Only), toggle "High-Load Alerts" (off by default), toggle Battery and Storage dashboards, toggle Launch at Login (`SMAppService`), switch UI language (English / 简体中文; **defaults to English**). Persisted in `NSUserDefaults`.
- **High-load alerts (off by default)**: when enabled, a system notification is posted after whole-machine CPU stays ≥ 90% for 3 consecutive samples (80% hysteresis exit), or memory pressure stays ≥ Warning for 3 consecutive samples (`UNUserNotificationCenter` via `src/notify_shim.c`); 30-minute cooldown per alert kind; bundled `.app` only, and the first enable triggers the system authorization prompt.
- **Quick actions**: Open Activity Monitor, Quit X-Monitor (also `Command+Q`, including while the panel is open).
- **Fast startup**: a baseline sample runs immediately at launch (the menu is ready at once) and the first real CPU reading arrives about 1 s later.
- **Quiet usability tweaks**: status bar rotation pauses while the menu is open and alternates evenly across candidates; opening the menu refreshes a stale sample (>2 s) and freezes row order so an expanded app submenu never drifts to another row on refresh; "Copy Details" includes the main process path and every top process's PID and memory; high-load alerts name the top app and accept configurable thresholds; an optional memory-leak watch (off by default) reports sustained ≥512 MiB growth over 10 minutes from an in-memory window only.

## Requirements & Build

Requires macOS (Intel or Apple Silicon), Xcode Command Line Tools, Rust stable (edition 2021). Launch at Login uses `SMAppService` (macOS 13+); everything else has no version requirement.

```bash
# Run directly (dev)
cargo run --release

# Build the .app bundle (outputs ./X-Monitor.app, ad-hoc signed)
./build.sh
open X-Monitor.app

# Install to Applications
cp -R X-Monitor.app /Applications/
```

> `build.sh` ad-hoc signs the bundle because `SMAppService` requires a valid signature to register a login item. For public distribution, replace it with a Developer ID signature and notarization.

## Usage

- Click the menu bar item to open the menu. Refresh cadence stays the same as when closed (5s / 10s adaptive). While open, menu items update in place on each sample; while closed, only the status bar title is updated.
- Click the CPU / Mem / Proc / Net / Disk column headers to sort; clicking the App column does nothing.
- Click `›` on an app row to open its submenu: top 3 processes, Copy Details, Quit (`SIGTERM`) or Force Quit (`SIGKILL`) the app (only works for processes owned by the current user).
- Settings submenu: the status bar display mode (4 choices) and the "High-Load Alerts" toggle take effect immediately; toggling "Show Battery" / "Show Storage" adds or removes rows immediately; "Launch at Login" uses the system login items API (macOS 13+, signed `.app` required); language switches instantly, no restart.
- On desktop Macs without a battery, the Battery dashboard shows placeholder rows (menu row count stays stable; disable it in Settings to hide the whole section).
- Alert rules (CPU threshold, consecutive samples, cooldown, memory-leak watch) can be set graphically in **Settings › Alert Rules**, with inline explanations and immediate effect. Preferences can also be edited from the terminal (restart the app to apply):

```bash
defaults write com.echo.x-monitor XMonLang -string zh              # UI language: en / zh (default en)
defaults write com.echo.x-monitor XMonShowBattery -string 0        # hide Battery dashboard
defaults write com.echo.x-monitor XMonShowStorage -string 0        # hide Storage dashboard
defaults write com.echo.x-monitor XMonSortKey -string mem          # sort column: cpu/mem/count/net/disk
defaults write com.echo.x-monitor XMonSortDir -string asc          # sort direction: asc / desc
defaults write com.echo.x-monitor XMonStatusMode -string cpu      # status bar mode: rotate / cpu / mem / dot (default rotate)
defaults write com.echo.x-monitor XMonAlert -string 1             # high-load alerts: 1 on / 0 off (default 0)
defaults write com.echo.x-monitor XMonAlertCpu -string 70         # alert CPU threshold: 50-99 (default 90; exit = threshold - 10)
defaults write com.echo.x-monitor XMonAlertStreak -string 5       # consecutive over-limit samples: 1-60 (default 3)
defaults write com.echo.x-monitor XMonAlertCooldownMin -string 10 # per-kind alert cooldown in minutes: 1-1440 (default 30)
defaults write com.echo.x-monitor XMonLeakAlert -string 1         # memory-leak watch: 1 on / 0 off (default 0)
```

<details>
<summary>中文界面预览</summary>

![Chinese menu](docs/screenshot-menu.png)

</details>

### Metric Definitions

| Metric | Source | Notes |
|---|---|---|
| CPU | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_user_time + ri_system_time` | Delta from previous sample, summed per process group; one fully loaded core ≈ 100% (one syscall per process per tick) |
| Memory | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_phys_footprint` | Same basis as Activity Monitor's Memory column (physical footprint, including compressed/swapped memory); summed per app across the main process and all helpers; falls back to `ri_resident_size` (RSS) when unavailable |
| Network | private `NetworkStatistics.framework` via `src/netstat_shim.c` (per-source TCP/UDP byte counters, 1 s refresh) | Per-pid real-time rate (B/s) from deltas over the actual interval, summed per app; `-` when idle |
| Disk | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_diskio_bytesread/written` | Real-time rate (B/s) from each sample's delta over the actual elapsed time; `-` when idle |
| Memory dashboard | `host_statistics64` + `sysctlbyname` | App = anonymous − purgeable; Used = anonymous + wired + compressed; swap from `vm.swapusage`; pressure band (Normal/Warning/Critical) comes from the kernel's `kern.memorystatus_vm_pressure_level` (same basis as Activity Monitor) and no percentage is shown — although `memory_pressure` calls `kern.memorystatus_level` a free percentage, the kernel formula counts active/inactive pages and file cache, so it is not truly free RAM |
| Battery | `ioreg -r -c AppleSmartBattery` (background refresh every 30s) | Max capacity = `AppleRawMaxCapacity / DesignCapacity` on Apple Silicon (where `MaxCapacity` is reported as 0–100%), otherwise `MaxCapacity / DesignCapacity`; temperature unit is 1/100 °C |
| Storage | legacy `statfs("/System/Volumes/Data")` (falls back to `statfs("/")`) | Decimal GB (matching Activity Monitor), 16-cell progress bar |
| Whole-machine CPU | `host_statistics(HOST_CPU_LOAD_INFO)` | RunCat basis, 0–100% across all cores; drives the breathing dot and the Overall Load row |
| Whole-machine memory | `host_statistics64` (same `MemInfo` as the Memory dashboard) | Whole-machine "Memory Used" = anonymous + wired + compressed, matching the Memory dashboard; not the sum of per-app footprints (those include shared/compressed/swapped pages and can exceed physical RAM when summed) |
| 1-minute peak | In-memory rolling window (per-app CPU from the last 60s of samples) | Records per-app CPU on each sample into a 60s window and reports the highest value; sample-time data only, so spikes shorter than the 5s/10s interval can be missed; the row shows `-` when the best is below 1% |

> Network and disk both show real-time rates (B/s), and sorting uses the same basis; the Network/Disk cells of the "User Apps Total", "System/Background" and "Overall Load" rows are sums of the corresponding group rates. Opening the menu does not increase the sampling cadence; it keeps updating on the 5s/10s idle back-off.

## Development & Self-test

```bash
cargo test                     # 78 unit tests (parsing, sorting/prefs, config, i18n, load/breath pacing, rendering, peak window, alert state machine, FFI struct layouts)
cargo clippy --all-targets     # should report 0 warnings

# Print one menu snapshot as text lines for alignment/metric checks
cargo run -- --dump

# Headless self-test: registers the ObjC target class, builds and updates a full menu
cargo run -- --selftest

# Notification self-test (bundled .app only; raw binaries degrade to available=false without any prompt)
./X-Monitor.app/Contents/MacOS/x-monitor --notify-test
```

## Architecture

```
CFRunLoopTimer (main thread: 5s / 10s idle back-off; no speed-up while menu is open)
  └─ Aggregator::sample()
       ├─ libproc: proc_listallpids + proc_pid_rusage (+ proc_pidinfo/proc_pidpath for process metadata)
       ├─ netinfo::read()    ← background thread, 1s snapshot from NetworkStatistics shim (delta rates)
       ├─ battery::read()    ← background thread, 30s refresh (ioreg text parsing)
       ├─ meminfo::read()    ← host_statistics64 + sysctlbyname
       └─ storage::read()    ← statfs("/System/Volumes/Data")
  ├─ Snapshot::render_rows() → Vec<Row> (UI-decoupled row model)
  └─ MenuBuilder::update()   → updates existing NSMenuItems in place while open
```

| File | Responsibility |
|---|---|
| `src/main.rs` | CFRunLoop timer, adaptive interval, `AppState` (`thread_local` on main thread), `--dump` / `--selftest` / `--notify-test`, alert driving |
| `src/sampler.rs` | Process sampling & per-app aggregation, sorting, 1-minute peak window, `Row` model and text rendering, status title/width/tooltip text |
| `src/alert.rs` | High-load alert state machine (3 consecutive samples, 80% CPU hysteresis exit, 30-minute per-kind cooldown), pure logic with unit tests |
| `src/notify.rs` | System notification wrapper (`UNUserNotificationCenter` via `notify_shim.c`; auto-disabled outside a bundled `.app`) |
| `src/notify_shim.c` | Compile-time C shim: dlopens `UserNotifications.framework`, requests authorization and posts local notifications via blocks |
| `src/sysload.rs` | Whole-machine CPU usage via `host_statistics(HOST_CPU_LOAD_INFO)` (RunCat basis) and breath period from load |
| `src/netinfo.rs` | Background per-second snapshot of per-pid cumulative network bytes; rate deltas over real intervals |
| `src/netstat_shim.c` | Compile-time C shim: dlopens private NetworkStatistics.framework and subscribes to TCP/UDP source counters via blocks (same source as nettop/Activity Monitor; avoids the `nettop -L 0` spin bug) |
| `src/battery.rs` | `ioreg` output parsing, background cache |
| `src/meminfo.rs` | Memory statistics and swap collection via pure FFI |
| `src/storage.rs` | Data volume capacity collection (legacy `statfs` ABI) |
| `src/menu.rs` | Stateful `MenuBuilder`, dynamically registered ObjC target class, header sorting, app submenu cache, settings submenu |
| `src/config.rs` | User settings (dashboard toggles, language, status bar mode, alert toggle) and sort preference, persisted in `NSUserDefaults` |
| `src/i18n.rs` | English / Simplified Chinese message tables (compile-time static tables, no runtime allocation) |
| `src/autostart.rs` | Launch at Login (`SMAppService.mainAppService`, lazy `dlopen`, auto-disabled outside a bundle) |
| `src/objc.rs` | Minimal Objective-C runtime / AppKit FFI wrapper, monospaced tab-stop rich titles, `NSUserDefaults`, tooltip / clipboard / status item length helpers |
| `src/layout.rs` | Column definitions, sort keys/direction, header coordinates/size, fixed status bar width, tab stops (single source of layout truth) |
| `build.sh` | Assembles and ad-hoc signs `X-Monitor.app` (replaces the bundle atomically to avoid overwriting a running binary's inode) |

### Design Notes

- **Zero Objective-C source**: messages are sent directly via `objc_msgSend`; only two classes are registered dynamically (`XMonTarget` for menu actions + `NSMenuDelegate`, and `XMonHeaderCellView` for header clicks), idempotently.
- **Memory management**: each refresh and each rich-text title runs inside an `AutoreleasePool`, and `alloc`/`new` (+1) objects are released when done; the monospaced font and both `NSParagraphStyle` attribute dictionaries are cached globally per font size and owned for the process lifetime.
- **Settings changes are deferred**: toggling a setting schedules a one-shot main-run-loop timer that rebuilds the menu outside AppKit menu tracking, instead of replacing the tracked `NSMenu` synchronously from inside a menu action.
- **On-demand refresh**: `NSMenuDelegate` tracks whether the menu is open. While open, items update in place on each sample without raising the sampling cadence (idle back-off 5s/10s is kept); while closed, rebuilding the menu is skipped (only the status bar title updates).
- **Fixed status bar width with adaptive font size**: `layout::STATUS_WIDTH` (128pt) pins the `NSStatusItem` length so menu bar icons never shift during rotation. The font size adapts between 9 and 13 pt to the measured text width (`objc::fit_status_name` / `fit_font_size`): short text grows to 13 pt to use the fixed width, long text shrinks to 9 pt to show more characters, and only text still too wide at 9 pt is truncated by measured glyph width with "…". Only a tiny guaranteed side padding (`layout::STATUS_SIDE_PAD` = 0.5 pt) and a 4 pt dot gap are kept.
- **Breathing load dot**: the `●` is a standalone `CALayer` (8 pt circle) added as a sublayer of the status item's button, animated with a `CABasicAnimation` on `opacity` (`1.0 ↔ 0.15`, `autoreverses`, `easeInEaseOut`, infinite repeat) composed by Core Animation — zero main-thread animation cost (measured `top` CPU ≈ 0.0%, versus ~9% when the text alpha was rewritten at 25 Hz; every `setAttributedTitle` triggers a ~3.4 ms status bar relayout). `sysload::breath_period` follows RunCat's idea of "faster with heavier load", using a single logistic curve `0.335 + 2.465 / (1 + (usage/100 / 0.4748)^3.30)`: 2.8 s per cycle at 0%, 2.36 s at 30% (light load ≤ 30% stays in the 2.x-second range), 0.87 s at 70%, 0.71 s at 80%, 0.60 s at 90%, and 0.53 s at 100%, smooth with no piecewise kink; the animation duration is updated on each sample, and changes smaller than 0.12 s are ignored so small sampling jitter doesn't reset the breath phase. The dot is positioned to the left of the centered title using the measured text width.
- **Row index mapping**: the menu has a fixed row shape (1 header + 14 app slots + fixed dashboard rows + actions); `build` and `update` consume the same `Row` sequence, never matching on strings.
- **Config & i18n**: settings (dashboard toggles, language, sort preference) live in `NSUserDefaults`; UI defaults to English and can switch to Simplified Chinese in Settings or via `XMonLang`.
- **Child apps follow their parent**: a process is attributed to the outermost user application in its parent chain, so helper processes and sub-apps launched by an app (e.g. WorkBuddy and its Computer Use helper app) aggregate into the parent app.
- **Background collection does not block the main thread**: network bytes are sampled on a background thread from the `NetworkStatistics` shim, and `ioreg` battery data is refreshed on a timer and served from cache. Note the first battery read happens synchronously on the first sample (startup only).
- **Single-threaded UI**: timer callbacks, menu actions and header clicks all run on the AppKit main thread; shared state uses `thread_local` with no locks.
- **Peak window & high-load alerts**: the 1-minute peak is a 60-second in-memory rolling window of per-app CPU samples (nothing persisted) shown as one fixed row under Overall Load. Alerts are a pure state machine (3 consecutive samples, 80% CPU hysteresis exit, 30-minute per-kind cooldown); notifications go through `src/notify_shim.c`, which dlopens `UserNotifications.framework` at runtime and silently disables itself outside a bundled `.app` (`cargo run` / `cargo test`), never triggering a prompt or an ObjC exception.
- **CI**: GitHub Actions runs `cargo fmt --check`, `cargo test`, `clippy -D warnings`, `--selftest`, `--dump` and a release build on `macos-latest`.

## Known Limitations

- macOS only.
- `storage.rs` links the legacy `statfs` ABI (non-INODE64 layout) and allocates the full 2168-byte buffer; if macOS ever removes that ABI, switch to `statfs$INODE64` and its struct.
- Network monitoring relies on the private `NetworkStatistics.framework` (same source as nettop/Activity Monitor); if a future macOS removes or renames its symbols, the Network column silently shows `-` (the shim logs one diagnostic line on failure).
- Battery max-capacity parsing assumes the Apple Silicon `MaxCapacity` (percent) vs `DesignCapacity` (mAh) layout when `MaxCapacity <= 100`; verify on new hardware generations if the ioreg schema changes.
- High-load alerts require running as a bundled `.app` (auto-disabled under `cargo run`) and the system notification permission; once the user denies it, no further prompt appears.
- The 1-minute peak only covers sample time (5s/10s cadence); spikes shorter than the sampling interval can be missed.
- "Quit App" is unavailable for apps where the main process cannot be identified or the current user cannot signal it (row shows no submenu).
- Launch at Login requires macOS 13+ and a signed `.app` bundle (`build.sh` ad-hoc signs by default; it is automatically disabled when run via `cargo run`).
- Ad-hoc signed local builds may be blocked by Gatekeeper on first launch; allow them in System Settings → Privacy & Security, or build with Developer ID signing + notarization.

## License

MIT © coolxtc. Anyone may use, copy, modify, merge, publish, distribute, sublicense and use it commercially under the terms of the [MIT License](LICENSE).
