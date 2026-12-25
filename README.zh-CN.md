# X-Monitor

按应用聚合的 macOS 菜单栏性能监控：把 CPU、内存、进程数、网络与磁盘活动归到具体应用，让「是谁在吃资源」一眼可见。纯 Rust 标准库 + 系统 C / Objective-C FFI，零第三方 crate，适合不想装常驻套件、只想点开菜单栏看一眼的 macOS 用户。

[English](README.md) | 简体中文

[![CI](https://github.com/coolxtc/X-Monitor/actions/workflows/release.yml/badge.svg)](https://github.com/coolxtc/X-Monitor/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/coolxtc/X-Monitor)](https://github.com/coolxtc/X-Monitor/releases)
[![License](https://img.shields.io/github/license/coolxtc/X-Monitor)](LICENSE)
![macOS](https://img.shields.io/badge/platform-macOS-lightgrey)

> 对应当前主分支代码 · 最后更新：2026-12-24

![菜单栏状态项](docs/screenshot-menubar.png)

![展开的监控菜单（中文界面）](docs/screenshot-menu.png)

<details>
<summary>英文界面预览</summary>

![展开的监控菜单（英文界面）](docs/screenshot-menu-en.png)

</details>

## 目录

- [功能特性](#功能特性)
- [快速开始](#快速开始)
- [安装与构建](#安装与构建)
- [使用指南](#使用指南)
- [配置参考](#配置参考)
- [指标口径](#指标口径)
- [工作原理](#工作原理)
- [常见问题](#常见问题)
- [已知限制](#已知限制)
- [贡献](#贡献)
- [许可证](#许可证)

## 功能特性

- **按应用聚合**：将主进程与 Helper 进程合并统计 CPU、内存、进程数、网络与磁盘速率；支持本地化应用名（中文系统优先显示中文名）和彩色 / 黑白应用图标，内部身份与排序仍基于稳定名称。
- **固定宽度状态栏轮播**：状态栏宽度固定 128pt，轮播时菜单栏不跳动。按身份队列维护最多 3 个候选（单核 CPU ≥ 5% 且 ≥ 最高应用的 1/4，2.5 个百分点滞回、2 拍最短停留），默认 5 秒切换；字号按当前应用单独在 11–13pt 间自适应，超长才按实测宽度截断加「…」。
- **负载呼吸圆点**：标题前的 `●` 随整机 CPU 使用率平滑呼吸（透明度 1.0 ↔ 0.15），负载越高越快（0% 约 2.8 秒一轮，100% 约 0.53 秒一轮），由 Core Animation 合成，主线程零动画开销。`●` 代表整机负载，不对应某个应用。在「设置 › 圆点呼吸动画」关闭后变为静态圆点，仅为个人视觉偏好（实测对 WindowServer 的额外 CPU 开销影响可忽略）。
- **四种状态栏模式与悬停提示**：应用轮播 / 整机 CPU / 内存压力 / 仅圆点（收窄至 28pt）；悬停显示整机 CPU、内存用量与压力档位、当前最高应用、1 分钟峰值应用和轮播候选列表（当前项以 `[ ]` 标注）。
- **卡顿分析**：基于 10/60/300s CPU EMA 以及换页、磁盘 I/O、线程数、等待阻塞、系统节流等信号的三态状态机，归因最多 2 个嫌疑应用（空槽自动隐藏），在排行榜中以深红高亮；额外给出「一句话卡顿结论」（嫌疑应用 + 原因 + 通用建议动作），并由 1s 仅读 `host_statistics` 的轻量监听 timer 在 1s 窗口 CPU 突增（≥35% 且 +20pp，或新出现 Firing 且整机 CPU ≥35% / 内存压力 ≥2（Warn/Critical 绝对档位），60s 冷却）时临时提到 1s 采样 6 拍，事后 6s 内回看尖峰峰值。不落盘。
- **应用排行与汇总**：固定 14 个应用槽位，点击 CPU / 内存 / 进程 / 网络 / 磁盘表头切换排序与升/降序，排序偏好持久化。可在「设置 › 显示与外观 › 隐藏列」中指定隐藏哪些数据列（至少保留 1 列）；面板宽度按隐藏列数每列收缩 90.4pt（5 列全显 760pt，仅剩 1 列 398.4pt），内存/电池/存储看板同步等比缩放并按栏宽截断。下方为「用户应用合计」「系统/后台」（可展开 Top 20 无 `.app` 归属进程）与「整机负载」三行汇总。
- **应用子菜单**：Top 3 高 CPU 子进程（进程名 + PID + CPU% + 内存）、复制进程详情（纯文本含主进程路径）、退出（`SIGTERM`）与强制退出（`SIGKILL`）；单次点击即执行，保留 PID 复用校验（缓存快照 + 实时可执行文件路径双重核对），并在菜单 tracking 结束后延迟发信号。
- **系统看板**：内存（压力档位、物理/已用/缓存/交换、App/联动/压缩）、电池（电量、电源、最大容量、循环次数、温度）、存储（容量与可用空间，另附 S.M.A.R.T. 健康度、寿命消耗与通电时长），口径对齐「活动监视器」。
- **告警与观察哨**：高负载通知（默认关闭）含应用 CPU / 整机 CPU / 内存压力三条独立通道，持续时长、冷却与重发间隔可配，正文点名最高应用；内存泄漏观察哨（默认关闭）仅用内存滚动窗口识别 10 分钟内持续增长 ≥512 MiB 的应用。
- **设置与国际化**：图形化开关看板、状态栏模式、轮播间隔、图标样式、告警规则、开机自启与界面语言（English / 简体中文，默认 English），配置持久化到 `NSUserDefaults`。空闲时采样自动从 5s 降频至 10s，菜单展开不提频（仅 1s 监听检测到 CPU 突增 ≥35% 且 +20pp，或新出现 Firing 且整机 CPU ≥35% / 内存压力 ≥2 时才临时提至 1s 采样 6 拍）。

## 快速开始

```bash
git clone https://github.com/coolxtc/X-Monitor.git
cd X-Monitor
./build.sh
open X-Monitor.app
```

打开菜单栏中的 `●` 即可查看按应用聚合的实时数据。开发调试可直接运行 `cargo run --release`（无 `.app` 打包时，通知与开机自启自动禁用）。

## 安装与构建

### 环境要求

| 依赖 | 要求 |
|---|---|
| 操作系统 | macOS（Intel 或 Apple Silicon） |
| 编译工具 | Xcode Command Line Tools |
| Rust | stable，edition 2021 |
| 开机自启（可选） | macOS 13+，且须为已签名的 `.app` bundle |

### 安装途径

**1. 下载 Release DMG（推荐）**

从 [Releases](https://github.com/coolxtc/X-Monitor/releases) 下载 `X-Monitor-<版本>.dmg`（universal，含 x86_64 与 arm64），双击打开后拖入 `/Applications`。发布包由 GitHub Actions 通过 `./build.sh --universal --dmg` 生成。

**2. 从源码构建 `.app`**

```bash
./build.sh                 # 当前架构，输出 ./X-Monitor.app（ad-hoc 签名）
./build.sh --universal     # 同时构建 x86_64 + arm64
./build.sh --universal --dmg   # 打包 DMG 到 dist/
cp -R X-Monitor.app /Applications/
```

`build.sh` 对 bundle 做 ad-hoc 签名：`SMAppService` 要求有效签名才能注册登录项，且脚本会整体替换 bundle 以避免覆盖运行中进程的 inode。对外分发请改用 Developer ID 签名并公证；首次打开 ad-hoc 包若被 Gatekeeper 拦截，需在「系统设置 → 隐私与安全性」放行。

**3. 直接运行（开发）**

```bash
cargo run --release
```

## 使用指南

- 点击菜单栏项展开菜单。展开时菜单项随采样原地更新，收起时只更新状态栏标题；刷新节奏保持 5s / 10s 自适应，展开菜单本身不会提频（1s 监听检测到 CPU 突增 ≥35% 且 +20pp，或新出现 Firing 且 CPU ≥35% / 内存压力 ≥2 时会触发 1s 突发采样 6 拍）。
- 点击表头「CPU / 内存 / 进程 / 网络 / 磁盘」切换排序列，再点同一列切换升/降序（箭头标示方向）；「应用」列不可排序；隐藏的列可在「设置 › 显示与外观 › 隐藏列」中重新勾选显示。
- 点击应用行的 `›` 展开子菜单，查看 Top 3 子进程、复制进程详情，或退出（`SIGTERM`）/ 强制退出（`SIGKILL`）该应用；仅对当前用户有权限发信号的进程有效。
- 点开「系统/后台」行可展开只读面板，按 CPU 降序列出前 20 个无 `.app` 归属的进程。
- 「设置」子菜单结构：

```text
设置
├ 显示与外观 ›
│  ├ 显示电池 / 显示存储 / 显示合计行 / 显示卡顿分析 / 显示应用图标
│  ├ 图标色调：彩色 / 黑白（关闭应用图标时禁用）
│  └ 隐藏列 › 隐藏 CPU / 内存 / 进程数 / 网络 / 磁盘（至少保留 1 列）
├ 状态栏 ›
│  ├ 状态栏显示：应用轮播 / 整机 CPU / 内存压力 / 仅圆点
│  ├ 轮播间隔：5 秒 / 8 秒 / 12 秒
│  └ 圆点呼吸动画（默认开启；关闭后为静态圆点）
├ 告警 ›
│  ├ 高负载通知
│  ├ 内存泄漏观察哨（10 分钟增长 ≥512 MiB 时提醒；仅内存窗口、不落盘）
│  └ 告警规则 ›
│     ├ 整机 CPU 阈值（低于阈值 10 个百分点退出） › 70% / 75% / 80% / 90%
│     ├ App CPU 阈值（单核口径，低于阈值 30 个百分点退出） › 100% / 150% / 200% / 300%
│     ├ 持续时长（越限持续该时长才告警） › 10 / 20 / 30 / 60 秒
│     ├ 通知冷却（新告警最短间隔） › 15 / 30 / 60 分钟
│     └ 持续告警重发间隔（同一次告警未解除时） › 15 / 30 / 60 分钟
└ 通用 ›
   ├ 开机自启（非 .app bundle 或 macOS < 13 时禁用）
   └ 语言 › 简体中文 / English
```

菜单内修改即时生效（设置变更会在 AppKit 菜单跟踪结束后重建菜单）；首次开启「高负载通知」时系统会请求通知授权。桌面 Mac 无电池时「电池状态」显示占位行，可在设置中关闭整段。

### 自检与测试

```bash
cargo test                     # 206 个单元测试
cargo clippy --all-targets -- -D warnings
cargo run -- --dump            # stdout 打印一份菜单文本快照
cargo run -- --selftest        # 无界面自检：ObjC target、菜单构建与更新
./X-Monitor.app/Contents/MacOS/x-monitor --notify-test   # 通知自测（仅 .app）
```

### 自身开销基准

`--bench <secs>` 走与正常运行完全一致的 AppKit + `CFRunLoopTimer` 路径，逐拍输出 `BENCH_TICK_JSON`，结束时输出 `BENCH_JSON` 汇总（`getrusage(RUSAGE_SELF)` 单核/整机百分比、`sample` / `menu` / `status` 三段耗时与物理内存足迹）。`--bench-ctl <path>` 是带序号的控制文件（首行递增序号、次行 `0`/`1`），每拍末尾读取并立即通过 `update_breath` 生效，无需重启或重建菜单；每行 `BENCH_TICK_JSON` 同时输出预期 `flag` 与实际生效 `breath`，供相位交叉校验。

```bash
cargo build --release
python3 scripts/bench.py --rounds 12 --label "A/B"   # 单进程 ABBA 交替配对实验，输出均值、95% CI 与 A 态绝对上限护栏
```

`scripts/bench.py` 通过差分外部 `WindowServer` 的 `ps` 累计 CPU 时间与本进程 `RUSAGE_SELF` 增量观测开销——`--bench` 自身看不到 `WindowServer`。必须用交替配对 A/B 轮次；非配对的「操作前后」差值会被合成器基线噪声淹没。丢弃前 2 拍冷启动预热后，脚本还对 A 态有效样本均值施加绝对上限：`sample_ms ≤ 25`、`status_ms ≤ 10`、`self_core_pct ≤ 1.5`，超限返回非零（即 `release.yml` Checks 中的 12 轮基准护栏）。

## 配置参考

所有偏好以字符串形式保存在 `NSUserDefaults`（域 `com.echo.x-monitor`）。图形化修改即时生效；终端修改需**重启应用**后生效，`defaults write` 请统一使用 `-string`：

| 键 | 含义 | 合法值 | 默认值 |
|---|---|---|---|
| `XMonLang` | 界面语言 | `en` / `zh` | `en` |
| `XMonStatusMode` | 状态栏模式 | `rotate` / `cpu` / `mem` / `dot` | `rotate` |
| `XMonRotateInterval` | 轮播停留秒数 | `5`–`30` | `5` |
| `XMonDotBreath` | 圆点呼吸动画开关 | `1` / `0` | `1` |
| `XMonShowAppIcons` | 显示应用图标 | `1` / `0` | `1` |
| `XMonIconStyle` | 图标色调 | `color` / `mono` | `color` |
| `XMonShowBattery` | 显示电池看板 | `1` / `0` | `1` |
| `XMonShowStorage` | 显示存储看板 | `1` / `0` | `1` |
| `XMonShowTotals` | 显示汇总行 | `1` / `0` | `1` |
| `XMonShowLagAnalysis` | 显示卡顿分析 | `1` / `0` | `1` |
| `XMonSortKey` | 排序列 | `cpu` / `mem` / `count` / `net` / `disk` | `cpu` |
| `XMonSortDir` | 排序方向 | `asc` / `desc` | `desc` |
| `XMonAlert` | 高负载通知 | `1` / `0` | `0` |
| `XMonAlertCpu` | 整机 CPU 阈值（退出线 = 阈值 − 10） | `50`–`99` | `75` |
| `XMonAlertAppCpu` | 应用 CPU 阈值（单核口径，退出线 = 阈值 − 30） | `100`–`600` | `150` |
| `XMonAlertForSecs` | 越限持续时长（秒） | `5`–`300` | `10` |
| `XMonAlertCooldownMin` | 新告警 episode 冷却分钟数 | `1`–`1440` | `15` |
| `XMonAlertRepeatMin` | 持续告警重发间隔（分钟） | `5`–`1440` | `30` |
| `XMonLeakAlert` | 内存泄漏观察哨 | `1` / `0` | `0` |

```bash
defaults write com.echo.x-monitor XMonLang -string zh          # 切换中文界面
defaults write com.echo.x-monitor XMonIconStyle -string mono   # 黑白图标
defaults write com.echo.x-monitor XMonAlertCpu -string 80      # CPU 阈值 80%
```

开机自启由 `SMAppService` 管理，不落 `NSUserDefaults`。

## 指标口径

| 指标 | 来源 | 说明 |
|---|---|---|
| CPU | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_user_time + ri_system_time` | 与上次采样做差，按每 pid 的真实间隔归一化后按应用求和；单核满载约 100% |
| 内存 | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_phys_footprint` | 与活动监视器「内存」列同口径（含压缩/换出内存）；按应用汇总主进程 + 全部 helper；不可用时回退 `ri_resident_size`（RSS） |
| 网络 | 私有 `NetworkStatistics.framework`（`src/netstat_shim.c`，TCP/UDP source 字节计数） | 菜单展开时每秒刷新一次，按真实间隔差分出每 pid 实时速率（B/s）再按应用汇总；无流量显示 `-` |
| 磁盘 | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_diskio_bytesread/written` | 每次采样按真实间隔差分得到实时速率（B/s）；无活动显示 `-` |
| 内存看板 | `host_statistics64` + `sysctlbyname` | App = 匿名 − 可清除；已用 = 匿名 + 联动 + 压缩；缓存 = external + purgeable；交换取 `vm.swapusage`；压力档位取内核 `kern.memorystatus_vm_pressure_level`（与活动监视器同源，不展示误导性的百分比） |
| 电池 | `ioreg -r -c AppleSmartBattery` | 菜单展开时同步首读，随后后台 30s 刷新；最大容量在 Apple Silicon（`MaxCapacity <= 100`）按 `AppleRawMaxCapacity / DesignCapacity` 计算，其余按 `MaxCapacity / DesignCapacity`；温度单位 1/100 °C |
| 存储 | `statfs("/System/Volumes/Data")`（回退 `statfs("/")`）+ `diskutil -plist` | 十进制 GB（与活动监视器一致）；S.M.A.R.T. 健康度、磨损与通电时长来自菜单展开时刷新的 `diskutil` 缓存（5 分钟 TTL） |
| 整机 CPU | `host_statistics(HOST_CPU_LOAD_INFO)` | RunCat 同口径，跨核平均并钳制在 0–99.9%；驱动呼吸圆点与「整机负载」行 |
| 整机内存 | `host_statistics64`（与内存看板同一份 `MemInfo`） | 整机「已使用内存」= 匿名 + 联动 + 压缩；仅在取不到时回退为各行 footprint 之和（后者含共享/压缩/换出页，求和可能超过物理内存） |
| 1 分钟峰值 | 内存滚动窗口（最近 60 秒各次采样的应用 CPU） | 取窗口内最高值（低于 1% 显示 `-`），只进悬停提示与卡顿归因，不单独占菜单行 |
| 卡顿分析 | 10/60/300s CPU EMA + `PROC_PIDTASKINFO` / `getloadavg` | CPU 持续/尖峰、换页、磁盘 I/O、线程激增、等待阻塞与系统节流（非 CPU 理由受系统压力门控）；2 拍确认、3 拍迟滞清除，60s 冷却只抑制重复理由刷新；排除自身与系统/后台；一句话结论展示首要嫌疑应用与通用建议动作 |
| 内存泄漏观察哨 | 内存中的 600s 增长窗口 | 跨度 ≥480s、增长 ≥512 MiB、负增长 ≤10%、≥6 样本时提醒；每应用 2h 冷却，不落盘 |

> 网络与磁盘均显示实时速率（B/s），排序使用同一口径；底部三行的网络/磁盘为对应分组速率之和。网络与电池采集仅在菜单展开时运行，收起即停。

## 工作原理

```text
CFRunLoopTimer（主线程，5s / 10s 空闲降频；菜单展开不提频）
  ├─ 1s 仅 host_statistics 监听 timer → (u≥35% 且 +20pp) 或
  │    (新 Firing 且 (u≥35% || 内存压力≥2 Warn/Critical 绝对档位)) 提至 1s 突发采样（60s 冷却，6 拍）
  └─ Aggregator::sample()
       ├─ libproc：proc_listallpids + proc_pid_rusage（含 PROC_PIDTASKINFO 等）
       ├─ appmeta / procinfo：本地化应用名、图标与进程归属解析
       ├─ netinfo::read()    ← 仅菜单展开时，后台每秒从 NetworkStatistics shim 取快照
       ├─ battery::read()    ← 仅菜单展开时，后台 30s 刷新（ioreg 文本解析）
       ├─ meminfo::read()    ← host_statistics64 + sysctlbyname
       ├─ storage::read()    ← statfs("/System/Volumes/Data") + diskutil -plist 缓存
       └─ alert / leak::tick ← 通知与泄漏观察状态机
  ├─ Snapshot::render_rows() → Vec<Row>（与 UI 解耦的行模型）
  └─ MenuBuilder::update()   → 展开期间按行下标原地更新 NSMenuItem
```

| 文件 | 职责 |
|---|---|
| `src/main.rs` | CFRunLoop 定时器、自适应降频、1s 监听与突发采样、`AppState`（主线程 `thread_local`）、告警与泄漏驱动、`--dump` / `--selftest` / `--notify-test` / `--bench` |
| `src/sampler.rs` | 进程采样与按应用聚合、排序、轮播队列、卡顿归因、1 分钟峰值窗口、`Row` 模型与文本渲染、tooltip |
| `src/alert.rs` | 高负载通知纯状态机（三通道独立、持续时长 + 迟滞退出、冷却/重发、断档保护），可独立单测 |
| `src/leak.rs` | 内存泄漏观察哨（600s 内存窗口、增长判据与冷却） |
| `src/appmeta.rs` | 本地化应用名与图标路径解析、缓存与后台预热 |
| `src/procinfo.rs` | 进程任务信息、节流状态与系统负载读取辅助 |
| `src/notify.rs` / `src/notify_shim.c` | 系统通知封装 / 编译期 C shim：`dlopen UserNotifications.framework` 并用 blocks 投递 |
| `src/netinfo.rs` / `src/netstat_shim.c` | 每 pid 网络累计字节与速率差分 / 编译期 C shim：订阅私有 `NetworkStatistics.framework` 的 TCP/UDP source 计数 |
| `src/gray_shim.m` | 编译期 Objective-C shim：黑白图标的去饱和处理 |
| `src/battery.rs` | `ioreg` 输出解析与后台缓存 |
| `src/meminfo.rs` | 内存统计、压力档位与交换空间的纯 FFI 采集 |
| `src/storage.rs` | 数据卷容量采集（legacy `statfs` ABI）与 S.M.A.R.T. 缓存 |
| `src/sysload.rs` | 整机 CPU 使用率与按负载计算的呼吸周期 |
| `src/menu.rs` | 有状态 `MenuBuilder`、动态注册 ObjC target 类、表头排序、应用子菜单、设置与告警规则子菜单 |
| `src/config.rs` | `NSUserDefaults` 配置与排序偏好读写 |
| `src/i18n.rs` | 中英文文案表（编译期静态表，零运行时分配） |
| `src/layout.rs` | 列定义、排序键/方向、表头坐标与尺寸、状态栏固定宽度、4 组 tab stops（布局唯一来源） |
| `src/autostart.rs` | 开机自启（`SMAppService.mainAppService`，延迟 `dlopen`，非 bundle 自动禁用） |
| `src/objc.rs` | Objective-C runtime / AppKit 最小 FFI 封装、富文本标题、呼吸圆点与应用图标、`NSUserDefaults`、tooltip / 剪贴板辅助 |
| `build.rs` / `build.sh` | 编译并归档 3 个 shim / 组装、ad-hoc 签名与打包 `X-Monitor.app`（含 `--universal`、`--dmg`） |

### 设计要点

- **零第三方依赖，最小 FFI 面**：只通过 `objc_msgSend` 发消息，动态幂等注册 `XMonTarget`（菜单 action + `NSMenuDelegate`）与 `XMonHeaderCellView`（表头点击）两个类；3 个编译期 shim（`netstat_shim.c`、`notify_shim.c`、`gray_shim.m`）由 `build.rs` 编译归档。
- **内存管理**：每轮刷新与每个富文本标题包一层 `AutoreleasePool`，`alloc`/`new` 的 +1 对象用完即 `release`；字体与 4 组 `NSParagraphStyle` 属性字典按字号全局缓存，进程生命周期内持有。
- **设置变更延迟生效**：切换设置后通过主 run loop 的一次性定时器在菜单 tracking 之外重建菜单，避免同步替换正在被 AppKit 跟踪的 `NSMenu`。
- **按需刷新与行映射**：`NSMenuDelegate` 跟踪菜单展开状态。表头 1 行、14 个应用槽位、汇总与卡顿槽位保持固定结构，`build` 与 `update` 消费同一份 `Row` 序列、按行下标更新而非字符串匹配；电池/存储段按开关压入，语言或看板变更时重建菜单。
- **固定状态栏宽度与自适应字号**：`layout::STATUS_WIDTH`（128pt）固定 `NSStatusItem` 长度；字号按最坏后缀「 100%」实测宽度在 11–13pt 间选定，同一应用字号恒定，仅 11pt 仍超宽时按字形宽度截断加「…」。
- **负载呼吸圆点**：`●` 是挂在状态栏按钮 layer 上的独立 8pt `CALayer`，用 `CABasicAnimation` 对 `opacity` 做 `1.0 ↔ 0.15` 无限往返动画，由 Core Animation 合成（主线程近乎零开销，而 25Hz 改写文本透明度约 9% CPU，因每次 `setAttributedTitle` 触发 ~3.4ms 重排）。`sysload::breath_period` 用单条 logistic 曲线 `0.335 + 2.465 / (1 + (usage/100 / 0.4748)^3.30)` 映射：0% → 2.8s、30% → 2.36s、70% → 0.87s、80% → 0.71s、90% → 0.60s、100% → 0.53s，光滑无拐点；周期变化 <0.3s 时不重建动画以免重置相位；「设置 › 圆点呼吸动画」关闭时移除动画并固定透明度为 1.0。
- **子应用归属父应用**：进程沿 ppid 链归属到最外层用户应用，由某应用拉起的 Helper 与子 app 合并到父应用统计；Helper bundle 不用于名称和图标。
- **后台采集不阻塞主线程**：网络与电池采集仅在菜单展开时启动并走后台缓存；首次电池读取在展开时同步执行，其余均为异步。
- **事件都在主线程**：定时器回调、菜单 action 与表头点击均运行在 AppKit 主线程，共享状态用 `thread_local` 无需锁。
- **CI**：`.github/workflows/release.yml` 的 `Checks` 步骤在 `macos-latest` 上运行 `cargo fmt --check`、`cargo test`、`clippy -D warnings`、`--selftest`、`--dump`、`cargo build --release` 与 12 轮 `scripts/bench.py --rounds 12` 性能护栏；同一工作流在 `v*` tag 上生成 universal DMG 并上传到 Release。

## 常见问题

**Q1：为什么各应用的内存加起来超过物理内存？**
A：应用行显示的是各进程 `ri_phys_footprint`，包含共享库、压缩与换出页，按应用求和会重复计入。因此「整机负载」行的内存采用整机口径（匿名 + 联动 + 压缩），不做逐行求和。

**Q2：为什么收起菜单后网络/电池数据不更新？**
A：这是刻意的省电设计。网络快照与 `ioreg` 电池刷新只在菜单展开期间运行，收起即停；CPU/内存与告警状态机始终按 5s/10s 节奏运行，状态栏标题照常更新。

**Q3：为什么 `cargo run` 下通知和开机自启不可用？**
A：`UNUserNotificationCenter` 与 `SMAppService` 要求以打包后的 `.app` 运行。裸二进制下通知 shim 自动降级为 `available=false`，不会弹授权框也不抛 ObjC 异常；请用 `./build.sh` 打包后通过 `open X-Monitor.app` 运行。

**Q4：首次打开提示「无法验证开发者」怎么办？**
A：本地构建为 ad-hoc 签名，未经公证。在「系统设置 → 隐私与安全性」点击「仍要打开」，或使用 Developer ID 签名并公证后分发。

**Q5：单个应用的 CPU 为什么会超过 100%？**
A：CPU 以单核满载为 100%，多核应用可高于 100%；「整机 CPU」则是跨核平均（0–99.9%）。

## 已知限制

- 仅支持 macOS；开机自启需 macOS 13+ 与已签名 `.app`。
- `storage.rs` 链接 legacy `statfs` ABI（非 INODE64 布局），按完整 2168 字节分配；若未来系统移除该 ABI，需改用 `statfs$INODE64` 与对应结构体。
- 网络监控依赖私有 `NetworkStatistics.framework`（与 `nettop` / 活动监视器同源）；若未来 macOS 移除或改名符号，网络列会静默显示 `-`（shim 失败时输出一行诊断日志）。
- 电池最大容量在 `MaxCapacity <= 100` 时按 Apple Silicon 百分比口径解析；新硬件若改变 ioreg 字段需重新核对。
- 高负载通知需系统授权；用户拒绝后不再弹窗，但之后在「系统设置 › 通知」补授权即可生效，无需重启应用。
- 1 分钟峰值与卡顿判据主要覆盖采样时刻（5s/10s 节奏）；1s 监听 timer 在 1s 窗口 CPU 突增（≥35% 且 +20pp，或新出现 Firing 且整机 CPU ≥35% / 内存压力 ≥2（Warn/Critical 绝对档位），60s 冷却）时临时提到 1s 采样 6 拍，目标覆盖 ≥2s 卡顿；窗口结束后 6s 回看按 5s/10s 节奏通常只显示 1 拍，亚秒级尖峰仍可能漏掉。
- 「退出应用」对主进程识别失败或当前用户无权发信号的应用不可用（无子菜单）。
- 本地 ad-hoc 签名构建可能被 Gatekeeper 拦截，见 [常见问题](#常见问题)。

## 贡献

欢迎提交 [Issue](https://github.com/coolxtc/X-Monitor/issues) 与 Pull Request（[PR 列表](https://github.com/coolxtc/X-Monitor/pulls)）。提交前请运行：

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- --selftest
cargo run -- --dump
```

与设计取舍或新功能想法，可在 [Issues](https://github.com/coolxtc/X-Monitor/issues) 中讨论。

## 许可证

[MIT License](LICENSE) © 2026 coolxtc。宽松许可：允许使用、复制、修改、合并、发布、分发、再许可与商用，须保留版权声明与许可文本。
