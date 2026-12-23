# X-Monitor

[English](README.md) | 简体中文

按应用聚合的 macOS 菜单栏性能监控。纯 Rust 标准库 + 系统 C API / Objective-C runtime FFI（含一个编译期 C shim），**零第三方 crate**，release 二进制约 400 KB。

![菜单栏状态项](docs/screenshot-menubar.png)

![展开的监控菜单](docs/screenshot-menu.png)

## 功能

- **状态栏标题**：固定宽度（128pt），轮播不同应用名时宽度不变，菜单栏不跳动。轮播 CPU ≥ 10% 的前 3 个应用（应用名 + CPU%，等宽数字字体，字号按文本实测宽度在 9~13pt 间自适应：短名放大到 13pt 有效利用固定宽度，长名缩小到 9pt 多显示几个字，9pt 仍放不下才按实测字形宽截断、尾部以「…」省略）；全部低于 10% 时固定显示最高的一个。开头的 `●` 按整机 CPU 使用率做呼吸式渐变（透明度在 1.0 与 0.15 之间平滑淡入淡出），负载越高呼吸越快：口径与 RunCat 相同（`host_statistics(HOST_CPU_LOAD_INFO)` 差分），≤30% 视为轻度负载维持在约 2.8~2.4 秒一轮，30%~70% 明显加快（50% ≈ 1.46 秒、70% ≈ 0.87 秒），高负载段继续加速（80% ≈ 0.71 秒、90% ≈ 0.60 秒），满载约 0.53 秒一轮，单条 logistic 曲线全程光滑无拐点。`●` 表示整机负载，不对应某个应用。界面默认英文，可在设置中切换为简体中文。
- **状态栏显示模式与悬停提示**：除默认的「应用轮播」外，可在设置中切换为整机 CPU（`CPU 46%`）、内存压力（`内存 正常/警告/紧张`）或仅圆点（状态栏项收窄到 28pt）；悬停状态栏项显示 tooltip：整机 CPU、内存已用/总量与压力档位、当前最高应用、近 1 分钟峰值应用。
- **近 1 分钟峰值**：内存里维护最近 60 秒的滚动窗口（不落盘），在「整机负载」下方固定显示一行「1 分钟峰值 <应用> <CPU%>」；只有采样时刻的数据（5s/10s 采样），最高值 < 1% 时显示 `-`。
- **应用排行**：按应用（含 Helper 进程）聚合 CPU、内存、进程数、网络、磁盘（网络/磁盘显示实时速率）；默认按 CPU 降序，点击表头任意列切换排序列，再点同一列切换升/降序（箭头标示方向），排序偏好持久化到 `NSUserDefaults`。采样空闲时自动降频 5s → 10s。
- **整机负载行**：应用列表下方的汇总区除「用户应用合计」「系统/后台」外，还有「整机负载」一行：CPU 为整机口径（`host_statistics`，与呼吸圆点同源），内存为整机「已使用内存」（匿名 + 联动 + 压缩，与下方内存看板同源，不会超过物理内存；上方各行内存是各进程物理占用 footprint，含共享/压缩/换出页，逐行相加可能超过物理内存，因此该行不做求和），进程数、网络、磁盘为全部行合计。
- **应用子菜单**：每个应用项的二级菜单列出 CPU 最高的 3 个子进程（进程名 + CPU%）、「复制进程详情」（应用汇总行 + 主进程 PID + Top 子进程，纯文本写入剪贴板）、「Quit <应用>」（向主进程发送 `SIGTERM`）和「Force Quit <应用>」（`SIGKILL`，用于卡死应用）。
- **系统看板**：内存（压力档位、物理/已用/缓存/交换、App/联动/压缩）、电池（电量、电源、最大容量、循环次数、温度）、存储（使用率、已用/总量、进度条），口径对齐「活动监视器」。
- **设置子菜单**：切换状态栏显示模式（应用轮播 / 整机 CPU / 内存压力 / 仅圆点）、开关「高负载通知」（默认关闭）、切换显示/隐藏电池、存储看板；一键开关开机自启（`SMAppService`）；切换界面语言（English / 简体中文，**默认 English**）。配置持久化到 `NSUserDefaults`。
- **高负载通知（默认关闭）**：开启后整机 CPU ≥ 90% 连续 3 个采样点（迟滞退出线 80%），或内存压力档位 ≥ 警告 连续 3 个采样点，发一条系统通知（`UNUserNotificationCenter`，经 `src/notify_shim.c` 投递）；同类通知 30 分钟冷却；仅打包后的 `.app` 可用，首次开启时系统会请求通知授权。
- **快捷操作**：打开活动监视器、退出 X-Monitor（也可用 `Command+Q`，面板展开时同样有效）。
- **启动即采样**：启动时立即做一次基线采样（菜单立刻可用），约 1 秒后得到首份真实 CPU 数据。
- **安静易用细节**：展开菜单时状态栏轮播暂停且按候选数严格均衡；点开菜单时若数据超过 2 秒未刷新则立即补采一帧，并冻结行序使刷新时已展开的子菜单不会串到别的行；「复制进程详情」附主进程路径和 Top 子进程的 PID/内存；高负载通知点名最高应用且阈值可配；可选的「内存泄漏观察哨」（默认关闭）仅用内存滚动窗口识别 10 分钟内持续增长 ≥512 MiB 的应用。

## 环境与构建

要求 macOS（Intel 或 Apple Silicon），Xcode Command Line Tools，Rust stable（edition 2021）。开机自启依赖 macOS 13+ 的 `SMAppService`，其余功能无版本限制。

```bash
# 直接运行（调试）
cargo run --release

# 打包 .app bundle（输出 ./X-Monitor.app，自动做 ad-hoc 签名）
./build.sh
open X-Monitor.app

# 安装到应用程序目录
cp -R X-Monitor.app /Applications/
```

> `build.sh` 会对产物做 ad-hoc 签名：`SMAppService` 要求 bundle 有有效签名才能注册登录项。对外分发时请改用 Developer ID 签名并公证。

## 使用

- 点击菜单栏项展开菜单：刷新频率与关闭时一致（5s / 10s 自适应）；展开时随采样原地更新菜单项，关闭时只更新状态栏标题。
- 点击表头「CPU / 内存 / 进程 / 网络 / 磁盘」切换排序，点击「应用」列无动作；再次点击同一列切换升/降序。
- 点击应用行的 `›` 展开子菜单，可查看其 Top 3 子进程、复制进程详情、退出（`SIGTERM`）或强制退出（`SIGKILL`）该应用（仅对当前用户有权限发信号的进程有效）。
- 「设置」子菜单：状态栏显示模式（4 选 1）与「高负载通知」开关即时生效；勾选/取消「显示电池」「显示存储」后菜单行会立即增减；「开机自启」走系统登录项（macOS 13+，需已签名的 `.app`）；语言可随时切换，无需重启。
- 桌面 Mac（无电池）上「电池状态」固定显示占位行，不影响菜单行数（关闭电池看板后整段隐藏）。
- 告警规则（CPU 阈值、连续次数、冷却时间、内存泄漏观察哨）可在 **设置 › 告警规则** 中图形化调整，菜单内含说明且即时生效。配置也可在终端读写，重启应用生效：

```bash
defaults write com.echo.x-monitor XMonLang -string zh              # 界面语言：en / zh（默认 en）
defaults write com.echo.x-monitor XMonShowBattery -string 0        # 隐藏电池看板
defaults write com.echo.x-monitor XMonShowStorage -string 0        # 隐藏存储看板
defaults write com.echo.x-monitor XMonSortKey -string mem          # 排序列：cpu/mem/count/net/disk
defaults write com.echo.x-monitor XMonSortDir -string asc          # 排序方向：asc / desc
defaults write com.echo.x-monitor XMonStatusMode -string cpu      # 状态栏模式：rotate / cpu / mem / dot（默认 rotate）
defaults write com.echo.x-monitor XMonAlert -string 1             # 高负载通知：1 开 / 0 关（默认 0）
defaults write com.echo.x-monitor XMonAlertCpu -string 70         # 高负载 CPU 阈值：50-99（默认 90；退出线 = 阈值 - 10）
defaults write com.echo.x-monitor XMonAlertStreak -string 5       # 连续超限采样次数：1-60（默认 3）
defaults write com.echo.x-monitor XMonAlertCooldownMin -string 10 # 同类通知冷却分钟数：1-1440（默认 30）
defaults write com.echo.x-monitor XMonLeakAlert -string 1         # 内存泄漏观察哨：1 开 / 0 关（默认 0）
```

### 指标口径

| 指标 | 来源 | 说明 |
|---|---|---|
| CPU | `proc_pid_rusage(RUSAGE_INFO_V3)` 的 `ri_user_time + ri_system_time` | 与上次采样做差，按进程组求和；单核满载约 100%（每进程每轮仅 1 次 syscall） |
| 内存 | `proc_pid_rusage(RUSAGE_INFO_V3)` → `ri_phys_footprint` | 与活动监视器「内存」列同口径（物理占用，含压缩/换出内存）；按应用汇总主进程 + 全部 helper；取不到时回退 `ri_resident_size`（RSS） |
| 网络 | 私有 `NetworkStatistics.framework`（`src/netstat_shim.c`，TCP/UDP source 字节计数，1s 刷新） | 按相邻快照的真实间隔差分得到每个 pid 的实时速率（B/s），按应用汇总；无流量显示 `-` |
| 磁盘 | `proc_pid_rusage(RUSAGE_INFO_V3)` 的 `ri_diskio_bytesread/written` | 每次采样按距上次采样的真实间隔差分得到实时速率（B/s）；无活动显示 `-` |
| 内存看板 | `host_statistics64` + `sysctlbyname` | App = 匿名 - 可清除；已用 = 匿名 + 联动 + 压缩；交换取 `vm.swapusage`；内存压力档位（正常/警告/紧张）取内核 `kern.memorystatus_vm_pressure_level`（与活动监视器同源），不展示百分数——`kern.memorystatus_level` 虽被 `memory_pressure` 称为 free percentage，但内核公式包含 active/inactive 与文件缓存，并非真正空闲 RAM |
| 电池 | `ioreg -r -c AppleSmartBattery`（后台 30s 刷新） | 最大容量：Apple Silicon 上 `MaxCapacity` 为 0–100 百分比时取 `AppleRawMaxCapacity / DesignCapacity`，其余取 `MaxCapacity / DesignCapacity`；温度单位 1/100 °C |
| 存储 | 旧版 `statfs("/System/Volumes/Data")`（失败回退 `statfs("/")`） | 十进制 GB（与活动监视器一致），16 格进度条 |
| 整机 CPU | `host_statistics(HOST_CPU_LOAD_INFO)` | RunCat 同口径，0~100%（所有核心平均）；驱动呼吸圆点与「整机负载」行 |
| 整机内存 | `host_statistics64`（与内存看板同一份 `MemInfo`） | 整机「已使用内存」= 匿名 + 联动 + 压缩；与下方内存看板一致，不是各应用 footprint 之和（后者相加会重复计入共享/压缩/换出而超过物理内存） |
| 1 分钟峰值 | 内存滚动窗口（最近 60 秒各次采样的应用 CPU） | 每轮采样把各应用 CPU 记入 60 秒窗口，取窗口内最高值；只有采样时刻的数据，短于采样间隔（5s/10s）的尖峰可能漏掉；最高值 < 1% 时该行显示 `-` |

> 网络与磁盘均显示实时速率（B/s），排序使用同一口径；底部「用户应用合计」「系统/后台」「整机负载」三行的网络/磁盘为对应分组的实时速率之和。菜单展开时不会额外提高采样频率，仍按 5s/10s 空闲降频更新。

<details>
<summary>English UI preview</summary>

![English menu](docs/screenshot-menu-en.png)

</details>

## 开发与自检

```bash
cargo test                     # 78 个单元测试（解析、排序与偏好、配置解析、i18n、负载与呼吸节奏、渲染、峰值窗口、通知状态机、FFI 结构体布局）
cargo clippy --all-targets     # 静态检查（应 0 警告）

# 打印一份菜单文本行，用于核对对齐与指标
cargo run -- --dump

# 无界面自检：注册 ObjC target 类、构建并更新一次完整菜单
cargo run -- --selftest

# 通知自测（仅打包后的 .app 有效；裸二进制自动降级为 available=false，不弹授权框）
./X-Monitor.app/Contents/MacOS/x-monitor --notify-test
```

## 架构

```
CFRunLoopTimer（主线程，5s / 10s 空闲降频；菜单展开不提频）
  └─ Aggregator::sample()
       ├─ libproc：proc_listallpids + proc_pid_rusage（进程元数据用 proc_pidinfo/proc_pidpath）
       ├─ netinfo::read()    ← 后台线程每秒从 NetworkStatistics shim 取快照（差分算速率）
       ├─ battery::read()    ← 后台线程 30s 刷新（ioreg 文本解析）
       ├─ meminfo::read()    ← host_statistics64 + sysctlbyname
       └─ storage::read()    ← statfs("/System/Volumes/Data")
  ├─ Snapshot::render_rows() → Vec<Row>（与 UI 解耦的行模型）
  └─ MenuBuilder::update()   → 展开期间按行下标原地更新 NSMenuItem
```

| 文件 | 职责 |
|---|---|
| `src/main.rs` | CFRunLoop 定时器、自适应降频、`AppState`（主线程 `thread_local`）、`--dump` / `--selftest` / `--notify-test`、高负载通知驱动 |
| `src/sampler.rs` | 进程采样与按应用聚合、排序、1 分钟峰值滚动窗口、`Row` 模型与文本渲染、状态栏标题/宽度/tooltip 文本 |
| `src/alert.rs` | 高负载通知状态机（连续 3 个采样点超限 + CPU 80% 迟滞退出 + 同类 30 分钟冷却），纯逻辑可单测 |
| `src/notify.rs` | 系统通知封装（`UNUserNotificationCenter`，经 `notify_shim.c`；非 `.app` 环境自动降级） |
| `src/notify_shim.c` | 编译期 C shim：dlopen `UserNotifications.framework`，用 blocks 回调请求授权与投递本地通知 |
| `src/sysload.rs` | 整机 CPU 使用率（`host_statistics(HOST_CPU_LOAD_INFO)`，RunCat 同口径）与按负载计算的呼吸周期 |
| `src/netinfo.rs` | 后台每秒读取按 pid 汇总的网络累计字节、按真实间隔差分网络速率 |
| `src/netstat_shim.c` | 编译期 C shim：dlopen 私有 NetworkStatistics.framework，用 blocks 订阅 TCP/UDP source 计数（与 nettop/活动监视器同源，避开 `nettop -L 0` 自旋 bug） |
| `src/battery.rs` | `ioreg` 输出解析、后台缓存 |
| `src/meminfo.rs` | 内存统计与交换空间的纯 FFI 采集 |
| `src/storage.rs` | 数据卷容量采集（旧版 `statfs` ABI） |
| `src/menu.rs` | 有状态 `MenuBuilder`、动态注册 ObjC target 类、表头点击排序、应用子菜单缓存、设置子菜单 |
| `src/config.rs` | 用户配置（看板开关、语言、状态栏模式、高负载通知开关）读写与 `NSUserDefaults` 持久化 |
| `src/i18n.rs` | 中英文文案表（编译期静态表，零运行时分配） |
| `src/autostart.rs` | 开机自启（`SMAppService.mainAppService`，dlopen 延迟加载，非 bundle 自动禁用） |
| `src/objc.rs` | Objective-C runtime / AppKit 最小 FFI 封装、等宽字体与 tab stops 富文本标题、`NSUserDefaults`、tooltip / 剪贴板 / 状态栏项长度辅助 |
| `src/layout.rs` | 列定义、排序键/方向、表头坐标与尺寸、状态栏固定宽度、两类 tab stops（布局唯一来源） |
| `build.sh` | 组装并 ad-hoc 签名 `X-Monitor.app`（整体替换 bundle，避免覆盖运行中进程的旧 inode） |

### 设计要点

- **零 Objective-C 源码**：通过 `objc_msgSend` 直接发消息；仅动态注册 `XMonTarget`（菜单 action + `NSMenuDelegate`）与 `XMonHeaderCellView`（表头点击）两个类，并做幂等注册。
- **内存管理**：每轮刷新、每个富文本标题各自包一层 `AutoreleasePool`，`alloc/new` 得到的 +1 对象用完即 `release`；等宽字体与两组 `NSParagraphStyle` 属性字典按字号全局缓存，进程生命周期内长期持有。
- **设置变更延迟生效**：切换设置后通过主 run loop 的一次性定时器在菜单 tracking 之外重建菜单，而不是在菜单 action 里同步替换正在被 AppKit 跟踪的 `NSMenu`。
- **按需刷新**：通过 `NSMenuDelegate` 跟踪菜单展开状态；展开时随每轮采样原地更新菜单项，不额外提高采样频率（保持 5s/10s 空闲降频）；关闭时跳过菜单重建（只更新状态栏标题）。
- **固定状态栏宽度与自适应字号**：`layout::STATUS_WIDTH`（128pt）固定 `NSStatusItem` 长度，轮播时菜单栏图标不跳动；字号按文本实测宽度在 9~13pt 间自适应（`objc::fit_status_name` / `fit_font_size`）：短文本放大到 13pt 有效利用固定宽度，长文本缩小到 9pt 多显示几个字，9pt 仍放不下才按实际字形宽度测量截断加「…」。左右仅保留极小保底边距（`layout::STATUS_SIDE_PAD` = 0.5pt）、圆点间距 4pt。
- **负载呼吸圆点**：`●` 是挂在状态栏按钮 `layer` 上的独立 `CALayer` 圆点（8pt），用 `CABasicAnimation` 对 `opacity` 做 `1.0 ↔ 0.15`、`autoreverses`、`easeInEaseOut`、无限循环动画，由 Core Animation 在渲染进程合成——主线程零动画开销（实测 `top` CPU ≈ 0.0%；而 25Hz 逐帧改写文本透明度会拉到 ~9%，因为每次 `setAttributedTitle` 都触发菜单栏项约 3.4ms 的重排）。`sysload::breath_period` 沿用 RunCat 的“负载越高越快”思路，用单条 logistic 曲线 `0.335 + 2.465 / (1 + (usage/100 / 0.4748)^3.30)` 映射：0% → 2.8 秒、30% → 2.36 秒（≤30% 轻度负载维持 2.x 秒）、70% → 0.87 秒、80% → 0.71 秒、90% → 0.60 秒、100% → 0.53 秒，全程光滑无分段拐点；每次采样同步动画时长。周期变化小于 0.12 秒时不重建动画，避免采样小幅抖动重置呼吸相位。
- **行下标映射**：菜单行数恒定（表头 1 + 应用槽位 14 + 看板固定行 + 操作行），`build` 与 `update` 用同一份 `Row` 序列，不依赖字符串匹配。
- **配置与国际化**：配置（看板开关、语言、排序偏好）统一走 `NSUserDefaults`，界面默认英文，可在设置中切换简体中文（或 `XMonLang` 写入偏好）；切换语言或看板开关时按最新配置重建菜单，行数变化不影响下标映射。
- **子应用归属父应用**：进程沿父进程链归属到最外层的用户应用；由某应用拉起的辅助进程及其独立子 app（如 WorkBuddy 与 WorkBuddy Computer Use）会合并到父应用统计。
- **后台采集不阻塞主线程**：网络字节在后台线程从 `NetworkStatistics` shim 读取，`ioreg` 电池数据定时刷新并走缓存；注意首次电池读取会在首次采样时同步执行一次（仅启动瞬间）。
- **事件都在主线程**：定时器回调、菜单 action、表头点击均运行在 AppKit 主线程，共享状态用 `thread_local` 无需锁。
- **1 分钟峰值与高负载通知**：峰值是最近 60 秒时间窗内的纯内存滚动样本（不落盘），以一条固定行显示在「整机负载」下方；告警是纯状态机（连续 3 个采样点超限、CPU 80% 迟滞退出、同类 30 分钟冷却），通知经 `src/notify_shim.c` 投递——运行时 dlopen `UserNotifications.framework`，非 `.app` bundle（`cargo run` / `cargo test`）自动降级为不可用，不触发任何弹窗或 ObjC 异常。
- **CI**：GitHub Actions 在 `macos-latest` 上运行 `cargo fmt --check`、`cargo test`、`clippy -D warnings`、`--selftest`、`--dump` 和 release 构建。

## 已知限制

- 仅支持 macOS。
- `storage.rs` 链接的是 legacy `statfs` ABI（非 INODE64 布局），缓冲区按完整 2168 字节分配；若未来系统移除该 ABI 需改用 `statfs$INODE64` 与对应结构体。
- 网络监控依赖私有 `NetworkStatistics.framework`（与 nettop/活动监视器同源）；若未来 macOS 移除或改名其符号，网络列会静默显示 `-`（shim 失败时会输出一行诊断日志）。
- 电池最大容量在 `MaxCapacity <= 100` 时按 Apple Silicon 的百分比口径解析（用 `AppleRawMaxCapacity / DesignCapacity`）；新硬件代际若 ioreg 字段变化需重新核对。
- 高负载通知需要以打包后的 `.app` 运行（`cargo run` 裸二进制下自动禁用）并获得系统通知授权；用户拒绝授权后不再弹窗。
- 1 分钟峰值只覆盖采样时刻（5s/10s 节奏），短于采样间隔的瞬时尖峰可能漏掉。
- 「退出应用」对没有权限发信号或主进程识别失败（显示为无子菜单）的应用不可用。
- 开机自启依赖 macOS 13+ 的 `SMAppService`，且应用必须以已签名的 `.app` 运行（`build.sh` 默认 ad-hoc 签名；`cargo run` 运行时该项自动禁用）。
- 本地 ad-hoc 签名的构建对外分发时，首次打开可能被 Gatekeeper 拦截，需在「系统设置 → 隐私与安全性」放行，或使用 Developer ID 签名并公证。

## License

MIT © coolxtc。按 [MIT License](LICENSE) 条款，任何人都可以自由使用、复制、修改、合并、发布、分发、再许可及商用。
