// x-monitor：按应用聚合的 macOS 性能监控
// 架构：CFRunLoopTimer 在主线程定时采样（单次 ~10ms）+ 更新菜单栏标题。
// 纯 C API + AppKit FFI，零 Objective-C 类注册（target 类除外），零 GCD，零 crate 依赖。

mod autostart;
mod battery;
mod config;
mod i18n;
mod layout;
mod meminfo;
mod menu;
mod netinfo;
mod objc;
mod sampler;
mod storage;
mod sysload;

use objc::{call0, call1, call1ll, class, sel, AutoreleasePool};
use sampler::{Aggregator, Row};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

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
        flags: u32,
        order: isize,
        callout: TimerCallback,
        context: *mut c_void,
    ) -> CFRunLoopTimerRef;
    fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
    fn CFRunLoopTimerSetNextFireDate(timer: CFRunLoopTimerRef, date: CFAbsoluteTime);
    fn CFAbsoluteTimeGetCurrent() -> CFAbsoluteTime;
    fn CFRelease(cf: *const c_void);
    static kCFRunLoopCommonModes: CFStringRef;
}

struct AppState {
    agg: Aggregator,
    menu_builder: menu::MenuBuilder,
    last_snap: Option<sampler::Snapshot>, // 缓存最近一次采样，供点击排序立即重排
    status_item: usize,
    timer: usize,
    last_title: String,  // 当前状态栏文字（未变时跳过 setAttributedTitle）
    last_font_size: f64, // 与 last_title 对应的字号（文字相同但字号变化也要刷新）
    idle_ticks: u32,     // 自适应降频：空闲连续计数（5s→10s）
    menu_open: bool,     // 菜单是否展开：展开时随每次采样原地更新菜单项，关闭时跳过重建
    menu_has_data: bool, // 菜单里是否已写入过含 CPU 数据的快照（首轮基线全 0，需补一次刷新）
}

// 所有访问都发生在主线程（timer 回调、菜单点击/展开回调、main 初始化）
thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
    // 设置变更后的菜单重建是否已排队（同一次 runloop 内多次切换只重建一次）
    static SETTINGS_REBUILD_SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

// 菜单代理回调入口（menu.rs 的 menuWillOpen:/menuDidClose:）
// 采样节奏始终保持 5s/10s 空闲降频，展开菜单不会额外提频（避免列表高频变化、
// 瞬时速率抖动）；展开时先用最近一次快照立即刷新（排序/数值可能落后于上次 tick），
// 避免首帧显示旧数据
pub fn on_menu_open() {
    let _pool = AutoreleasePool::new();
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        state.menu_open = true;
        let AppState {
            menu_builder,
            last_snap,
            menu_has_data,
            ..
        } = state;
        if let Some(snap) = last_snap.as_ref() {
            menu_builder.update(snap);
            menu_builder.sync_settings(&snap.settings);
            *menu_has_data = snap.has_cpu;
        }
    });
}

pub fn on_menu_close() {
    STATE.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.menu_open = false;
        }
    });
}

// 执行一轮采样，刷新状态栏标题与菜单（仅展开时），返回本轮总 CPU 用于降频判断
fn tick(state: &mut AppState) -> f64 {
    let item = state.status_item as *mut c_void;
    let snap = state.agg.sample();
    let (title, font_size) = snap.title_size();
    let total_cpu: f64 = snap.apps.iter().map(|a| a.cpu).sum::<f64>()
        + snap.system.as_ref().map(|s| s.cpu).unwrap_or(0.0);
    if !state.menu_builder.has_menu() {
        let menu = state.menu_builder.build(&snap);
        call1(item, sel("setMenu:"), menu);
        objc::release(menu);
        state.menu_has_data = snap.has_cpu;
    } else if state.menu_open || !state.menu_has_data {
        // 菜单关闭时跳过重建：省掉每轮约 40 个富文本标题与子菜单同步；
        // 例外：首轮基线无 CPU 数据（全 0、无序），有数据的首轮补刷新一次
        state.menu_builder.update(&snap);
        state.menu_builder.sync_settings(&snap.settings);
        state.menu_has_data = snap.has_cpu;
    }
    let sys_cpu = snap.sys_cpu;
    // 缓存本次采样：点击表头排序时用它立即重排刷新
    state.last_snap = Some(snap);

    apply_status_text(state, &title, font_size, sys_cpu);
    total_cpu
}

// 设置变更回调（menu.rs settings_action）：延迟到下一轮 runloop 再重建菜单，
// 避免在菜单 tracking 期间同步 setMenu: 替换/释放正在被 AppKit 跟踪的旧 NSMenu
pub fn on_settings_changed() {
    SETTINGS_REBUILD_SCHEDULED.with(|flag| {
        if flag.replace(true) {
            return;
        }
        unsafe {
            let timer = CFRunLoopTimerCreate(
                std::ptr::null(),
                CFAbsoluteTimeGetCurrent(),
                0.0,
                0,
                0,
                apply_settings_callback,
                std::ptr::null_mut(),
            );
            if timer.is_null() {
                flag.set(false);
                return;
            }
            CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        }
    });
}

unsafe extern "C" fn apply_settings_callback(timer: CFRunLoopTimerRef, _info: *mut c_void) {
    SETTINGS_REBUILD_SCHEDULED.with(|flag| flag.set(false));
    let _pool = AutoreleasePool::new();
    apply_settings();
    // interval=0 触发后自动失效，这里释放 CFRunLoopTimerCreate 返回的 +1 引用
    CFRelease(timer as *const c_void);
}

// 用当前快照按新配置重建菜单并刷新标题（确认在菜单 tracking 之外执行）
fn apply_settings() {
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = match guard.as_mut() {
            Some(s) => s,
            None => return,
        };
        let settings = config::settings();
        let snap = match state.last_snap.as_mut() {
            Some(s) => s,
            None => return,
        };
        snap.settings = settings;
        let (title, font_size) = snap.title_size();
        let has_cpu = snap.has_cpu;
        let menu = state.menu_builder.build(snap);
        let item = state.status_item as *mut c_void;
        call1(item, sel("setMenu:"), menu);
        objc::release(menu);
        let sys_cpu = snap.sys_cpu;
        apply_status_text(state, &title, font_size, sys_cpu);
        state.menu_has_data = has_cpu;
        schedule_next_fire(state, idle_interval(state));
        objc::setup_main_menu(settings.lang);
    });
}

fn idle_interval(state: &AppState) -> f64 {
    if state.idle_ticks >= 3 {
        10.0
    } else {
        5.0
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
        let snap = match state.last_snap.as_mut() {
            Some(s) => s,
            None => return,
        };
        snap.resort();
        state.menu_builder.update(snap);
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
        let total_cpu = tick(state);

        // 自适应降频：CPU 总量 <5% 连续 3 次 → 10s；有负载 → 5s
        if total_cpu < 5.0 {
            state.idle_ticks = (state.idle_ticks + 1).min(3);
        } else {
            state.idle_ticks = 0;
        }
        // 采样节奏固定走空闲降频（5s/10s），菜单展开不额外提频
        schedule_next_fire(state, idle_interval(state));
    });
}

// 刷新状态栏：文字变化时设置文本（菜单栏项一次重排约 3.4ms，避免高频调用）；
// 圆点呼吸由独立的 CALayer + Core Animation 动画驱动，这里只同步周期与颜色。
fn apply_status_text(state: &mut AppState, title: &str, font_size: f64, sys_cpu: f64) {
    objc::refresh_dot_color();
    objc::update_breath_period(sysload::breath_period(sys_cpu));
    if state.last_title == title && (state.last_font_size - font_size).abs() < f64::EPSILON {
        return;
    }
    let button = call0(state.status_item as *mut c_void, sel("button"));
    if !button.is_null() {
        objc::set_status_text(button, title, font_size);
        state.last_title.clear();
        state.last_title.push_str(title);
        state.last_font_size = font_size;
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
            for row in snap.render_rows() {
                match row {
                    Row::Sep => println!("----"),
                    other => println!("{}", other.text()),
                }
            }
            return;
        }

        // 自检模式：验证 target-action 链路 + 菜单构建（含子菜单）
        if std::env::args().any(|a| a == "--selftest") {
            let _pool = AutoreleasePool::new();
            let mut mb = menu::MenuBuilder::new();
            eprintln!("[selftest] target 响应 quitApp:: {}", mb.selftest());
            let cfg = config::settings();
            eprintln!(
                "[selftest] 配置: 显示电池={} 显示存储={} 语言={:?}",
                cfg.show_battery, cfg.show_storage, cfg.lang
            );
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
            mb.update(&snap);
            eprintln!("[selftest] 菜单更新完成");
            objc::release(menu);
            eprintln!("[selftest] 菜单构建完成（无崩溃 = 子菜单/noop/quit 链路正常）");
            return;
        }

        let app = call0(class("NSApplication"), sel("sharedApplication"));
        call1ll(app, sel("setActivationPolicy:"), 1);
        objc::setup_main_menu(config::settings().lang);

        let bar = call0(class("NSStatusBar"), sel("systemStatusBar"));
        // 固定宽度：轮播不同应用名时状态栏项宽度不变，避免其他图标左右跳动
        let item = objc::call1f(bar, sel("statusItemWithLength:"), layout::STATUS_WIDTH);
        let button = call0(item, sel("button"));
        objc::setup_status_dot(button);
        objc::set_status_text(button, "▚ …", layout::STATUS_FONT_SIZE_MAX);

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                agg: Aggregator::new(),
                menu_builder: menu::MenuBuilder::new(),
                last_snap: None,
                status_item: item as usize,
                timer: 0,
                last_title: String::new(),
                last_font_size: 0.0,
                idle_ticks: 0,
                menu_open: false,
                menu_has_data: false,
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

        // 启动即做一次基线采样并建好菜单（避免启动后数秒只显示「采集中…」），
        // 定时器在 +1s 做第二次差分得到真实 CPU 后回到 5s 节奏。
        STATE.with(|cell| {
            if let Some(s) = cell.borrow_mut().as_mut() {
                if s.status_item != 0 {
                    tick(s);
                }
            }
        });

        call0(app, sel("run"));
    }
}
