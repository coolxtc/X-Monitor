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
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    let timer = CFRunLoopTimerCreate(
        std::ptr::null(),
        CFAbsoluteTimeGetCurrent(),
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
}

// 所有访问都发生在主线程（timer 回调、菜单点击/展开回调、main 初始化）
thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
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
                netinfo::set_active(true);
                battery::set_active(config::settings().show_battery);
                refresh_on_menu_open(state);
                // 网络速率在展开约 1.2s 后出首帧，提前一次 tick 补齐菜单显示
                schedule_next_fire(state, 1.2);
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
    let mut snap = state.agg.sample();
    // 仅在详情子菜单展开时冻结行序；无子菜单时按当前排序实时同步
    if state.submenu_open > 0 {
        if let Some(order) = &state.frozen_order {
            sampler::apply_app_order(&mut snap.apps, order);
        }
    }
    let (title, font_size) = snap.title_size();
    let width = snap.status_width();
    let tooltip = snap.tooltip_text();
    if !state.menu_builder.has_menu() {
        let menu = state.menu_builder.build(&snap);
        call1(item, sel("setMenu:"), menu);
        objc::release(menu);
        state.menu_has_data = snap.has_cpu;
    } else if state.menu_open || !state.menu_has_data {
        // 菜单关闭时跳过重建：省掉每轮约 40 个富文本标题与子菜单同步；
        // 例外：首轮基线无 CPU 数据（全 0、无序），有数据的首轮补刷新一次
        // 无子菜单展开时允许重建 submenu；已展开详情时只改文本，不触发跟踪中断
        let allow_rebuild = state.submenu_open == 0;
        state.menu_builder.update(&snap, allow_rebuild);
        state.menu_has_data = snap.has_cpu;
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

    apply_status(
        state,
        &title,
        font_size,
        width,
        &tooltip,
        sys_cpu,
        settings.dot_breath,
    );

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
        // 菜单保持展开时切换「显示电池」也要立即同步采集状态
        battery::set_active(state.menu_open && settings.show_battery);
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
        // 设置变更后短延迟补采一帧，让新增/切换的数据源（合计、卡顿、语言等）尽快对齐
        schedule_next_fire(state, 1.0);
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
    if !verify_quit_target(pid, &expected_name) {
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
        if verify_quit_target(req.pid, &req.expected_name) {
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

fn schedule_next_fire(state: &AppState, interval: f64) {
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
        state.idle_ticks = next_idle_ticks(state.idle_ticks, sys_cpu);
        schedule_next_fire(state, idle_interval_secs(state.idle_ticks));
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

fn main() {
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

        // 启动即做一次基线采样并建好菜单（避免启动后数秒只显示「采集中…」），
        // 定时器在 +1s 做第二次差分得到真实 CPU 后回到 5s 节奏。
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
        assert!(text.contains("\n  Chrome Helper  PID 9876  50.0%  "));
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
}
