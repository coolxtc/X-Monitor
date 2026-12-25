// x-monitor：按应用聚合的 macOS 性能监控
// 架构：CFRunLoopTimer 在主线程定时采样（单次 ~10ms）+ 更新菜单栏标题。
// 纯 C API + AppKit FFI，零 Objective-C 类注册（target 类除外），零 GCD，零 crate 依赖。

mod alert;
mod appmeta;
mod autostart;
mod battery;
mod config;
mod i18n;
mod layout;
mod leak;
mod meminfo;
mod menu;
mod netinfo;
mod notify;
mod objc;
mod procinfo;
mod render;
mod sampler;
mod storage;
mod sysload;

use i18n::{tr, Msg};
use objc::{call0, call1, call1ll, class, sel, AutoreleasePool};
use sampler::{Aggregator, Row};
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::raw::c_ulong;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// 自身开销基准（--bench）：getrusage(RUSAGE_SELF) 取进程自身 CPU 时间，
// 不含 WindowServer 等外部进程；配对实验采集 WindowServer 由 scripts/bench.py 完成。
extern "C" {
    fn getrusage(who: i32, rusage: *mut c_void) -> i32;
    fn getpid() -> i32;
}

const RUSAGE_SELF: i32 = 0;

// macOS LP64 下 struct rusage 为 144B；分配 256B 缓冲避免 C 写入越界，
// 只解析开头的 ru_utime / ru_stime 两个 timeval（各 tv_sec + tv_usec，i64）。
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BenchTimeVal {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BenchRusageHead {
    utime: BenchTimeVal,
    stime: BenchTimeVal,
}

fn self_cpu_ns() -> u64 {
    let mut buf = [0u64; 32];
    let ret = unsafe { getrusage(RUSAGE_SELF, buf.as_mut_ptr() as *mut c_void) };
    if ret != 0 {
        return 0;
    }
    // SAFETY: buf 256B ≥ sizeof(struct rusage)，前 32B 为两个 timeval
    let head = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const BenchRusageHead) };
    let tv =
        |t: BenchTimeVal| t.tv_sec.max(0) as u64 * 1_000_000_000 + t.tv_usec.max(0) as u64 * 1_000;
    tv(head.utime) + tv(head.stime)
}

fn self_footprint_bytes() -> u64 {
    let mut info = sampler::RusageInfoV3::default();
    let ret = unsafe {
        sampler::proc_pid_rusage(
            getpid(),
            sampler::RUSAGE_INFO_V3,
            &mut info as *mut _ as *mut c_void,
        )
    };
    if ret == 0 {
        info.ri_phys_footprint
    } else {
        0
    }
}

// 三段互斥计时（sample / menu / status），正常模式仅一次 relaxed 分支
static BENCH_ENABLED: AtomicBool = AtomicBool::new(false);
static BENCH_CTL_PATH: OnceLock<String> = OnceLock::new();
static BENCH_CTL_LAST: AtomicI32 = AtomicI32::new(-1);
static BENCH_APPLIED: AtomicI32 = AtomicI32::new(-1);
static BENCH_CTL_TIMEOUT: AtomicBool = AtomicBool::new(false);
static BENCH_CTL_SEQ: AtomicU64 = AtomicU64::new(0);
static BENCH_SECS: OnceLock<f64> = OnceLock::new();

#[derive(Default)]
struct BenchCounters {
    sample_ns: u64,
    menu_ns: u64,
    status_ns: u64,
    ticks: u64,
    menu_ticks: u64,
    status_ticks: u64,
    max_sample_ns: u64,
    footprint_sum: u64,
    footprint_max: u64,
    footprint_samples: u64,
    seg_prev_wall: Option<Instant>,
    seg_prev_cpu_ns: u64,
    seg_prev_sample_ns: u64,
    seg_prev_menu_ns: u64,
    seg_prev_status_ns: u64,
}

// 每个定时 tick 输出一行增量，供 scripts/bench.py 在同一进程内做 A/B 交替配对。
// flag 为本区间生效的 ctl 状态，breath 为实际下发给圆点图层的状态，供交叉断言。
fn emit_bench_tick(state: &mut AppState) {
    let now = Instant::now();
    let cpu_ns = self_cpu_ns();
    let start = BENCH_START_WALL.get().copied().unwrap_or(now);
    let t_s = now.duration_since(start).as_secs_f64();
    let b = &mut state.bench;
    let (seg_s, seg_cpu_pct) = match b.seg_prev_wall {
        Some(prev) => {
            let wall_ns = now.duration_since(prev).as_nanos().max(1) as f64;
            let cpu = cpu_ns.saturating_sub(b.seg_prev_cpu_ns) as f64;
            (wall_ns / 1e9, cpu / wall_ns * 100.0)
        }
        None => (t_s, 0.0),
    };
    let d = |cur: u64, prev: u64| cur.saturating_sub(prev);
    let sample_ns = d(b.sample_ns, b.seg_prev_sample_ns);
    let menu_ns = d(b.menu_ns, b.seg_prev_menu_ns);
    let status_ns = d(b.status_ns, b.seg_prev_status_ns);
    b.seg_prev_wall = Some(now);
    b.seg_prev_cpu_ns = cpu_ns;
    b.seg_prev_sample_ns = b.sample_ns;
    b.seg_prev_menu_ns = b.menu_ns;
    b.seg_prev_status_ns = b.status_ns;
    println!(
        "BENCH_TICK_JSON {{\"t_s\":{:.6},\"seg_s\":{:.6},\"seg_cpu_core_pct\":{:.6},\"flag\":{},\"breath\":{},\"ctl_timeout\":{},\"sample_ns\":{},\"menu_ns\":{},\"status_ns\":{},\"ticks\":{}}}",
        t_s,
        seg_s,
        seg_cpu_pct,
        BENCH_CTL_LAST.load(Ordering::Relaxed),
        BENCH_APPLIED.load(Ordering::Relaxed),
        BENCH_CTL_TIMEOUT.load(Ordering::Relaxed) as u8,
        sample_ns,
        menu_ns,
        status_ns,
        b.ticks,
    );
}

// 每 tick 末尾读一次控制文件（首行递增序号、次行 0/1），按序号握手等待 Python 写完，
// 再立即按当前 period 调 update_breath，使 c_k 在 t_k 生效并作用于区间 I_{k+1}=(t_k,t_{k+1}]。
// tick() 末尾先 emit（刚结束区间 I_k 的 flag=breath=c_{k-1}），再 apply_bench_ctl，
// 因此行 k+1 打印的 flag 与 I_{k+1} 实际动画状态严格一致。不写 NSUserDefaults。
fn apply_bench_ctl(period: f64) {
    BENCH_CTL_TIMEOUT.store(false, Ordering::Release);
    let Some(path) = BENCH_CTL_PATH.get() else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            let mut lines = text.lines();
            let seq = lines
                .next()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if seq > BENCH_CTL_SEQ.load(Ordering::Acquire) {
                let flag = lines.next().and_then(|s| match s.trim() {
                    "0" => Some(false),
                    "1" => Some(true),
                    _ => None,
                });
                if let Some(flag) = flag {
                    BENCH_CTL_SEQ.store(seq, Ordering::Release);
                    let want = if flag { 1 } else { 0 };
                    if BENCH_CTL_LAST.swap(want, Ordering::AcqRel) != want {
                        config::set_bench_dot_breath(Some(flag));
                        objc::update_breath(period, flag);
                    }
                    // 每次握手都读回真实 CALayer 态，避免重复帧漏记外部改动后的 applied 值
                    BENCH_APPLIED.store(
                        if objc::breath_animation_active() {
                            1
                        } else {
                            0
                        },
                        Ordering::Release,
                    );
                    BENCH_CTL_TIMEOUT.store(false, Ordering::Release);
                    return;
                }
            }
        }
        if Instant::now() >= deadline {
            BENCH_CTL_TIMEOUT.store(true, Ordering::Release);
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn bench_opt<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

type CFRunLoopRef = *mut c_void;
type CFRunLoopTimerRef = *mut c_void;
type CFStringRef = *const c_void;
type CFAbsoluteTime = f64;
type CFTimeInterval = f64;
type TimerCallback = unsafe extern "C" fn(CFRunLoopTimerRef, *mut c_void);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRunLoopGetMain() -> CFRunLoopRef;
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: CFAbsoluteTime,
        interval: CFTimeInterval,
        flags: c_ulong, // SDK: CFOptionFlags = unsigned long（LP64 8B）
        order: isize,
        callout: TimerCallback,
        context: *mut c_void,
    ) -> CFRunLoopTimerRef;
    fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
    fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    fn CFRunLoopTimerSetNextFireDate(timer: CFRunLoopTimerRef, date: CFAbsoluteTime);
    fn CFRunLoopTimerSetTolerance(timer: CFRunLoopTimerRef, tolerance: CFTimeInterval);
    fn CFAbsoluteTimeGetCurrent() -> CFAbsoluteTime;
    fn CFRelease(cf: *const c_void);
    static kCFRunLoopCommonModes: CFStringRef;
    static kCFRunLoopDefaultMode: CFStringRef;
}

// 统一一次性 timer 创建/添加/失败回滚模板；调用方各自维护去重标志与 mode 语义
unsafe fn schedule_once_timer(callback: TimerCallback, mode: CFStringRef) -> bool {
    schedule_after_timer(callback, 0.0, mode)
}

// 带延时的单次 timer：fire_date = 当前 CFAbsoluteTime + delay_secs，
// 沿用 schedule_once_timer 的 CFRelease 回收模式（由各自回调释放）
pub(crate) unsafe fn schedule_after_timer(
    callback: TimerCallback,
    delay_secs: f64,
    mode: CFStringRef,
) -> bool {
    let timer = CFRunLoopTimerCreate(
        std::ptr::null(),
        CFAbsoluteTimeGetCurrent() + delay_secs,
        0.0,
        0,
        0,
        callback,
        std::ptr::null_mut(),
    );
    if timer.is_null() {
        return false;
    }
    let rl = CFRunLoopGetMain();
    CFRunLoopAddTimer(rl, timer, mode);
    // 后台线程排入 timer 后唤醒主线程，避免休眠等待下一次定时采样才处理
    CFRunLoopWakeUp(rl);
    true
}

struct AppState {
    agg: Aggregator,
    menu_builder: menu::MenuBuilder,
    last_snap: Option<sampler::Snapshot>, // 缓存最近一次采样，供点击排序立即重排
    status_item: usize,
    timer: usize,
    last_title: String,    // 当前状态栏文字（未变时跳过 setAttributedTitle）
    last_font_size: f64,   // 与 last_title 对应的字号（文字相同但字号变化也要刷新）
    last_tooltip: String,  // 当前悬停提示（未变时跳过 setToolTip:）
    last_width: f64,       // 当前状态栏项宽度（「仅圆点」模式会收窄）
    idle_ticks: u32,       // 自适应降频：空闲连续计数（5s→10s）
    menu_lang: i18n::Lang, // 当前主菜单文案语言（仅变化时重建主菜单）
    menu_open: bool,       // 菜单是否展开：展开时随每次采样原地更新菜单项，关闭时跳过重建
    submenu_open: u32,     // 展开中的详情/设置子菜单数量：>0 时冻结行序与禁用排序
    frozen_order: Option<Vec<String>>, // 仅在 submenu_open>0 时冻结的应用行序
    menu_has_data: bool,   // 菜单里是否已写入过含 CPU 数据的快照（首轮基线全 0，需补一次刷新）
    alert: alert::AlertState, // 高负载通知状态机（默认关闭，连续超限才通知）
    leak: leak::LeakWatch, // 内存泄漏观察哨（默认关闭，纯内存窗口）
    last_sample_at: Instant, // 上次采样时刻，用于点开菜单时判断是否需要补采
    bench: BenchCounters,  // --bench 三段计时与内存足迹，正常模式零开销
    burst_ticks_left: u8,  // 突发窗口剩余 1s 全量采样拍数
    burst_cooldown_until: Instant, // 突发触发冷却
    last_watch_cpu: f64,   // 上一监听拍的整机 CPU%
    last_firing: bool,     // 上一拍是否已有 Firing 嫌疑
    burst_window: Option<BurstWindow>, // 仅保留最近 1 个突发窗口（不落盘）
}

// 突发窗口内 CPU 峰值归属，窗口结束后 6s 内借 Row::LagVerdict 显示
const BURST_TICKS: u8 = 6;
const BURST_COOLDOWN_SECS: u64 = 60;
const BURST_AFTERMATH_SECS: u64 = 6;

struct BurstWindow {
    started_at: Instant,
    ended_at: Option<Instant>,
    cpu_peak: Option<(String, f64)>,
}

impl BurstWindow {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            ended_at: None,
            cpu_peak: None,
        }
    }

    fn record(&mut self, snap: &sampler::Snapshot) {
        let cmp_f64 = |x: f64, y: f64| x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal);
        if let Some(a) = snap.apps.iter().max_by(|x, y| cmp_f64(x.cpu, y.cpu)) {
            record_peak(&mut self.cpu_peak, a.display_or_name(), a.cpu);
        }
    }

    fn verdict(&self, now: Instant, lang: i18n::Lang) -> Option<(String, String)> {
        let ended = self.ended_at?;
        if now.saturating_duration_since(ended) >= Duration::from_secs(BURST_AFTERMATH_SECS) {
            return None;
        }
        let (name, cpu) = self.cpu_peak.as_ref()?;
        let secs = ended.duration_since(self.started_at).as_secs().max(1);
        let budget = crate::layout::data_end();
        let font = crate::menu::FONT_SIZE;
        // 先填固定数值量出骨架宽度，余额全给应用名并按实测宽度截断，
        // 保证尾部 CPU 峰值括号与进程身份都不丢
        let fit = |template: &str, app: &str| {
            let base = template
                .replace("{s}", &secs.to_string())
                .replace("{cpu}", &format!("{cpu:.0}"));
            let skeleton = base.replace("{app}", "");
            // 留 8pt 余量：AppKit 对长串混排的测量与逐段相加存在约 4pt 累积误差
            let rem = (budget - crate::objc::menu_text_width(&skeleton, font) - 8.0).max(0.0);
            base.replace("{app}", &crate::objc::truncate_menu_text(app, rem, font))
        };
        let text = fit(tr(lang, Msg::BurstVerdict), name);
        let tooltip = tr(lang, Msg::BurstVerdictTooltip).replace("{s}", &secs.to_string());
        Some((text, tooltip))
    }
}

fn record_peak(peak: &mut Option<(String, f64)>, name: &str, value: f64) {
    if value > peak.as_ref().map_or(0.0, |p| p.1) {
        *peak = Some((name.to_string(), value));
    }
}

// 突发触发判定输入（纯函数便于单测）
struct BurstSignal {
    u: f64,
    prev: f64,
    firing: bool,
    last_firing: bool,
    mem_pressure: u64,
    now: Instant,
    cooldown_until: Instant,
    ticks_left: u8,
}

// 突发触发判定：整机 CPU 突增越阈，或新出现 Firing 且系统压力条件成立（CPU ≥35% 或内存压力 ≥2）
fn should_start_burst(s: &BurstSignal) -> bool {
    if s.ticks_left > 0 || s.now < s.cooldown_until {
        return false;
    }
    let pressured = s.firing && (s.u >= 35.0 || s.mem_pressure >= 2);
    (s.u >= 35.0 && s.u - s.prev >= 20.0) || (s.firing && !s.last_firing && pressured)
}

// 监听拍纯判定：卡顿分析关闭时仍返回本拍 CPU% 作为新基线，但不产生突发信号
fn watch_burst_decision(show_lag_analysis: bool, s: &BurstSignal) -> (bool, f64) {
    if !show_lag_analysis {
        return (false, s.u);
    }
    (should_start_burst(s), s.u)
}

// 网络列隐藏时不启动私有框架订阅与后台刷新，避免无展示价值的开销
fn net_collection_enabled(settings: config::Settings) -> bool {
    !config::is_column_hidden(settings, layout::SortKey::Net)
}

// 所有访问都发生在主线程（timer 回调、菜单点击/展开回调、main 初始化）
thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
    // 1s 轻量监听 timer 专用 HostCpu：绝不能复用 Aggregator.host_cpu，
    // 否则会改掉主采样 tick 的 prev，扭曲 sys_cpu
    static WATCH_CPU: RefCell<sysload::HostCpu> = RefCell::new(sysload::HostCpu::new());
}

// 设置变更后的菜单重建是否已排队（主线程与后台回调共享，同一次 runloop 内多次触发只重建一次）
static SETTINGS_REBUILD_SCHEDULED: AtomicBool = AtomicBool::new(false);

// NSMenuDelegate 的 menuWillOpen:/menuDidClose: 可能在 STATE 已被借用、
// 或 AppKit 正在遍历菜单链发送打开通知时被同步调用；回调若直接访问 STATE 或改菜单
// 会触发 RefCell 重入 panic（panic=abort 即闪退）。因此只写原子计数，
// 实际状态更新统一排队到主 runloop 的一次性 timer 中执行。
static MAIN_MENU_PTR: AtomicUsize = AtomicUsize::new(0);
static MENU_OPEN_DIFF: AtomicI32 = AtomicI32::new(0);
static SUBMENU_OPEN_DIFF: AtomicI32 = AtomicI32::new(0);
static MENU_EVENT_SCHEDULED: AtomicBool = AtomicBool::new(false);

pub fn set_main_menu_ptr(ptr: usize) {
    MAIN_MENU_PTR.store(ptr, Ordering::Relaxed);
}

pub fn is_main_menu(menu: usize) -> bool {
    menu != 0 && menu == MAIN_MENU_PTR.load(Ordering::Relaxed)
}

// 仅由 NSMenuDelegate 回调调用：无锁、不访问 STATE、不改 NSMenu
pub fn queue_menu_event(is_main: bool, opening: bool) {
    let delta = if opening { 1 } else { -1 };
    if is_main {
        MENU_OPEN_DIFF.fetch_add(delta, Ordering::Relaxed);
    } else {
        SUBMENU_OPEN_DIFF.fetch_add(delta, Ordering::Relaxed);
    }
    if !MENU_EVENT_SCHEDULED.swap(true, Ordering::AcqRel)
        && !unsafe { schedule_once_timer(apply_menu_events_callback, kCFRunLoopCommonModes) }
    {
        MENU_EVENT_SCHEDULED.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn apply_menu_events_callback(timer: CFRunLoopTimerRef, _info: *mut c_void) {
    MENU_EVENT_SCHEDULED.store(false, Ordering::Release);
    let _pool = AutoreleasePool::new();
    let menu_diff = MENU_OPEN_DIFF.swap(0, Ordering::AcqRel);
    let submenu_diff = SUBMENU_OPEN_DIFF.swap(0, Ordering::AcqRel);
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        // 先处理子菜单事件，再处理主菜单事件：主菜单关闭分支仍会把 submenu_open/frozen_order 清零
        if submenu_diff != 0 {
            let next = (state.submenu_open as i32 + submenu_diff).max(0) as u32;
            if next == 0 {
                state.frozen_order = None;
            } else if state.submenu_open == 0 {
                state.frozen_order = state
                    .last_snap
                    .as_ref()
                    .map(|snap| snap.apps.iter().map(|a| a.name.clone()).collect());
            }
            state.submenu_open = next;
        }
        if menu_diff != 0 {
            state.menu_open = menu_diff > 0;
            if !state.menu_open {
                state.submenu_open = 0;
                state.frozen_order = None;
                netinfo::set_active(false);
                battery::set_active(false);
            } else {
                let settings = config::settings();
                netinfo::set_active(net_collection_enabled(settings));
                battery::set_active(settings.show_battery);
                refresh_on_menu_open(state);
                // 网络速率在展开约 1.2s 后出首帧，提前一次 tick 补齐菜单显示；
                // 突发窗口期间不得覆盖 1s 节奏；网络列隐藏时无需补采
                if net_collection_enabled(settings) && state.burst_ticks_left == 0 {
                    schedule_next_fire(state, 1.2);
                }
            }
        }
    });
    CFRelease(timer as *const c_void);
}

fn warm_snap(snap: &sampler::Snapshot) {
    let bundles: Vec<String> = snap.apps.iter().map(|a| a.icon_path.clone()).collect();
    let cfg = snap.settings;
    appmeta::schedule_warm(&bundles, cfg.lang, cfg.icon_style, cfg.show_app_icons);
}

// 展开主菜单时优先用缓存快照原地更新，避免在菜单 tracking 期间同步跑完整采样；
// 仅当快照缺失或距上次采样超过 15s（睡眠唤醒/长时间无采样）才同步补采一帧，
// 网络/电池等新鲜数据由紧随其后的 1.2s 定时 tick 补齐。
fn refresh_on_menu_open(state: &mut AppState) {
    // 磁盘健康数据低频刷新（5 分钟 TTL），存储面板隐藏时不 fork diskutil
    if config::settings().show_storage {
        crate::storage::refresh_health();
    }
    if state.last_snap.is_none() || state.last_sample_at.elapsed() >= Duration::from_secs(15) {
        tick(state);
    } else {
        let AppState {
            menu_builder,
            last_snap,
            menu_has_data,
            submenu_open,
            ..
        } = state;
        if let Some(snap) = last_snap.as_ref() {
            menu_builder.update(snap, *submenu_open == 0);
            *menu_has_data = snap.has_cpu;
        }
    }
    // 只在菜单刚打开时同步一次外部登录项状态与冷缓存预热
    if let Some(snap) = state.last_snap.as_ref() {
        state.menu_builder.sync_settings(&snap.settings);
        warm_snap(snap);
    }
}

// 执行一轮采样，刷新状态栏标题与菜单（仅展开时），返回整机 CPU%（0..100）用于降频判断
fn tick(state: &mut AppState) -> f64 {
    appmeta::begin_frame();
    let bench = BENCH_ENABLED.load(Ordering::Relaxed);
    let now = Instant::now();
    state.last_sample_at = now;
    // 仅菜单未展开时推进轮播：读菜单时文字不再在余光里翻动；
    // 按可配间隔推进，与 5s/10s 采样周期解耦
    if !state.menu_open {
        let rotate_secs = config::settings().rotate_secs;
        state
            .agg
            .advance_rotation(now, Duration::from_secs(rotate_secs as u64));
    }
    let item = state.status_item as *mut c_void;
    let sample_at = if bench { Some(Instant::now()) } else { None };
    let mut snap = state.agg.sample();
    if let Some(t) = sample_at {
        let ns = t.elapsed().as_nanos() as u64;
        state.bench.sample_ns += ns;
        state.bench.max_sample_ns = state.bench.max_sample_ns.max(ns);
        state.bench.ticks += 1;
    }
    if state.burst_ticks_left > 0 {
        if let Some(bw) = state.burst_window.as_mut() {
            bw.record(&snap);
        }
    }
    // 突发窗口结束后 6s 内借 Row::LagVerdict 显示事后归因，随后恢复实时结论
    snap.verdict_override = state
        .burst_window
        .as_ref()
        .and_then(|bw| bw.verdict(Instant::now(), snap.settings.lang));
    // 仅在详情子菜单展开时冻结行序；无子菜单时按当前排序实时同步
    if state.submenu_open > 0 {
        if let Some(order) = &state.frozen_order {
            sampler::apply_app_order(&mut snap.apps, order);
        }
    }
    let (title, font_size) = snap.title_size();
    let width = snap.status_width();
    let tooltip = snap.tooltip_text();
    let menu_at = if bench { Some(Instant::now()) } else { None };
    if !state.menu_builder.has_menu() {
        let menu = state.menu_builder.build(&snap);
        call1(item, sel("setMenu:"), menu);
        objc::release(menu);
        state.menu_has_data = snap.has_cpu;
        if bench {
            state.bench.menu_ticks += 1;
        }
    } else if state.menu_open || !state.menu_has_data {
        // 菜单关闭时跳过重建：省掉每轮约 40 个富文本标题与子菜单同步；
        // 例外：首轮基线无 CPU 数据（全 0、无序），有数据的首轮补刷新一次
        // 无子菜单展开时允许重建 submenu；已展开详情时只改文本，不触发跟踪中断
        let allow_rebuild = state.submenu_open == 0;
        state.menu_builder.update(&snap, allow_rebuild);
        state.menu_has_data = snap.has_cpu;
        if bench {
            state.bench.menu_ticks += 1;
        }
    }
    if let Some(t) = menu_at {
        state.bench.menu_ns += t.elapsed().as_nanos() as u64;
    }
    let sys_cpu = snap.sys_cpu;
    let has_cpu = snap.has_cpu;
    let settings = snap.settings;
    let mem_state = snap.mem.pressure_state;
    let mem_free = snap.mem.pressure_free;
    // 内存泄漏观察哨（默认关闭）：纯内存滚动窗口，不落盘；直接以 &str 引用快照，不克隆应用名
    let leak_event = if snap.settings.leak_alert && has_cpu {
        let samples: Vec<(&str, u64)> = snap
            .apps
            .iter()
            .map(|a| (a.name.as_str(), a.mem_kb))
            .collect();
        state.leak.observe(now, &samples)
    } else {
        state.leak.reset();
        None
    };
    // 高负载通知（默认关闭）：App CPU / 整机 CPU / 内存压力三通道互相独立；
    // 仅在真正触发时才查找最高应用，关闭时零额外遍历与分配
    let alert_bodies: Vec<(alert::AlertKind, String)> = if settings.alert_enabled {
        let cfg = config::alert_config_from(settings);
        let max_app_cpu = snap.apps.iter().fold(0.0_f64, |m, a| m.max(a.cpu));
        state
            .alert
            .observe_with(
                alert::AlertInput {
                    sys_cpu,
                    max_app_cpu,
                    mem_pressure_state: mem_state,
                },
                has_cpu,
                now,
                cfg,
            )
            .into_iter()
            .map(|f| {
                let body = match f.kind {
                    alert::AlertKind::AppCpu => {
                        let (app, v) = snap
                            .apps
                            .iter()
                            .max_by(|a, b| {
                                a.cpu
                                    .partial_cmp(&b.cpu)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                            .map(|a| (a.display_or_name(), a.cpu))
                            .unwrap_or(("-", 0.0));
                        tr(settings.lang, Msg::AlertAppCpu)
                            .replace("{app}", app)
                            .replace("{t}", &format!("{:.0}", cfg.app_cpu_threshold))
                            .replace("{s}", &settings.alert_for_secs.to_string())
                            .replace("{v}", &format!("{:.1}", v))
                    }
                    alert::AlertKind::Cpu => {
                        let top = top_app_by(&snap, |a| a.cpu, settings.lang);
                        tr(settings.lang, Msg::AlertCpu)
                            .replace("{t}", &format!("{:.0}", cfg.cpu_threshold))
                            .replace("{s}", &settings.alert_for_secs.to_string())
                            .replace("{v}", &format!("{:.1}", sys_cpu))
                            .replace("{app}", &top)
                    }
                    alert::AlertKind::Memory => {
                        let top = top_app_by(&snap, |a| a.mem_kb as f64, settings.lang);
                        tr(settings.lang, Msg::AlertMem)
                            .replace(
                                "{v}",
                                meminfo::level_name(mem_state, mem_free, settings.lang),
                            )
                            .replace("{app}", &top)
                    }
                };
                (f.kind, body)
            })
            .collect()
    } else {
        state.alert.reset();
        Vec::new()
    };
    // 缓存本次采样：点击表头排序时用它立即重排刷新
    state.last_snap = Some(snap);

    let status_at = if bench { Some(Instant::now()) } else { None };
    apply_status(
        state,
        &title,
        font_size,
        width,
        &tooltip,
        sys_cpu,
        settings.dot_breath,
    );
    if let Some(t) = status_at {
        state.bench.status_ns += t.elapsed().as_nanos() as u64;
        state.bench.status_ticks += 1;
        let fp = self_footprint_bytes();
        state.bench.footprint_sum += fp;
        state.bench.footprint_max = state.bench.footprint_max.max(fp);
        state.bench.footprint_samples += 1;
    }

    for (kind, body) in alert_bodies {
        let _ = notify::send(kind.tag(), "X-Monitor", &body);
    }

    // 内存泄漏观察哨：通知在状态栏刷新后统一发出
    if let Some(ev) = leak_event {
        let body = tr(settings.lang, Msg::AlertLeak)
            .replace("{delta}", &sampler::human_mem(ev.delta_kb))
            .replace("{from}", &sampler::human_mem(ev.from_kb))
            .replace("{to}", &sampler::human_mem(ev.to_kb))
            .replace("{app}", &ev.app);
        let _ = notify::send("leak", "X-Monitor", &body);
    }
    // --bench：先输出刚结束区间的 CPU% 与「该区间生效的 flag」，再为下一区间读控制文件
    if bench {
        emit_bench_tick(state);
        apply_bench_ctl(sysload::breath_period(sys_cpu));
    }
    sys_cpu
}

// 设置变更回调（menu.rs settings_action / autostart::set_enabled 异步回调）：
// 延迟到下一轮 runloop 再重建菜单，避免在菜单 tracking 期间同步 setMenu:
// 替换/释放正在被 AppKit 跟踪的旧 NSMenu；同一次 runloop 内多次触发只重建一次
pub fn schedule_settings_rebuild() {
    if SETTINGS_REBUILD_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    // DefaultMode：menu tracking 期间 spin 的不是该 mode，真正延后到 tracking 结束
    if !unsafe { schedule_once_timer(apply_settings_callback, kCFRunLoopDefaultMode) } {
        SETTINGS_REBUILD_SCHEDULED.store(false, Ordering::Release);
    }
}

pub fn on_settings_changed() {
    schedule_settings_rebuild();
}

unsafe extern "C" fn apply_settings_callback(timer: CFRunLoopTimerRef, _info: *mut c_void) {
    SETTINGS_REBUILD_SCHEDULED.store(false, Ordering::Release);
    let _pool = AutoreleasePool::new();
    apply_settings();
    // interval=0 触发后自动失效，这里释放 CFRunLoopTimerCreate 返回的 +1 引用
    CFRelease(timer as *const c_void);
}

// 用当前快照按新配置重建菜单并刷新标题（确认在菜单 tracking 之外执行）
fn apply_settings() {
    appmeta::begin_frame();
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        let settings = config::settings();
        // 告警改配时清空各通道 pending（保留冷却），旧配置取自最近一次采样的快照
        if let Some(old_snap) = state.last_snap.as_ref() {
            state.alert.on_config_changed(
                config::alert_config_from(old_snap.settings),
                config::alert_config_from(settings),
            );
        }
        // 卡顿分析开关双向切换时清空 suspect_tracks，消除旧 EMA/告警状态
        if state
            .last_snap
            .as_ref()
            .is_some_and(|s| s.settings.show_lag_analysis != settings.show_lag_analysis)
        {
            state.agg.clear_suspect_tracks();
        }
        // 菜单保持展开时切换「显示电池」或隐藏列也要立即同步采集状态
        battery::set_active(state.menu_open && settings.show_battery);
        netinfo::set_active(state.menu_open && net_collection_enabled(settings));
        let snap = match state.last_snap.as_mut() {
            Some(s) => s,
            None => return,
        };
        // 按新设置原地重算显示名/看板开关字段，避免切语言后残留旧文案
        snap.relocalize(settings);
        snap.batt = if settings.show_battery {
            battery::read()
        } else {
            Default::default()
        };
        snap.storage = if settings.show_storage {
            crate::storage::read()
        } else {
            Default::default()
        };
        if settings.show_storage {
            crate::storage::refresh_health();
        }
        if state.submenu_open > 0 {
            if let Some(order) = &state.frozen_order {
                sampler::apply_app_order(&mut snap.apps, order);
            }
        }
        let (title, font_size) = snap.title_size();
        let width = snap.status_width();
        let tooltip = snap.tooltip_text();
        let has_cpu = snap.has_cpu;
        let bundles: Vec<String> = snap.apps.iter().map(|a| a.icon_path.clone()).collect();
        let menu = state.menu_builder.build(snap);
        let item = state.status_item as *mut c_void;
        call1(item, sel("setMenu:"), menu);
        objc::release(menu);
        let sys_cpu = snap.sys_cpu;
        apply_status(
            state,
            &title,
            font_size,
            width,
            &tooltip,
            sys_cpu,
            settings.dot_breath,
        );
        state.menu_has_data = has_cpu;
        // 设置变更后短延迟补采一帧，让新增/切换的数据源（合计、卡顿、语言等）尽快对齐；
        // 突发窗口期间不得覆盖 1s 节奏
        if state.burst_ticks_left == 0 {
            schedule_next_fire(state, 1.0);
        }
        if state.menu_lang != settings.lang {
            state.menu_lang = settings.lang;
            objc::setup_main_menu(tr(settings.lang, Msg::QuitSelf));
        }
        appmeta::schedule_warm(
            &bundles,
            settings.lang,
            settings.icon_style,
            settings.show_app_icons,
        );
    });
}

// 按指定指标取最高应用名；系统/后台更高时单独标注，供点名通知使用
fn top_app_by(
    snap: &sampler::Snapshot,
    metric: impl Fn(&sampler::AppStat) -> f64,
    lang: i18n::Lang,
) -> String {
    let top = snap
        .apps
        .iter()
        .max_by(|a, b| {
            metric(a)
                .partial_cmp(&metric(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|a| (a.display_or_name(), metric(a)));
    let sys = snap.system.as_ref().map(metric).unwrap_or(0.0);
    match top {
        Some((name, v)) if v >= sys && v > 0.0 => name.to_string(),
        _ if sys > 0.0 => tr(lang, Msg::SystemBackground).to_string(),
        _ => "-".to_string(),
    }
}

// 纯文本进程详情：应用汇总行 + 主进程 PID/路径 + Top3 子进程的 PID/内存
// 路径按需获取，拆出纯函数便于单测不依赖系统进程表
fn app_details_with_path(app: &sampler::AppStat, main_path: &str) -> String {
    let mut out = format!(
        "{}  CPU {:.1}%  Mem {}  Proc {}p  Net {}  Disk {}",
        app.display_or_name(),
        app.cpu,
        sampler::human_mem(app.mem_kb),
        app.count,
        sampler::rate_cell(app.net_rate()),
        sampler::rate_cell(app.disk_rate()),
    );
    if app.main_pid > 1 {
        out.push_str(&format!("  PID {}", app.main_pid));
        if !main_path.is_empty() {
            out.push_str(&format!("\n  {}", main_path));
        }
    }
    for (cpu, mem_kb, pid, comm) in &app.tops {
        out.push_str(&format!(
            "\n  {}  PID {}  {:.1}%  {}",
            comm,
            pid,
            cpu,
            sampler::human_mem(*mem_kb)
        ));
    }
    out
}

fn app_details(app: &sampler::AppStat) -> String {
    let path = if app.main_pid > 1 {
        Aggregator::get_path(app.main_pid)
    } else {
        String::new()
    };
    app_details_with_path(app, &path)
}

// 应用子菜单「复制进程详情」：按应用名从最近一次快照取数据写入剪贴板
pub fn copy_app_details(name: &str) {
    let _pool = AutoreleasePool::new();
    STATE.with(|cell| {
        let guard = cell.borrow();
        let Some(state) = guard.as_ref() else {
            return;
        };
        let Some(snap) = state.last_snap.as_ref() else {
            return;
        };
        let Some(app) = snap.apps.iter().find(|a| a.name == name) else {
            return;
        };
        objc::set_clipboard(&app_details(app));
    });
}

// 退出/强制退出前核对 PID 与期望应用名：以最近一次快照为准，避免 PID 复用或行错配误杀
pub(crate) fn verify_quit_target(pid: i32, expected_name: &str) -> bool {
    if pid <= 1 || expected_name.is_empty() {
        return false;
    }
    STATE.with(|cell| {
        let guard = cell.borrow();
        let Some(state) = guard.as_ref() else {
            return false;
        };
        let Some(snap) = state.last_snap.as_ref() else {
            return false;
        };
        snap.apps
            .iter()
            .any(|app| app.name == expected_name && app.main_pid == pid)
    })
}

// 实时路径核对：用可执行文件路径所属 .app bundle 名验证目标身份，避免 PID 复用误杀
fn quit_path_matches(path: &str, expected_name: &str) -> bool {
    if path.is_empty() || expected_name.is_empty() {
        return false;
    }
    Aggregator::bundle_from_path(path)
        .is_some_and(|bundle| crate::appmeta::bundle_stem(bundle) == expected_name)
}

// 缓存快照 + 实时路径双重核对，供发信号前使用
fn verify_quit_target_live(pid: i32, expected_name: &str) -> bool {
    verify_quit_target(pid, expected_name)
        && quit_path_matches(&crate::procinfo::read_path(pid), expected_name)
}

struct QuitRequest {
    id: u64,
    pid: i32,
    expected_name: String,
    sig: i32,
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

// CFRunLoopTimerCreate 的 context 参数类型是 CFRunLoopTimerContext*，不是任意 void*；
// 待发信号请求放在队列里，由单个 timer 依次驱动，timer context 保持 NULL。
static PENDING_QUITS: Mutex<Vec<QuitRequest>> = Mutex::new(Vec::new());
static QUIT_TIMER_SCHEDULED: AtomicBool = AtomicBool::new(false);
static NEXT_QUIT_ID: AtomicU64 = AtomicU64::new(1);

// 队列非空且尚无 timer 排队时创建一个一次性 timer；返回是否已有/成功排到 timer
fn schedule_quit_timer() -> bool {
    if QUIT_TIMER_SCHEDULED.swap(true, Ordering::AcqRel) {
        return true;
    }
    // DefaultMode：menu tracking 期间 spin 的不是该 mode，菜单关闭后立即触发
    if unsafe { schedule_once_timer(quit_callback, kCFRunLoopDefaultMode) } {
        true
    } else {
        QUIT_TIMER_SCHEDULED.store(false, Ordering::Release);
        false
    }
}

// 退出/强制退出：先核对身份并入队，再延迟到菜单 tracking 结束后按序发信号。
pub fn schedule_quit(pid: i32, expected_name: String, sig: i32) {
    if !verify_quit_target_live(pid, &expected_name) {
        return;
    }
    let id = NEXT_QUIT_ID.fetch_add(1, Ordering::Relaxed);
    PENDING_QUITS.lock().unwrap().push(QuitRequest {
        id,
        pid,
        expected_name,
        sig,
    });
    if !schedule_quit_timer() {
        // 创建失败：按 id 精确回滚刚入队的请求，避免误删其他线程入队的项
        PENDING_QUITS.lock().unwrap().retain(|r| r.id != id);
    }
}

unsafe extern "C" fn quit_callback(timer: CFRunLoopTimerRef, _info: *mut c_void) {
    let req = {
        let mut pending = PENDING_QUITS.lock().unwrap();
        QUIT_TIMER_SCHEDULED.store(false, Ordering::Release);
        if pending.is_empty() {
            None
        } else {
            Some(pending.remove(0))
        }
    };
    // 菜单关闭到 timer 触发之间可能 PID 复用，发信号前再核对一次
    if let Some(req) = req {
        if verify_quit_target_live(req.pid, &req.expected_name) {
            kill(req.pid, req.sig);
        }
    }
    CFRelease(timer as *const c_void);
    // 队列仍有请求时续排下一个 timer，保证所有请求最终被按序消费
    if !PENDING_QUITS.lock().unwrap().is_empty() {
        schedule_quit_timer();
    }
}

// 自适应降频：整机 CPU%（0..100，host_statistics 口径）连续 3 次低于 5% → 10s 采样
const IDLE_CPU_THRESHOLD: f64 = 5.0;
const IDLE_CONFIRM_TICKS: u32 = 3;
const ACTIVE_INTERVAL: f64 = 5.0;
const IDLE_INTERVAL_SECS: f64 = 10.0;

fn next_idle_ticks(idle_ticks: u32, sys_cpu: f64) -> u32 {
    if sys_cpu < IDLE_CPU_THRESHOLD {
        (idle_ticks + 1).min(IDLE_CONFIRM_TICKS)
    } else {
        0
    }
}

fn idle_interval_secs(idle_ticks: u32) -> f64 {
    if idle_ticks >= IDLE_CONFIRM_TICKS {
        IDLE_INTERVAL_SECS
    } else {
        ACTIVE_INTERVAL
    }
}

// 突发窗口结束后 6s 内需至少有一拍重算 verdict_override 以恢复实时主嫌疑人；
// 若此时已进入 10s 空闲档，把下次触发钳到事后结论剩余时长
fn next_burst_interval(interval: f64, ended_at: Option<Instant>, now: Instant) -> f64 {
    let Some(ended) = ended_at else {
        return interval;
    };
    let rem = (ended + Duration::from_secs(BURST_AFTERMATH_SECS))
        .saturating_duration_since(now)
        .as_secs_f64();
    if rem > 0.0 {
        interval.min(rem)
    } else {
        interval
    }
}

fn schedule_next_fire(state: &AppState, interval: f64) {
    // --bench 固定 5s 节奏，任何补采/突发路径都不得改下次触发时间
    if BENCH_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if state.timer != 0 {
        unsafe {
            CFRunLoopTimerSetNextFireDate(
                state.timer as CFRunLoopTimerRef,
                CFAbsoluteTimeGetCurrent() + interval,
            );
        }
    }
}

// 点击表头后：用当前缓存数据立即重排并刷新菜单，不等下次采样
pub fn refresh_after_sort() {
    let _pool = AutoreleasePool::new();
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        // 详情子菜单展开时不允许排序，待关闭后由下一轮采样按最新偏好恢复行序
        if state.submenu_open > 0 {
            return;
        }
        let snap = match state.last_snap.as_mut() {
            Some(s) => s,
            None => return,
        };
        snap.resort();
        state.menu_builder.update(snap, state.submenu_open == 0);
    });
}

unsafe extern "C" fn timer_callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    // 每轮 UI 构建包一层 autorelease 池，避免 autoreleased 对象堆积
    let _pool = AutoreleasePool::new();
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        if state.status_item == 0 {
            return;
        }
        let sys_cpu = tick(state);

        // 自适应降频：整机 CPU%（0..100）连续 3 次 <5% → 10s；有负载 → 5s
        // --bench 固定 5s 节奏且完全禁用突发升级，避免配对区间长度与状态错位
        state.idle_ticks = next_idle_ticks(state.idle_ticks, sys_cpu);
        let now = Instant::now();
        let interval = if BENCH_ENABLED.load(Ordering::Relaxed) {
            ACTIVE_INTERVAL
        } else {
            let base = if state.burst_ticks_left > 0 {
                state.burst_ticks_left -= 1;
                if state.burst_ticks_left == 0 {
                    if let Some(bw) = state.burst_window.as_mut() {
                        bw.ended_at = Some(now);
                    }
                }
                1.0
            } else {
                idle_interval_secs(state.idle_ticks)
            };
            let ended_at = state.burst_window.as_ref().and_then(|bw| bw.ended_at);
            next_burst_interval(base, ended_at, now)
        };
        schedule_next_fire(state, interval);
    });
}

// 1s 轻量监听 timer：仅一次 host_statistics(HOST_CPU_LOAD_INFO) 差分（微秒级），
// 不碰进程表/NSMenu；使用独立 HostCpu，绝不改主采样 sys_cpu
unsafe extern "C" fn watch_callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    // --bench 与 1s 突发窗口互斥：配对实验要求恒定 5s 区间，不受尖峰干扰
    if BENCH_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        if state.status_item == 0 {
            return;
        }
        let u = WATCH_CPU.with(|c| c.borrow_mut().usage());
        let prev = state.last_watch_cpu;
        let now = Instant::now();
        let firing = state
            .last_snap
            .as_ref()
            .is_some_and(|s| !s.suspects.is_empty());
        let mem_pressure = state.last_snap.as_ref().map_or(0, |s| s.mem.pressure_state);
        let show_lag = config::settings().show_lag_analysis;
        let (spike, last_watch_cpu) = watch_burst_decision(
            show_lag,
            &BurstSignal {
                u,
                prev,
                firing,
                last_firing: state.last_firing,
                mem_pressure,
                now,
                cooldown_until: state.burst_cooldown_until,
                ticks_left: state.burst_ticks_left,
            },
        );
        state.last_watch_cpu = last_watch_cpu;
        // 关闭卡顿分析期间只维持上一拍 CPU 基线，不触发 burst / 不重排采样 timer
        if !show_lag {
            return;
        }
        state.last_firing = firing;
        if spike {
            state.burst_ticks_left = BURST_TICKS;
            state.burst_cooldown_until = now + Duration::from_secs(BURST_COOLDOWN_SECS);
            state.burst_window = Some(BurstWindow::new());
            schedule_next_fire(state, 1.0);
        }
    });
}

// 刷新状态栏：宽度/文字/悬停提示各自未变时跳过对应调用（菜单栏项一次重排约 3.4ms，
// 避免高频调用）；圆点呼吸由独立的 CALayer + Core Animation 动画驱动，这里只同步周期与颜色。
fn apply_status(
    state: &mut AppState,
    title: &str,
    font_size: f64,
    width: f64,
    tooltip: &str,
    sys_cpu: f64,
    dot_breath: bool,
) {
    objc::refresh_dot_color();
    objc::update_breath(sysload::breath_period(sys_cpu), dot_breath);
    let item = state.status_item as *mut c_void;
    if (state.last_width - width).abs() > f64::EPSILON {
        objc::set_status_item_length(item, width);
        state.last_width = width;
    }
    let button = call0(item, sel("button"));
    if button.is_null() {
        return;
    }
    if state.last_title != title || (state.last_font_size - font_size).abs() >= f64::EPSILON {
        objc::set_status_text(button, title, font_size, layout::STATUS_METRICS);
        state.last_title.clear();
        state.last_title.push_str(title);
        state.last_font_size = font_size;
    }
    if state.last_tooltip != tooltip {
        objc::set_tooltip(button, tooltip);
        state.last_tooltip.clear();
        state.last_tooltip.push_str(tooltip);
    }
}

static BENCH_START_CPU: AtomicU64 = AtomicU64::new(0);
static BENCH_START_WALL: OnceLock<Instant> = OnceLock::new();

fn print_bench_summary(b: Option<&BenchCounters>, start_cpu_ns: u64, start_wall: Instant) -> ! {
    let wall_ns = start_wall.elapsed().as_nanos().max(1);
    let wall_s = wall_ns as f64 / 1e9;
    let cpu_ns = self_cpu_ns().saturating_sub(start_cpu_ns) as f64;
    let core_pct = cpu_ns / wall_ns as f64 * 100.0;
    let ncores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1) as f64;
    let machine_pct = core_pct / ncores;
    let empty = BenchCounters::default();
    let b = b.unwrap_or(&empty);
    let accounted_ns = b.sample_ns + b.menu_ns + b.status_ns;
    let fp_avg_mb = if b.footprint_samples > 0 {
        b.footprint_sum as f64 / b.footprint_samples as f64 / 1024.0 / 1024.0
    } else {
        0.0
    };
    let fp_max_mb = b.footprint_max as f64 / 1024.0 / 1024.0;
    eprintln!(
        "[bench] wall={:.3}s core={:.3}% machine={:.3}% ticks={} sample={:.3}ms menu={:.3}ms status={:.3}ms accounted={:.1}% footprint={:.1}/{:.1}MB",
        wall_s,
        core_pct,
        machine_pct,
        b.ticks,
        b.sample_ns as f64 / 1e6,
        b.menu_ns as f64 / 1e6,
        b.status_ns as f64 / 1e6,
        accounted_ns as f64 / wall_ns as f64 * 100.0,
        fp_avg_mb,
        fp_max_mb,
    );
    println!(
        "BENCH_JSON {{\"wall_s\":{:.6},\"cpu_core_pct\":{:.6},\"cpu_machine_pct\":{:.6},\"sample_ns\":{},\"menu_ns\":{},\"status_ns\":{},\"ticks\":{},\"menu_ticks\":{},\"status_ticks\":{},\"max_sample_ns\":{},\"footprint_avg_mb\":{:.3},\"footprint_max_mb\":{:.3},\"ctl_last\":{}}}",
        wall_s,
        core_pct,
        machine_pct,
        b.sample_ns,
        b.menu_ns,
        b.status_ns,
        b.ticks,
        b.menu_ticks,
        b.status_ticks,
        b.max_sample_ns,
        fp_avg_mb,
        fp_max_mb,
        BENCH_CTL_LAST.load(Ordering::Relaxed),
    );
    std::process::exit(0);
}

unsafe extern "C" fn bench_exit_callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    let start_wall = BENCH_START_WALL.get().copied().unwrap_or_else(Instant::now);
    let start_cpu = BENCH_START_CPU.load(Ordering::Relaxed);
    STATE.with(|cell| {
        let guard = cell.borrow();
        print_bench_summary(guard.as_ref().map(|s| &s.bench), start_cpu, start_wall);
    });
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(secs) = bench_opt(&args, "--bench")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| *v > 0.0)
    {
        BENCH_SECS.set(secs).ok();
        BENCH_ENABLED.store(true, Ordering::Release);
    }
    if let Some(path) = bench_opt(&args, "--bench-ctl") {
        BENCH_CTL_PATH.set(path.to_string()).ok();
    }
    BENCH_START_CPU.store(self_cpu_ns(), Ordering::Relaxed);
    let _ = BENCH_START_WALL.set(Instant::now());
    unsafe {
        // Rust 二进制链接 framework 不会注册 ObjC 类，需 dlopen 触发加载
        objc::dlopen_framework("/System/Library/Frameworks/AppKit.framework/AppKit");

        // dump 模式：打印菜单文本行，验证对齐
        if std::env::args().any(|a| a == "--dump") {
            let mut agg = sampler::Aggregator::new();
            let _ = agg.sample();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let snap = agg.sample();
            for row in render::render_rows(&snap) {
                match row {
                    Row::Sep => println!("----"),
                    other => println!("{}", other.text()),
                }
            }
            return;
        }

        // 通知自测：裸二进制（未打包 .app）自动降级为 available=false，不触发授权弹窗
        if std::env::args().any(|a| a == "--notify-test") {
            let _pool = AutoreleasePool::new();
            eprintln!("[notify-test] available={}", notify::available());
            eprintln!("[notify-test] request_auth={}", notify::request_auth());
            std::thread::sleep(std::time::Duration::from_millis(800));
            let ok = notify::send(
                "test",
                "X-Monitor",
                "X-Monitor test notification / 测试通知",
            );
            eprintln!("[notify-test] send={}", ok);
            std::thread::sleep(std::time::Duration::from_millis(500));
            return;
        }

        // 自检模式：验证 target-action 链路 + 菜单构建（含子菜单）
        if std::env::args().any(|a| a == "--selftest") {
            let _pool = AutoreleasePool::new();
            let mut mb = menu::MenuBuilder::new();
            eprintln!("[selftest] target 响应 quitApp:: {}", mb.selftest());
            let cfg = config::settings();
            eprintln!(
                "[selftest] 配置: 显示电池={} 显示存储={} 语言={:?} 状态栏={:?} 高负载通知={}",
                cfg.show_battery, cfg.show_storage, cfg.lang, cfg.status_mode, cfg.alert_enabled
            );
            eprintln!("[selftest] 通知可用={}", notify::available());
            eprintln!("[selftest] 开机自启可用={}", autostart::available());
            let mut agg = sampler::Aggregator::new();
            let snap = agg.sample();
            eprintln!(
                "[selftest] 采样 {} 应用 / {} 进程",
                snap.apps.len(),
                snap.total_procs
            );
            let menu = mb.build(&snap);
            let count = objc::call_i64_msg(menu, sel("numberOfItems"));
            eprintln!("[selftest] 菜单项数量: {}", count);
            mb.update(&snap, true);
            eprintln!("[selftest] 菜单更新完成");
            objc::release(menu);
            eprintln!("[selftest] 菜单构建完成（无崩溃 = 子菜单/noop/quit 链路正常）");
            return;
        }

        let app = call0(class("NSApplication"), sel("sharedApplication"));
        call1ll(app, sel("setActivationPolicy:"), 1);
        objc::setup_main_menu(tr(config::settings().lang, Msg::QuitSelf));
        // 登录项状态探测走后台 XPC，启动即预热缓存，避免首次打开菜单时阻塞主线程
        autostart::refresh_async();
        // 通知提醒默认关闭；已开启时启动即确认授权（幂等，不重复弹窗）
        if config::settings().alert_enabled || config::leak_alert_enabled() {
            let _ = notify::request_auth();
        }

        let bar = call0(class("NSStatusBar"), sel("systemStatusBar"));
        // 固定宽度：轮播不同应用名时状态栏项宽度不变，避免其他图标左右跳动
        let item = objc::call1f(bar, sel("statusItemWithLength:"), layout::STATUS_WIDTH);
        let button = call0(item, sel("button"));
        objc::setup_status_dot(button);
        objc::set_status_text(
            button,
            "▚ …",
            layout::STATUS_FONT_SIZE_MAX,
            layout::STATUS_METRICS,
        );

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                agg: Aggregator::new(),
                menu_builder: menu::MenuBuilder::new(),
                last_snap: None,
                status_item: item as usize,
                timer: 0,
                last_title: String::new(),
                last_font_size: 0.0,
                last_tooltip: String::new(),
                last_width: 0.0,
                idle_ticks: 0,
                menu_lang: config::settings().lang,
                menu_open: false,
                submenu_open: 0,
                frozen_order: None,
                menu_has_data: false,
                alert: alert::AlertState::new(),
                leak: leak::LeakWatch::new(),
                last_sample_at: Instant::now(),
                bench: BenchCounters::default(),
                burst_ticks_left: 0,
                burst_cooldown_until: Instant::now(),
                last_watch_cpu: 0.0,
                last_firing: false,
                burst_window: None,
            });
        });

        let timer = CFRunLoopTimerCreate(
            std::ptr::null(),
            CFAbsoluteTimeGetCurrent() + 1.0,
            5.0,
            0,
            0,
            timer_callback,
            std::ptr::null_mut(),
        );
        // CommonModes：菜单展开（tracking 模式）时 timer 仍触发
        STATE.with(|cell| {
            if let Some(s) = cell.borrow_mut().as_mut() {
                s.timer = timer as usize;
            }
        });
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        // 0.5s 容差允许系统合并唤醒；CPU 差分使用真实 dt，读数不受影响
        CFRunLoopTimerSetTolerance(timer, 0.5);

        // 1s 轻量监听 timer：CommonModes，tolerance 0.2s，仅 host_statistics 差分
        // --bench 模式不创建，避免突发升级打乱恒定 5s 配对区间
        // 关闭卡顿分析时仍每秒唤醒一次、回调立即 return，成本可忽略
        if !BENCH_ENABLED.load(Ordering::Relaxed) {
            let watch = CFRunLoopTimerCreate(
                std::ptr::null(),
                CFAbsoluteTimeGetCurrent() + 1.0,
                1.0,
                0,
                0,
                watch_callback,
                std::ptr::null_mut(),
            );
            if !watch.is_null() {
                CFRunLoopAddTimer(CFRunLoopGetMain(), watch, kCFRunLoopCommonModes);
                CFRunLoopTimerSetTolerance(watch, 0.2);
            }
        }

        // --bench：到点打印汇总并退出，走与正常运行完全相同的 AppKit + CFRunLoopTimer 路径
        if let Some(&secs) = BENCH_SECS.get() {
            let exit_timer = CFRunLoopTimerCreate(
                std::ptr::null(),
                CFAbsoluteTimeGetCurrent() + secs,
                0.0,
                0,
                0,
                bench_exit_callback,
                std::ptr::null_mut(),
            );
            if !exit_timer.is_null() {
                CFRunLoopAddTimer(CFRunLoopGetMain(), exit_timer, kCFRunLoopCommonModes);
            }
        }

        // 启动即做一次基线采样并建好菜单（避免启动后数秒只显示「采集中…」），
        // 定时器在 +1s 做第二次差分得到真实 CPU 后回到 5s 节奏。
        // --bench 先读一次初始控制文件，使首个区间就处于明确的 A/B 状态
        if BENCH_ENABLED.load(Ordering::Relaxed) {
            apply_bench_ctl(sysload::breath_period(0.0));
        }
        STATE.with(|cell| {
            if let Some(s) = cell.borrow_mut().as_mut() {
                if s.status_item != 0 {
                    tick(s);
                    if let Some(snap) = s.last_snap.as_ref() {
                        warm_snap(snap);
                    }
                }
            }
        });

        call0(app, sel("run"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_details_formats_summary_tops_and_pid() {
        let app = sampler::AppStat {
            name: "Chrome".to_string(),
            display_name: "Chrome".to_string(),
            icon_path: String::new(),
            cpu: 12.34,
            mem_kb: 1024 * 1024 * 2,
            count: 5,
            main_pid: 4321,
            tops: vec![(50.0, 100 * 1024, 9876, "Chrome Helper".to_string())],
            io_rate: 0.0,
            net_rate: 2048.0,
            pageins_delta: 0,
            csw_delta: 0,
            threadnum_delta: 0,
            numrunning: 0,
            throttled_procs: 0,
        };
        let text = app_details_with_path(
            &app,
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        );
        assert!(text.starts_with("Chrome  CPU 12.3%  Mem 2.00G  Proc 5p  Net 2K  Disk -  PID 4321"));
        assert!(text.contains("\n  /Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        assert_eq!(
            text.lines().last(),
            Some("  Chrome Helper  PID 9876  50.0%  100M")
        );
        // 无主进程（main_pid=0）时不写 PID 行
        let no_pid = sampler::AppStat {
            main_pid: 0,
            tops: vec![],
            ..app
        };
        assert!(!app_details_with_path(&no_pid, "").contains("PID"));
    }

    #[test]
    fn idle_threshold_uses_machine_cpu_percent() {
        // 整机 0..100 口径：<5% 计空闲，达到 5% 立即清零
        assert_eq!(next_idle_ticks(0, 4.9), 1);
        assert_eq!(next_idle_ticks(2, 0.0), 3);
        assert_eq!(next_idle_ticks(3, 4.9), 3);
        assert_eq!(next_idle_ticks(3, 5.0), 0);
        assert_eq!(next_idle_ticks(2, 55.3), 0);
        assert_eq!(idle_interval_secs(0), 5.0);
        assert_eq!(idle_interval_secs(2), 5.0);
        assert_eq!(idle_interval_secs(3), 10.0);
    }

    #[test]
    fn aftermath_deadline_clamps_next_burst_interval() {
        let now = Instant::now();
        // 无事后窗口或事后 6s 已过：按原排程，不缩短
        assert_eq!(next_burst_interval(10.0, None, now), 10.0);
        assert_eq!(
            next_burst_interval(10.0, Some(now - Duration::from_secs(10)), now),
            10.0
        );
        assert_eq!(
            next_burst_interval(5.0, Some(now - Duration::from_secs(7)), now),
            5.0
        );
        // 结束当拍进入空闲档 10s：钳到剩余 6s，保证 6s 到期拍清除 verdict_override
        assert_eq!(
            next_burst_interval(10.0, Some(now), now),
            BURST_AFTERMATH_SECS as f64
        );
        // 已过 4s、当前 5s 档：钳到剩余 2s
        assert_eq!(
            next_burst_interval(5.0, Some(now - Duration::from_secs(4)), now),
            2.0
        );
        // 原间隔已短于剩余时长：保持原间隔
        assert_eq!(next_burst_interval(1.0, Some(now), now), 1.0);
    }

    #[test]
    fn quit_path_matches_bundle_and_helper_but_rejects_other_app() {
        assert!(quit_path_matches(
            "/Applications/Safari.app/Contents/MacOS/Safari",
            "Safari"
        ));
        assert!(quit_path_matches(
            "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)",
            "Google Chrome"
        ));
        assert!(!quit_path_matches(
            "/Applications/Safari.app/Contents/MacOS/Safari",
            "Chrome"
        ));
        assert!(!quit_path_matches("", "Safari"));
        assert!(!quit_path_matches("/usr/sbin/syslogd", "syslogd"));
    }

    #[test]
    fn burst_triggers_on_cpu_jump_or_new_firing_with_cooldown() {
        let now = Instant::now();
        let cd = now - Duration::from_secs(1);
        let sig = |u, prev, firing, last_firing, mem, cooldown: Instant, ticks| BurstSignal {
            u,
            prev,
            firing,
            last_firing,
            mem_pressure: mem,
            now,
            cooldown_until: cooldown,
            ticks_left: ticks,
        };
        assert!(should_start_burst(&sig(40.0, 10.0, false, false, 0, cd, 0)));
        assert!(!should_start_burst(&sig(
            34.9, 10.0, false, false, 0, cd, 0
        )));
        assert!(!should_start_burst(&sig(
            40.0, 25.0, false, false, 0, cd, 0
        )));
        assert!(should_start_burst(&sig(20.0, 15.0, true, false, 2, cd, 0)));
        // mem_pressure 阈值为 >=2：1 不触发，4（Critical）触发
        assert!(!should_start_burst(&sig(20.0, 15.0, true, false, 1, cd, 0)));
        assert!(should_start_burst(&sig(20.0, 15.0, true, false, 4, cd, 0)));
        // 新 Firing 且 u≥35（即便 CPU 增幅不足 20pp）也触发
        assert!(should_start_burst(&sig(40.0, 35.0, true, false, 0, cd, 0)));
        assert!(!should_start_burst(&sig(20.0, 15.0, true, true, 2, cd, 0)));
        assert!(!should_start_burst(&sig(
            40.0, 10.0, false, false, 0, cd, 3
        )));
        assert!(!should_start_burst(&sig(
            40.0,
            10.0,
            false,
            false,
            0,
            now + Duration::from_secs(10),
            0
        )));
    }

    #[test]
    fn watch_baseline_updates_while_lag_analysis_disabled() {
        let now = Instant::now();
        let cd = now - Duration::from_secs(1);
        let sig = |u, prev, firing, last_firing, mem| BurstSignal {
            u,
            prev,
            firing,
            last_firing,
            mem_pressure: mem,
            now,
            cooldown_until: cd,
            ticks_left: 0,
        };
        // 关闭期间即使 CPU 突增也不触发 burst，但逐拍推进基线
        let (spike, baseline) = watch_burst_decision(false, &sig(80.0, 10.0, true, false, 4));
        assert!(!spike);
        assert_eq!(baseline, 80.0);
        // 重开首拍以关闭期间的最后一拍为 prev，不会看到累计 10→80 的差值
        let (spike, baseline) = watch_burst_decision(true, &sig(40.0, 80.0, false, false, 0));
        assert!(!spike);
        assert_eq!(baseline, 40.0);
        // 开启状态下正常触发并返回本拍基线
        let (spike, baseline) = watch_burst_decision(true, &sig(80.0, 10.0, false, false, 0));
        assert!(spike);
        assert_eq!(baseline, 80.0);
    }

    #[test]
    fn burst_window_verdict_shows_peak_and_expires() {
        let now = Instant::now();
        let mut peak = None;
        record_peak(&mut peak, "Chrome", 95.3);
        record_peak(&mut peak, "Safari", 10.0);
        assert_eq!(
            peak.as_ref().map(|p| (p.0.as_str(), p.1)),
            Some(("Chrome", 95.3))
        );

        let bw = BurstWindow {
            started_at: now,
            ended_at: Some(now + Duration::from_secs(6)),
            cpu_peak: Some(("Chrome".to_string(), 95.3)),
        };
        // verdict 以 {:.0} 格式化 CPU 峰值：95.3% → CPU 95%
        assert_eq!(
            bw.verdict(now + Duration::from_secs(6), i18n::Lang::Zh)
                .unwrap()
                .0,
            "刚才 6 秒峰值：Chrome（CPU 95%）"
        );
        assert_eq!(
            bw.verdict(now + Duration::from_secs(6), i18n::Lang::En)
                .unwrap()
                .0,
            "Peak in last 6s: Chrome (CPU 95%)"
        );
        assert!(bw
            .verdict(now + Duration::from_secs(12), i18n::Lang::Zh)
            .is_none());
    }

    #[test]
    fn burst_verdict_truncates_long_app_name_within_budget() {
        let _g = crate::layout::test_layout_lock();
        // 极端长名 / 七位数 CPU 峰值：走 verdict → render_rows 实测宽度，
        // 保证 CPU 尾括号不丢、应用名按实测宽度截断且不超预算
        let now = Instant::now();
        let budget = crate::layout::data_end();
        let font = crate::menu::FONT_SIZE;
        let long_en = "VeryLongApplicationName".repeat(4);
        let long_cjk = "图形渲染辅助进程".repeat(12);
        let cases: &[(&str, f64, bool)] = &[
            (&long_en, 1234.0, true),
            ("Chrome", 1234567.0, false),
            ("超级浏览器", 1234567.0, false),
            ("Microsoft Visual Studio Code", 1234567.0, false),
            (&long_cjk, 1234567.0, true),
        ];
        for &(app, cpu, truncated) in cases {
            let bw = BurstWindow {
                started_at: now,
                ended_at: Some(now + Duration::from_secs(6)),
                cpu_peak: Some((app.to_string(), cpu)),
            };
            for lang in [i18n::Lang::Zh, i18n::Lang::En] {
                let tail = if lang == i18n::Lang::Zh {
                    format!("（CPU {cpu:.0}%）")
                } else {
                    format!(" (CPU {cpu:.0}%)")
                };
                let (text, _) = bw.verdict(now + Duration::from_secs(6), lang).unwrap();
                assert!(text.ends_with(&tail), "{lang:?} {text}");
                assert_eq!(text.contains('…'), truncated, "{lang:?} {text}");
                assert!(
                    crate::objc::menu_text_width(&text, font) <= budget,
                    "{lang:?} {text}"
                );

                let mut snap = sampler::Aggregator::new().sample();
                snap.verdict_override = Some((text, String::new()));
                snap.settings = config::settings();
                snap.settings.show_lag_analysis = true;
                snap.settings.lang = lang;
                let rendered = crate::render::render_rows(&snap)
                    .into_iter()
                    .find_map(|r| match r {
                        sampler::Row::LagVerdict {
                            text,
                            hidden: false,
                            ..
                        } => Some(text),
                        _ => None,
                    })
                    .expect("LagVerdict 行应可见");
                assert!(rendered.ends_with(&tail), "{lang:?} {rendered}");
                assert!(
                    crate::objc::menu_text_width(&rendered, font) <= budget,
                    "{lang:?} {rendered}"
                );
            }
        }
    }

    #[test]
    fn burst_window_record_feeds_verdict_and_render_rows() {
        let _g = crate::layout::test_layout_lock();
        // 覆盖 BurstWindow::record → verdict → verdict_override → render_rows 完整链路
        let budget = crate::layout::data_end();
        let font = crate::menu::FONT_SIZE;
        let mut snap = Aggregator::new().sample();
        for app in &mut snap.apps {
            app.cpu = 0.0;
        }
        let target = snap.apps.first_mut().expect("样本应含应用");
        target.name = "BurstProbeApp".to_string();
        target.display_name = "BurstProbeApp".to_string();
        target.cpu = 88.0;

        let mut bw = BurstWindow::new();
        bw.record(&snap);
        assert_eq!(
            bw.cpu_peak.as_ref().map(|p| (p.0.as_str(), p.1)),
            Some(("BurstProbeApp", 88.0))
        );

        let now = Instant::now();
        bw.ended_at = Some(now);
        for lang in [i18n::Lang::Zh, i18n::Lang::En] {
            let (text, _) = bw.verdict(now, lang).unwrap();
            let expected = if lang == i18n::Lang::Zh {
                "刚才 1 秒峰值：BurstProbeApp（CPU 88%）"
            } else {
                "Peak in last 1s: BurstProbeApp (CPU 88%)"
            };
            assert_eq!(text, expected, "{lang:?}");
            snap.verdict_override = Some((text, String::new()));
            snap.settings = config::settings();
            snap.settings.show_lag_analysis = true;
            snap.settings.lang = lang;
            let rendered = crate::render::render_rows(&snap)
                .into_iter()
                .find_map(|r| match r {
                    sampler::Row::LagVerdict {
                        text,
                        hidden: false,
                        ..
                    } => Some(text),
                    _ => None,
                })
                .expect("LagVerdict 行应可见");
            assert_eq!(rendered, expected, "{lang:?}");
            assert!(
                crate::objc::menu_text_width(&rendered, font) <= budget,
                "{lang:?} {rendered}"
            );
        }
    }

    #[test]
    fn net_collection_disabled_only_when_net_column_hidden() {
        let mut s = config::settings();
        s.hidden_columns = 0;
        assert!(net_collection_enabled(s));
        // ALL_DATA_COLUMNS[3] = SortKey::Net
        s.hidden_columns = 1 << 3;
        assert!(!net_collection_enabled(s));
        s.hidden_columns = (1 << 0) | (1 << 4); // Cpu + Disk 隐藏，Net 仍可见
        assert!(net_collection_enabled(s));
    }
}
