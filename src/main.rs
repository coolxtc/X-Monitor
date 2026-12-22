// appmon：按应用聚合的 macOS 性能监控
// 架构：CFRunLoopTimer 在主线程定时采样（单次 ~10ms）+ 更新菜单栏标题。
// 纯 C API + AppKit FFI，零 Objective-C 类注册，零 GCD，零 crate 依赖。

mod battery;
mod meminfo;
mod menu;
mod netinfo;
mod objc;
mod sampler;
mod storage;

use objc::{call0, call1, call1ll, class, sel, str_to_ns};
use sampler::Aggregator;
use std::ffi::c_void;
use std::sync::Mutex;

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
    static kCFRunLoopDefaultMode: CFStringRef;
    static kCFRunLoopCommonModes: CFStringRef;
}

struct AppState {
    agg: Mutex<Aggregator>,
    status_item: usize,
    menu_builder: Mutex<menu::MenuBuilder>,
    last_snap: Mutex<Option<sampler::Snapshot>>, // 缓存最近一次采样，供点击排序立即重排
}

static STATE: Mutex<Option<AppState>> = Mutex::new(None);

// 点击表头后：用当前缓存数据立即重排并刷新菜单，不等下次采样
pub fn refresh_after_sort() {
    let guard = STATE.lock().unwrap();
    let state = match guard.as_ref() {
        Some(s) => s,
        None => return,
    };
    let mut snap_guard = state.last_snap.lock().unwrap();
    let snap = match snap_guard.as_mut() {
        Some(s) => s,
        None => return,
    };
    snap.resort();
    let mb = state.menu_builder.lock().unwrap();
    mb.update(snap);
}
// 自适应降频：连续空闲时切换 5s→10s，有负载时切回 5s
static TIMER: Mutex<usize> = Mutex::new(0);
static IDLE_TICKS: Mutex<u32> = Mutex::new(0);

unsafe extern "C" fn timer_callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    let guard = STATE.lock().unwrap();
    let state = match guard.as_ref() {
        Some(s) => s,
        None => return,
    };
    if state.status_item == 0 {
        return;
    }
    let item = state.status_item as *mut c_void;
    let (title, total_cpu) = {
        let mut agg = state.agg.lock().unwrap();
        let mut snap = agg.sample();
        let title = snap.title();
        let total: f64 = snap.apps.iter().map(|a| a.cpu).sum();
        let mut mb = state.menu_builder.lock().unwrap();
        if !mb.has_menu() {
            let menu = mb.build(&snap);
            call1(item, sel("setMenu:"), menu);
        } else {
            mb.update(&snap); // 更新现有项，展开中的菜单实时重绘
        }
        // 缓存本次采样：点击表头排序时用它立即重排刷新
        *state.last_snap.lock().unwrap() = Some(snap);
        (title, total)
    };
    let button = call0(item, sel("button"));
    if !button.is_null() {
        call1(button, sel("setTitle:"), str_to_ns(&title));
    }

    // 自适应降频：CPU 总量 <5% 连续 3 次 → 10s；有负载 → 5s
    let mut ticks = IDLE_TICKS.lock().unwrap();
    if total_cpu < 5.0 {
        *ticks = (*ticks + 1).min(3);
    } else {
        *ticks = 0;
    }
    let interval = if *ticks >= 3 { 10.0 } else { 5.0 };
    let timer = *TIMER.lock().unwrap() as CFRunLoopTimerRef;
    if !timer.is_null() {
        CFRunLoopTimerSetNextFireDate(timer, CFAbsoluteTimeGetCurrent() + interval);
    }
}

extern "C" {
    fn dlopen(path: *const std::ffi::c_char, flags: i32) -> *mut c_void;
}

fn main() {
    unsafe {
        // Rust 二进制链接 framework 不会注册 ObjC 类，需 dlopen 触发加载
        let appkit = c"/System/Library/Frameworks/AppKit.framework/AppKit".as_ptr();
        dlopen(appkit, 1); // RTLD_LAZY

        // dump 模式：打印菜单文本行，验证对齐
        if std::env::args().any(|a| a == "--dump") {
            let mut agg = sampler::Aggregator::new();
            let _ = agg.sample();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let snap = agg.sample();
            for line in snap.render_lines() {
                println!("{}", line);
            }
            return;
        }

        // 自检模式：验证 target-action 链路 + 菜单构建（含子菜单）
        if std::env::args().any(|a| a == "--selftest") {
            let mut mb = menu::MenuBuilder::new();
            eprintln!("[selftest] target 响应 quitApp:: {}", mb.selftest());
            let mut agg = sampler::Aggregator::new();
            let snap = agg.sample();
            eprintln!("[selftest] 采样 {} 应用 / {} 进程", snap.apps.len(), snap.total_procs);
            let menu = mb.build(&snap);
            let count: i32 = objc::call_int_msg(menu, sel("numberOfItems"));
            eprintln!("[selftest] 菜单项数量: {}", count);
            eprintln!("[selftest] 菜单构建完成（无崩溃 = 子菜单/noop/quit 链路正常）");
            return;
        }

        let app = call0(class("NSApplication"), sel("sharedApplication"));
        call1ll(app, sel("setActivationPolicy:"), 1);

        let bar = call0(class("NSStatusBar"), sel("systemStatusBar"));
        let item = objc::call1f(bar, sel("statusItemWithLength:"), -1.0);
        let button = call0(item, sel("button"));
        call1(button, sel("setTitle:"), str_to_ns("▚ …"));

        *STATE.lock().unwrap() = Some(AppState {
            agg: Mutex::new(Aggregator::new()),
            status_item: item as usize,
            menu_builder: Mutex::new(menu::MenuBuilder::new()),
            last_snap: Mutex::new(None),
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
        *TIMER.lock().unwrap() = timer as usize;
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);

        call0(app, sel("run"));
    }
}
