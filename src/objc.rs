// Objective-C runtime 最小 FFI：只声明用到的函数与类型。

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Mutex, OnceLock};

pub type Id = *mut c_void;
pub type Sel = *const c_void;
pub type Cls = *const c_void;

// 状态栏排版参数（纯数值）：由调用方从 layout.rs 注入，避免 objc 层反向依赖业务布局
#[derive(Clone, Copy)]
pub struct StatusMetrics {
    pub width: f64,
    pub width_dot: f64,
    pub side_pad: f64,
    pub font_min: f64,
    pub font_max: f64,
}

// 菜单 tabStops（纯数值）：由调用方从 layout.rs 注入；缓存仍按各属性表 + 字号为键，语义不变
#[derive(Clone, Copy)]
pub struct MenuTabs {
    pub action: &'static [f64],
    pub table: &'static [f64],
    pub board: &'static [f64],
    pub sub: &'static [f64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[link(name = "objc")]
extern "C" {
    pub fn objc_getClass(name: *const c_char) -> Id;
    pub fn object_getClass(object: Id) -> Id;
    pub fn sel_registerName(name: *const c_char) -> Sel;
    // 只取符号地址：调用时必须按方法的具体签名 transmute 成函数指针。
    // 不能声明成变参（...）：Apple Silicon 的变参 ABI 会把参数放到栈上，与 objc_msgSend 期望的寄存器传参不符，会直接崩溃。
    pub fn objc_msgSend();
    pub fn objc_allocateClassPair(superclass: Cls, name: *const c_char, extra_bytes: usize) -> Cls;
    pub fn class_addMethod(cls: Cls, name: Sel, imp: extern "C" fn(), types: *const c_char)
        -> bool;
    pub fn objc_registerClassPair(cls: Cls);
    pub fn class_respondsToSelector(cls: Cls, name: Sel) -> bool;
    pub fn class_getInstanceVariable(cls: Cls, name: *const c_char) -> *const c_void;
    pub fn ivar_getOffset(ivar: *const c_void) -> isize;
    pub fn class_addIvar(
        cls: Cls,
        name: *const c_char,
        size: usize,
        alignment: u8,
        types: *const c_char,
    ) -> bool;
    fn objc_release(obj: Id);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

// 手动管理 autorelease 池：每个定时刷新周期包一层，避免 autoreleased 对象堆积
pub struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    pub fn new() -> Self {
        unsafe { Self(objc_autoreleasePoolPush()) }
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub fn release(obj: Id) {
    if !obj.is_null() {
        unsafe { objc_release(obj) };
    }
}

// 为调用方取得一个 +0 autorelease 引用（调用方需处于 AutoreleasePool 内）：
// 在缓存锁内调用可保证对象在池排空前不被并发释放，且无需调用方手动 release。
pub fn retain_autorelease(obj: Id) -> Id {
    let retained = call0(obj, sel_c(c"retain")); // +1
    call0(retained, sel_c(c"autorelease")) // 交当前池，调用方 +0
}

pub fn sel(name: &str) -> Sel {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { sel_registerName(c.as_ptr()) }
}

pub fn class(name: &str) -> Id {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { objc_getClass(c.as_ptr()) }
}

// C 字符串常量版本：零堆分配，供高频路径使用
fn sel_c(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

fn class_c(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}

// 按方法签名发送 Objective-C 消息（x86_64 / arm64 通用）
macro_rules! msg_send {
    ($fnty:ty, $receiver:expr, $selector:expr $(, $arg:expr)*) => {{
        let f: $fnty = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f($receiver, $selector $(, $arg)*) }
    }};
}

// 返回 autoreleased NSString（调用方需处于 AutoreleasePool 内）
pub fn str_to_ns(s: &str) -> Id {
    // 外部字符串可能含内层 NUL；替换为空而不是在 release 构建下 abort
    let c = match std::ffi::CString::new(s) {
        Ok(c) => c,
        Err(_) => std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default(),
    };
    msg_send!(
        unsafe extern "C" fn(Id, Sel, *const c_char) -> Id,
        class_c(c"NSString"),
        sel_c(c"stringWithUTF8String:"),
        c.as_ptr()
    )
}

pub fn call0(receiver: Id, selector: Sel) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel) -> Id, receiver, selector)
}

pub fn call1(receiver: Id, selector: Sel, arg: Id) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id) -> Id,
        receiver,
        selector,
        arg
    )
}

// void 返回的选择器（setHidden: / setToolTip: / addItem: 等）使用独立的 void 签名
pub fn call1_void(receiver: Id, selector: Sel, arg: Id) {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id) -> (),
        receiver,
        selector,
        arg
    )
}

pub fn call1f(receiver: Id, selector: Sel, arg: f64) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, f64) -> Id,
        receiver,
        selector,
        arg
    )
}

pub fn call1ll(receiver: Id, selector: Sel, arg: i64) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, i64) -> Id,
        receiver,
        selector,
        arg
    )
}

pub fn call2(receiver: Id, selector: Sel, a: Id, b: Id) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id, Id) -> Id,
        receiver,
        selector,
        a,
        b
    )
}

pub fn call3(receiver: Id, selector: Sel, a: Id, b: Id, c: Id) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id, Id, Id) -> Id,
        receiver,
        selector,
        a,
        b,
        c
    )
}

pub fn call_i64_msg(receiver: Id, selector: Sel) -> i64 {
    msg_send!(unsafe extern "C" fn(Id, Sel) -> i64, receiver, selector)
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: Id;
    static NSParagraphStyleAttributeName: Id;
    static NSBaselineOffsetAttributeName: Id;
    static NSForegroundColorAttributeName: Id;
    static NSKernAttributeName: Id;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorRetain(color: Id) -> Id;
    fn CGColorRelease(color: Id);
    fn CGColorEqualToColor(c1: Id, c2: Id) -> bool;
}

extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
}

const RTLD_LAZY: i32 = 1;

// 按路径动态加载 framework（直接链接不会自动注册其中的 ObjC 类）；成功返回 true
pub fn dlopen_framework(path: &str) -> bool {
    let Ok(c_path) = std::ffi::CString::new(path) else {
        return false;
    };
    let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_LAZY) };
    !handle.is_null()
}

// 状态栏圆点（●）几何（pt）：8x8 圆，紧贴文字左侧，随文本重新居中
const DOT_SIZE: f64 = 8.0;
const DOT_GAP: f64 = 4.0;
const DOT_Y: f64 = 7.4; // 菜单栏项高 24pt：button.layer 的 y 轴向下，顶边 7.4pt 时圆心与 11pt 文字像素重心齐平

#[repr(C)]
struct CGSize {
    w: f64,
    h: f64,
}

// 状态栏文本字体：monospacedDigitSystemFont = 比例字母 + 等宽数字（百分比轮播时数字不左右跳）
fn status_font(size: f64) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, f64, f64) -> Id,
        class("NSFont"),
        sel("monospacedDigitSystemFontOfSize:weight:"),
        size,
        0.0 // NSFontWeightRegular
    )
}

// 带状态栏字体的属性字典（+1，调用方 release）
fn status_attrs(font: Id) -> Id {
    let dict = call0(class("NSMutableDictionary"), sel("new"));
    if !font.is_null() {
        let font_key: Id = unsafe { NSFontAttributeName };
        call2(dict, sel("setObject:forKey:"), font, font_key);
    }
    dict
}

// 用状态栏字体的实际字形度量文本宽（pt）
fn status_measure(text: &str, attrs: Id) -> f64 {
    let s = str_to_ns(text);
    let size: CGSize = msg_send!(
        unsafe extern "C" fn(Id, Sel, Id) -> CGSize,
        s,
        sel("sizeWithAttributes:"),
        attrs
    );
    size.w
}

// 状态栏文本可用宽度（pt）：固定项宽减去左右边距与「圆点 + 间距」占位
fn status_text_budget(m: StatusMetrics) -> f64 {
    (m.width - 2.0 * m.side_pad - DOT_SIZE - DOT_GAP).max(0.0)
}

// 在给定字号下量文本实际渲染宽度（pt）
fn measure_at_size(text: &str, size: f64) -> f64 {
    let _pool = AutoreleasePool::new();
    let attrs = status_attrs(status_font(size)); // +1
    let w = status_measure(text, attrs);
    release(attrs);
    w
}

// 按文本实测宽度在 [MIN, MAX] 内选字号：取能让整段文本放下的最大字号。
// 短文本（五六个字符）长到 MAX 有效利用固定宽度；长文本逐步缩到 MIN 尽量多显示字；
// 连 MIN 都放不下时返回 MIN，由 truncate_status_name_at 在 MIN 字号下截断加省略号。
// 状态栏测量缓存：fit_font_size 单条上次命中；截断与轮播字号用有界多槽缓存，
// 避免轮播模式下 A/B/C 应用轮流展示时单槽缓存每次切换都失效、反复触发 CoreText 测量
static FIT_FONT_LAST: OnceLock<Mutex<Option<(String, f64)>>> = OnceLock::new();
static TRUNC_STATUS_CACHE: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();
const STATUS_CACHE_MAX: usize = 256;
static ROTATE_FONT_CACHE: OnceLock<Mutex<HashMap<String, f64>>> = OnceLock::new();

pub fn fit_font_size(text: &str, m: StatusMetrics) -> f64 {
    let cache = FIT_FONT_LAST.get_or_init(|| Mutex::new(None));
    if let Some((cached_text, size)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if cached_text == text {
            return *size;
        }
    }
    let budget = status_text_budget(m);
    let (min, max) = (m.font_min, m.font_max);
    let size = if measure_at_size(text, max) <= budget {
        max
    } else if measure_at_size(text, min) > budget {
        min
    } else {
        // 宽度随字号单调递增，二分到 0.01pt 精度（文本宽度与字号近似线性）
        let mut lo = min;
        let mut hi = max;
        for _ in 0..12 {
            let mid = (lo + hi) / 2.0;
            if measure_at_size(text, mid) <= budget {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };
    *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_string(), size));
    size
}

// 按真实字形宽截断应用名：整名在给定字号下放得下原样返回，否则取最长可容纳前缀
// + 「…」+ suffix。比例字体下不按字符格估算，避免窄字符浪费预算、宽字符溢出。
pub fn truncate_status_name_at(name: &str, suffix: &str, size: f64, m: StatusMetrics) -> String {
    let size_bits = size.to_bits();
    let key = format!("{name}\u{0}{suffix}");
    let cache = TRUNC_STATUS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((bits, out)) = cache
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
    {
        if *bits == size_bits {
            return out.clone();
        }
    }
    let out = truncate_status_name_uncached(name, suffix, size, m);
    {
        let mut guard = cache.lock().unwrap_or_else(|err| err.into_inner());
        if guard.len() >= STATUS_CACHE_MAX {
            guard.clear();
        }
        guard.insert(key, (size_bits, out.clone()));
    }
    out
}

fn truncate_status_name_uncached(name: &str, suffix: &str, size: f64, m: StatusMetrics) -> String {
    let _pool = AutoreleasePool::new();
    let full = format!("{name}{suffix}");
    let font = status_font(size);
    let attrs = status_attrs(font); // +1
    let budget = status_text_budget(m);
    if status_measure(&full, attrs) <= budget {
        release(attrs);
        return full;
    }
    // 二分最大前缀长度：候选 = 前缀 + 「…」+ suffix
    let chars: Vec<char> = name.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix: String = chars[..mid].iter().collect();
        let cand = format!("{prefix}…{suffix}");
        if status_measure(&cand, attrs) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    release(attrs);
    let prefix: String = chars[..lo].iter().collect();
    format!("{prefix}…{suffix}")
}

// 按名字选整 pt 档位（11..=13），按最坏后缀「 100%」测宽，
// 让该应用名顶满固定宽度；同一应用字号恒定，不受其他候选牵连。
pub fn fit_rotation_font_size(names: &[&str], m: StatusMetrics) -> f64 {
    // 实际调用只传当前展示项单个名字：字号只取决于名字本身，按名字多槽缓存后整个轮播周期只测一次
    if names.len() == 1 {
        let cache = ROTATE_FONT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(size) = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(names[0])
        {
            return *size;
        }
        let size = fit_rotation_font_size_uncached(names, m);
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= STATUS_CACHE_MAX {
            guard.clear();
        }
        guard.insert(names[0].to_string(), size);
        return size;
    }
    fit_rotation_font_size_uncached(names, m)
}

fn fit_rotation_font_size_uncached(names: &[&str], m: StatusMetrics) -> f64 {
    let _pool = AutoreleasePool::new();
    let budget = status_text_budget(m);
    for size in (m.font_min as u8..=m.font_max as u8).rev() {
        let font = status_font(size as f64);
        let attrs = status_attrs(font); // +1
        let fits = names
            .iter()
            .all(|name| status_measure(&format!("{name} 100%"), attrs) <= budget);
        release(attrs);
        if fits {
            return size as f64;
        }
    }
    m.font_min
}

// CALayer 对象（+1，进程生命周期内不释放）与当前呼吸周期
static DOT_LAYER: OnceLock<usize> = OnceLock::new();
// 正值为当前动画周期；-1 表示尚未设置；0 为静态（关闭呼吸）哨兵，开启态周期恒 >=0.2
static DOT_PERIOD: Mutex<f64> = Mutex::new(-1.0);
// 上次设置到圆点的 CGColor（+1 持有，0 表示尚未设置）
static LAST_DOT_COLOR: Mutex<usize> = Mutex::new(0);

// 在状态栏按钮上安装独立 CALayer 圆点，呼吸透明度动画交给 Core Animation（渲染进程合成）。
// 不能用文本改透明度做动画：实测每次 setTitle/setAttributedTitle 触发菜单栏项重排约 3.4ms，
// 25Hz 会把本进程自身 CPU 拉到 ~9%（8 核机器）。
pub fn setup_status_dot(button: Id) {
    let _pool = AutoreleasePool::new();
    dlopen_framework("/System/Library/Frameworks/QuartzCore.framework/QuartzCore");
    // 转为 layer-backed，button.layer 才非空
    call1ll(button, sel("setWantsLayer:"), 1);
    let parent = call0(button, sel("layer"));
    if parent.is_null() {
        return;
    }
    // 高度用常量 24pt：不调用返回 CGRect 的 -bounds/-frame（x86_64 上大结构体返回需
    // objc_msgSend_stret，统一走 objc_msgSend 会 SIGSEGV）；圆点 x 在 set_status_text 里按文本宽度定位
    let dot = call0(class("CALayer"), sel("new")); // +1
    let frame = CGRect {
        x: 4.0,
        y: DOT_Y,
        w: DOT_SIZE,
        h: DOT_SIZE,
    };
    msg_send!(
        unsafe extern "C" fn(Id, Sel, CGRect),
        dot,
        sel("setFrame:"),
        frame
    );
    call1f(dot, sel("setCornerRadius:"), DOT_SIZE / 2.0);
    call1(parent, sel("addSublayer:"), dot);
    if DOT_LAYER.set(dot as usize).is_err() {
        release(dot); // 重复初始化
        return;
    }
    refresh_dot_color();
    update_breath(
        crate::sysload::BREATH_PERIOD_SLOW,
        crate::config::settings().dot_breath,
    );
}

// 安装最小主菜单：仅提供「退出」的 Command+Q 键位。菜单栏应用无主菜单时需要它，
// 否则菜单展开（tracking 模式）下 Command+Q 不会分发。
pub fn setup_main_menu(quit_title: &str) {
    let _pool = AutoreleasePool::new();
    let app = call0(class("NSApplication"), sel("sharedApplication"));
    let main = call0(class("NSMenu"), sel("new")); // +1
    let app_item = new_menu_item("X-Monitor");
    let app_menu = call0(class("NSMenu"), sel("new")); // +1
    let quit = new_menu_item(quit_title);
    call1(quit, sel("setAction:"), sel("terminate:") as Id);
    call1(quit, sel("setTarget:"), app);
    call1(quit, sel("setKeyEquivalent:"), str_to_ns("q"));
    const NSEVENT_MODIFIER_FLAG_COMMAND: i64 = 1 << 20;
    call1ll(
        quit,
        sel("setKeyEquivalentModifierMask:"),
        NSEVENT_MODIFIER_FLAG_COMMAND,
    );
    call1(app_menu, sel("addItem:"), quit);
    release(quit);
    call1(app_item, sel("setSubmenu:"), app_menu);
    call1(main, sel("addItem:"), app_item);
    release(app_item);
    release(app_menu);
    call1(app, sel("setMainMenu:"), main);
    release(main);
}

// 圆点颜色取系统标签色（浅色菜单栏黑、深色菜单栏白；随系统外观变化，每次采样时刷新）
pub fn refresh_dot_color() {
    let Some(dot) = DOT_LAYER.get() else { return };
    let _pool = AutoreleasePool::new();
    let base = call0(class("NSColor"), sel("labelColor"));
    let cg = call0(base, sel("CGColor"));
    if cg.is_null() {
        return;
    }
    // 颜色未变直接返回，避免每 tick 触发图层属性写入与重绘；
    // 缓存必须 retain CGColor，否则 pool 弹出后地址可能被复用导致误判未变
    let (retained, old) = {
        let mut guard = LAST_DOT_COLOR.lock().unwrap_or_else(|e| e.into_inner());
        let old = *guard as Id;
        if !old.is_null() && unsafe { CGColorEqualToColor(old, cg) } {
            return;
        }
        let retained = unsafe { CGColorRetain(cg) };
        *guard = retained as usize;
        (retained, old)
    };
    // 关掉隐式动画：颜色切换瞬时生效
    call0(class("CATransaction"), sel("begin"));
    call1ll(class("CATransaction"), sel("setDisableActions:"), 1);
    call1(*dot as Id, sel("setBackgroundColor:"), retained);
    call0(class("CATransaction"), sel("commit"));
    if !old.is_null() {
        unsafe { CGColorRelease(old) };
    }
}

// 同步呼吸开关与周期（秒，一亮一灭为一轮）：duration 半程 + autoreverses 做无限往返，
// 缓入缓出时序函数让两端自然停顿（呼吸感）。
// enabled=false 时移除呼吸动画并固定 opacity=1.0（静态圆点不再驱动 WindowServer 逐帧合成重绘）。
// 周期变化 <0.3s 不重建动画，只有开关切换或周期明显变化才 remove/add 动画并 flush。
pub fn update_breath(period: f64, enabled: bool) {
    let Some(dot) = DOT_LAYER.get() else { return };
    let dot = *dot as Id;
    let period = period.max(0.2);
    {
        let mut guard = DOT_PERIOD.lock().unwrap_or_else(|e| e.into_inner());
        if enabled {
            // guard <= 0.0 表示未初始化或当前处于关闭态，必须重建，不套用周期差阈值
            if *guard > 0.0 && (*guard - period).abs() < 0.3 {
                return;
            }
            *guard = period;
        } else {
            if *guard == 0.0 {
                return; // 已是静态圆点，跳过重复 remove + flush
            }
            *guard = 0.0;
        }
    }
    let _pool = AutoreleasePool::new();
    let key = str_to_ns("breath");
    if !enabled {
        call0(class("CATransaction"), sel("begin"));
        call1ll(class("CATransaction"), sel("setDisableActions:"), 1);
        call1(dot, sel("removeAnimationForKey:"), key);
        // setOpacity: 参数是 float，必须按 f32 传（f64 的低 32 位是 0 会把圆点变透明）
        msg_send!(
            unsafe extern "C" fn(Id, Sel, f32) -> (),
            dot,
            sel("setOpacity:"),
            1.0f32
        );
        call0(class("CATransaction"), sel("commit"));
        call0(class("CATransaction"), sel("flush"));
        return;
    }
    call1(dot, sel("removeAnimationForKey:"), key);
    let anim = call1(
        class("CABasicAnimation"),
        sel("animationWithKeyPath:"),
        str_to_ns("opacity"),
    );
    let from = call1f(class("NSNumber"), sel("numberWithDouble:"), 1.0);
    let to = call1f(
        class("NSNumber"),
        sel("numberWithDouble:"),
        crate::sysload::BREATH_MIN_ALPHA,
    );
    call1(anim, sel("setFromValue:"), from);
    call1(anim, sel("setToValue:"), to);
    call1f(anim, sel("setDuration:"), period / 2.0);
    call1ll(anim, sel("setAutoreverses:"), 1);
    let timing = call1(
        class("CAMediaTimingFunction"),
        sel("functionWithName:"),
        str_to_ns("easeInEaseOut"),
    );
    if !timing.is_null() {
        call1(anim, sel("setTimingFunction:"), timing);
    }
    msg_send!(
        unsafe extern "C" fn(Id, Sel, f32) -> (),
        anim,
        sel("setRepeatCount:"),
        f32::INFINITY
    );
    call2(dot, sel("addAnimation:forKey:"), anim, key);
    // 直接操作 CALayer（非 NSView API）需手动提交事务，否则动画不会生效（实测不 flush 画面不动）
    call0(class("CATransaction"), sel("flush"));
}

// 读回 DOT_LAYER 上 "breath" 动画的真实图层态，供 bench 交叉断言使用（避免与 flag 同源）
pub fn breath_animation_active() -> bool {
    let Some(dot) = DOT_LAYER.get() else {
        return false;
    };
    let _pool = AutoreleasePool::new();
    let key = str_to_ns("breath");
    !call1(*dot as Id, sel("animationForKey:"), key).is_null()
}

// 状态栏文字（不含圆点）：沿用 button 系统居中标题（高亮自动反色、无裁剪），
// 量出文本排版宽后把 ● 圆点 layer 摆到文字左侧并整体居中。
// font_size 由调用方（fit_font_size 或候选集统一字号）选定，这里不再重复测量选字号。
pub fn set_status_text(button: Id, text: &str, font_size: f64, m: StatusMetrics) {
    let _pool = AutoreleasePool::new();
    let font = status_font(font_size);
    let dict = status_attrs(font); // +1

    // 先量一个普通空格在该字体下的宽度，用于给前导空格补齐到「圆点+间距」总宽
    let space_w = {
        let space = call2(
            call0(class("NSAttributedString"), sel("alloc")),
            sel("initWithString:attributes:"),
            str_to_ns(" "),
            dict,
        ); // +1
        let w: f64 = msg_send!(unsafe extern "C" fn(Id, Sel) -> CGSize, space, sel("size")).w;
        release(space);
        w
    };
    let pad_advance = DOT_SIZE + DOT_GAP;
    let kern = (pad_advance - space_w).max(0.0);

    // 前置一个不可见的占位宽度（空格 + 字距 = 圆点+间距）：整行按 button 宽度居中后，
    // 文本自然右移到「圆点 + 间距」右侧，使圆点与文本整组在固定宽项内左右对称，
    // 不再出现文本居中但右侧多出一截空白、空间利用率低的问题。
    let padded = format!(" {text}");
    let s = call2(
        call0(class("NSMutableAttributedString"), sel("alloc")),
        sel("initWithString:attributes:"),
        str_to_ns(&padded),
        dict,
    ); // +1
    release(dict);

    let para = call0(class("NSMutableParagraphStyle"), sel("new")); // +1
    call1ll(para, sel("setAlignment:"), 1); // NSTextAlignmentCenter
    let para_key: Id = unsafe { NSParagraphStyleAttributeName };
    let kern_key: Id = unsafe { NSKernAttributeName };
    let range = NSRange {
        location: 0,
        length: padded.encode_utf16().count() as u64,
    };
    add_attr(s, para_key, para, range);
    release(para);
    let kern_val = call1f(class("NSNumber"), sel("numberWithDouble:"), kern);
    add_attr(
        s,
        kern_key,
        kern_val,
        NSRange {
            location: 0,
            length: 1,
        },
    );

    let size: CGSize = msg_send!(unsafe extern "C" fn(Id, Sel) -> CGSize, s, sel("size"));
    call1(button, sel("setAttributedTitle:"), s);
    release(s);

    // 预算已扣掉左右保底边距与圆点占位，x 最小就是 SIDE_PAD（不能再按 2pt 钳，否则满预算文本会被右移溢出）；
    // 「仅圆点」模式 title 为空、状态栏项收窄到 STATUS_WIDTH_DOT，圆点直接在窄项内居中
    let x = if text.is_empty() {
        ((m.width_dot - DOT_SIZE) / 2.0).max(0.0)
    } else {
        ((m.width - size.w) / 2.0).max(0.0)
    };

    if let Some(dot) = DOT_LAYER.get() {
        // 关掉隐式动画：文字是瞬时切换，圆点不能慢半拍滑过去
        call0(class("CATransaction"), sel("begin"));
        call1ll(class("CATransaction"), sel("setDisableActions:"), 1);
        let frame = CGRect {
            x,
            y: DOT_Y,
            w: DOT_SIZE,
            h: DOT_SIZE,
        };
        msg_send!(
            unsafe extern "C" fn(Id, Sel, CGRect),
            *dot as Id,
            sel("setFrame:"),
            frame
        );
        call0(class("CATransaction"), sel("commit"));
    }
}

#[repr(C)]
struct NSRange {
    location: u64,
    length: u64,
}

fn add_attr(s: Id, name: Id, value: Id, range: NSRange) {
    type AddAttrFn = unsafe extern "C" fn(Id, Sel, Id, Id, NSRange);
    let f: AddAttrFn = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe {
        f(s, sel("addAttribute:value:range:"), name, value, range);
    }
}

// 等宽标题 + 指定区间基线偏移（用于动作项里的 ↗：SF Mono 箭头字形偏高，需下移对齐中文；
// 版本号由 ACTION_TABS[1] 的左对齐 tab 定位到 610pt，而非右对齐）
pub fn set_action_title(item: Id, text: &str, size: f64, tabs: MenuTabs) {
    let _pool = AutoreleasePool::new();
    let attrs = cached_attrs(&ACTION_ATTRS, tabs.action, size);
    let attr_str = call2(
        call0(class("NSMutableAttributedString"), sel("alloc")),
        sel("initWithString:attributes:"),
        str_to_ns(text),
        attrs,
    ); // +1
    if let Some(byte_pos) = text.find('↗') {
        let range = NSRange {
            location: text[..byte_pos].encode_utf16().count() as u64,
            length: '↗'.len_utf16() as u64,
        };
        let value = call1f(class("NSNumber"), sel("numberWithDouble:"), -1.0);
        let key: Id = unsafe { NSBaselineOffsetAttributeName };
        add_attr(attr_str, key, value, range);
    }
    call1(item, sel("setAttributedTitle:"), attr_str);
    release(attr_str);
}

// 给菜单项设置等宽字体 + 固定 tab stops（按像素定位列，中英混排也精确对齐）
pub fn set_monospace_title(item: Id, text: &str, size: f64, tabs: MenuTabs) {
    let attrs = cached_attrs(&TABLE_ATTRS, tabs.table, size);
    set_title_with_attrs(item, text, attrs);
}

pub fn set_mem_title(item: Id, text: &str, size: f64, tabs: MenuTabs) {
    let attrs = cached_attrs(&BOARD_ATTRS, tabs.board, size);
    set_title_with_attrs(item, text, attrs);
}

// 详情子菜单行：按 SUB_TABS 对齐进程名 / PID / CPU / 内存
pub fn set_sub_title(item: Id, text: &str, size: f64, tabs: MenuTabs) {
    let attrs = cached_attrs(&SUB_ATTRS, tabs.sub, size);
    set_title_with_attrs(item, text, attrs);
}

// 按菜单等宽字体实测文本宽度（pt），与 truncate_menu_text 同字体口径
pub fn menu_text_width(text: &str, size: f64) -> f64 {
    let _pool = AutoreleasePool::new();
    let attrs = status_attrs(mono_font(size)); // +1
    let w = status_measure(text, attrs);
    release(attrs);
    w
}

// 按菜单等宽字体实测宽度截断文本（超长进程名用省略号），保证不会冲破列 tabStop
fn truncate_menu_text_uncached(text: &str, max_width: f64, size: f64) -> String {
    let _pool = AutoreleasePool::new();
    let attrs = status_attrs(mono_font(size)); // +1
    if status_measure(text, attrs) <= max_width {
        release(attrs);
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix: String = chars[..mid].iter().collect();
        if status_measure(&format!("{prefix}…"), attrs) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    release(attrs);
    let prefix: String = chars[..lo].iter().collect();
    format!("{prefix}…")
}

// 按 (文本, max_width, size) 缓存截断结果，避免菜单展开时逐行重复建池与约 6 次 sizeWithAttributes:
// 桶键含最大宽度与字号位，字号变化自动隔离；语言差异体现为文本内容不同。单桶条目有界。
const TRUNC_CACHE_MAX: usize = 512;
const TRUNC_BUCKET_MAX: usize = 64;
type TruncBucket = HashMap<Box<str>, String>;
type TruncCacheKey = (u64, u64);
struct TruncCacheState {
    buckets: HashMap<TruncCacheKey, TruncBucket>,
    hits: HashMap<TruncCacheKey, u64>, // 命中次数：固定热桶命中高，突发临时桶命中低
    seq: HashMap<TruncCacheKey, u64>,  // 创建序号，同命中次数时淘汰较旧的桶
    next_seq: u64,
}
static TRUNC_CACHE: OnceLock<Mutex<TruncCacheState>> = OnceLock::new();

pub fn truncate_menu_text(text: &str, max_width: f64, size: f64) -> String {
    // 宽度量化到 1pt 向上取整（调用方已预留 8pt 误差余量）：突发按比例分配产生的浮点宽度只落进有限桶
    let width = max_width.ceil().max(0.0);
    let bucket = (width.to_bits(), size.to_bits());
    let cache = TRUNC_CACHE.get_or_init(|| {
        Mutex::new(TruncCacheState {
            buckets: HashMap::new(),
            hits: HashMap::new(),
            seq: HashMap::new(),
            next_seq: 0,
        })
    });
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let hit = guard
            .buckets
            .get(&bucket)
            .and_then(|m| m.get(text))
            .cloned();
        if let Some(res) = hit {
            *guard.hits.entry(bucket).or_default() += 1;
            return res;
        }
        // 桶已存在但文本未命中：同样算一次桶使用
        if guard.buckets.contains_key(&bucket) {
            *guard.hits.entry(bucket).or_default() += 1;
        }
    }
    let out = truncate_menu_text_uncached(text, width, size);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.buckets.contains_key(&bucket) {
        while guard.buckets.len() >= TRUNC_BUCKET_MAX {
            let victim = guard
                .buckets
                .keys()
                .min_by_key(|k| {
                    (
                        guard.hits.get(k).copied().unwrap_or(0),
                        guard.seq.get(k).copied().unwrap_or(0),
                    )
                })
                .copied();
            match victim {
                Some(k) => {
                    guard.buckets.remove(&k);
                    guard.hits.remove(&k);
                    guard.seq.remove(&k);
                }
                None => break,
            }
        }
        let seq = guard.next_seq;
        guard.seq.insert(bucket, seq);
        guard.next_seq = seq + 1;
        *guard.hits.entry(bucket).or_default() += 1;
    }
    let map = guard.buckets.entry(bucket).or_default();
    if map.len() >= TRUNC_CACHE_MAX {
        map.clear();
    }
    map.insert(text.into(), out.clone());
    out
}

// 字体与属性字典按字号缓存：菜单每 tick 更新约 30~50 个标题，
// 之前每次都重建 font/tabs/paragraphStyle 是主要热点。
// 缓存值为 +1 长期持有（仅主线程访问，进程生命周期内不释放），命中直接复用。
static TABLE_ATTRS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
static BOARD_ATTRS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
static ACTION_ATTRS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
static SUB_ATTRS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
static FONTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();

fn create_font(size: f64) -> Id {
    unsafe {
        type FontFn = unsafe extern "C" fn(Id, Sel, f64, f64) -> Id;
        let font_fn: FontFn = std::mem::transmute(objc_msgSend as *const ());
        let font = font_fn(
            class("NSFont"),
            sel("monospacedSystemFontOfSize:weight:"),
            size,
            0.0,
        ); // autoreleased
        call0(font, sel("retain"))
    }
}

// 返回 +1 且由 FONTS 长期持有的字体对象
fn mono_font(size: f64) -> Id {
    let key = size.to_bits();
    let cache = FONTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&p) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return p as Id;
    }
    let font = create_font(size); // +1
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let p = *guard.entry(key).or_insert(font as usize);
    if p != font as usize {
        release(font);
    }
    p as Id
}

// 构建 +1 属性字典（font + paragraphStyle），tab stops 按像素定位列；
// 字体由 mono_font 长期持有（字典会 retain），这里不释放
fn create_attrs(locations: &[f64], size: f64) -> Id {
    let _pool = AutoreleasePool::new();
    unsafe {
        let font = mono_font(size);
        let mut tabs: Vec<Id> = Vec::with_capacity(locations.len());
        for &loc in locations {
            type TabFn = unsafe extern "C" fn(Id, Sel, isize, f64, Id) -> Id;
            let tab_fn: TabFn = std::mem::transmute(objc_msgSend as *const ());
            tabs.push(tab_fn(
                call0(class("NSTextTab"), sel("alloc")),
                sel("initWithTextAlignment:location:options:"),
                0,
                loc,
                std::ptr::null_mut(),
            ));
        }
        type ArrFn = unsafe extern "C" fn(Id, Sel, *const Id, usize) -> Id;
        let arr_fn: ArrFn = std::mem::transmute(objc_msgSend as *const ());
        let tab_array = arr_fn(
            class("NSArray"),
            sel("arrayWithObjects:count:"),
            tabs.as_ptr(),
            tabs.len(),
        ); // autoreleased，retain 了各 tab
        for tab in &tabs {
            release(*tab);
        }

        let para = call0(class("NSMutableParagraphStyle"), sel("new")); // +1
        call1(para, sel("setTabStops:"), tab_array);

        // 可变字典逐个设置，避开 variadic 多参数
        let dict = call0(class("NSMutableDictionary"), sel("new")); // +1
        call2(dict, sel("setObject:forKey:"), font, NSFontAttributeName);
        call2(
            dict,
            sel("setObject:forKey:"),
            para,
            NSParagraphStyleAttributeName,
        );
        release(para);
        dict
    }
}

// 返回 +1 且由缓存（TABLE_ATTRS / BOARD_ATTRS / ACTION_ATTRS）长期持有的属性字典
fn cached_attrs(which: &OnceLock<Mutex<HashMap<u64, usize>>>, locations: &[f64], size: f64) -> Id {
    let key = size.to_bits();
    let cache = which.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&p) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return p as Id;
    }
    let attrs = create_attrs(locations, size); // +1
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let p = *guard.entry(key).or_insert(attrs as usize);
    if p != attrs as usize {
        release(attrs);
    }
    p as Id
}

// 隐藏列切换后数据列/看板三栏/底部动作行 tabStops 均会改变，
// 清空三张属性缓存并逐个 release 旧字典，避免 cached_attrs 仅按字号命中时复用旧 tabStops
pub fn clear_table_attrs_cache() {
    let _pool = AutoreleasePool::new();
    for cell in [&TABLE_ATTRS, &BOARD_ATTRS, &ACTION_ATTRS] {
        let Some(cell) = cell.get() else {
            continue;
        };
        let old = std::mem::take(&mut *cell.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, p) in old {
            release(p as Id);
        }
    }
}

// 复用缓存的属性字典：每次只新建 NSString 与 NSAttributedString
fn set_title_with_attrs(item: Id, text: &str, attrs: Id) {
    let _pool = AutoreleasePool::new();
    let attr_str = call2(
        call0(class_c(c"NSAttributedString"), sel_c(c"alloc")),
        sel_c(c"initWithString:attributes:"),
        str_to_ns(text),
        attrs,
    ); // +1
    call1(item, sel_c(c"setAttributedTitle:"), attr_str);
    release(attr_str);
}

// 图标预处理（裁掉自带阴影 + 统一圆角，mono 时去饱和），返回 +1 NSImage；由 gray_shim.m 处理 ObjC ABI
extern "C" {
    fn xm_prepare_icon(image: Id, size: f64, mono: i32) -> Id;
}

pub fn prepare_icon(image: Id, size: f64, mono: bool) -> Option<Id> {
    let p = unsafe { xm_prepare_icon(image, size, if mono { 1 } else { 0 }) };
    if p.is_null() {
        None
    } else {
        Some(p)
    }
}

// 警告色 NSColor 静态单例（+1 长期持有），避免每次嫌疑行重绘都新建颜色对象
static WARN_COLOR: OnceLock<usize> = OnceLock::new();

fn warn_color() -> Id {
    if let Some(&p) = WARN_COLOR.get() {
        return p as Id;
    }
    let _pool = AutoreleasePool::new();
    let color: Id = msg_send!(
        unsafe extern "C" fn(Id, Sel, f64, f64, f64, f64) -> Id,
        class("NSColor"),
        sel("colorWithRed:green:blue:alpha:"),
        0.72f64,
        0.22f64,
        0.14f64,
        1.0f64
    );
    let retained = call0(color, sel("retain")); // +1，进程生命周期内不释放
    if WARN_COLOR.set(retained as usize).is_err() {
        release(retained);
    }
    *WARN_COLOR.get().unwrap() as Id
}

// 应用行：在名称列前插入应用图标（NSTextAttachment），后续列的 tabStops 保持不变
pub fn set_app_title(
    item: Id,
    text: &str,
    size: f64,
    icon: Option<Id>,
    warn: bool,
    tabs: MenuTabs,
) {
    let _pool = AutoreleasePool::new();
    let attrs = cached_attrs(&TABLE_ATTRS, tabs.table, size);
    let attr_str = call2(
        call0(class_c(c"NSMutableAttributedString"), sel_c(c"alloc")),
        sel_c(c"initWithString:attributes:"),
        str_to_ns(text),
        attrs,
    ); // +1
    if let Some(icon) = icon {
        // 名称列位于第一个 \t 之后；NSMutableAttributedString 的索引按 UTF-16 计
        // 前面的进度条含多字节字符（如 ▰），不能直接拿 UTF-8 字节偏移
        if let Some(pos) = text.find('\t') {
            let insert_at = text[..pos].encode_utf16().count() as u64 + 1;
            let attachment = call0(class("NSTextAttachment"), sel("new")); // +1
            call1(attachment, sel("setImage:"), icon);
            let icon_str = call1(
                class("NSAttributedString"),
                sel("attributedStringWithAttachment:"),
                attachment,
            );
            release(attachment); // attributedString 已 retain，释放 new 的 +1 避免每次渲染泄漏
            let gap_str = call2(
                call0(class_c(c"NSAttributedString"), sel_c(c"alloc")),
                sel_c(c"initWithString:attributes:"),
                str_to_ns(" "),
                attrs,
            ); // +1
            let prefix = call0(class_c(c"NSMutableAttributedString"), sel_c(c"new")); // +1
            call1(prefix, sel("appendAttributedString:"), icon_str);
            call1(prefix, sel("appendAttributedString:"), gap_str);
            release(gap_str);
            // 附件默认以基线为底边，16pt 图标相对 13pt 文字偏高；下移 3pt 与文字视觉居中
            let baseline: Id = unsafe { NSBaselineOffsetAttributeName };
            add_attr(
                prefix,
                baseline,
                call1f(class("NSNumber"), sel("numberWithDouble:"), -3.0),
                NSRange {
                    location: 0,
                    length: 1,
                },
            );
            type InsertFn = unsafe extern "C" fn(Id, Sel, Id, u64);
            let insert: InsertFn = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
            unsafe {
                insert(
                    attr_str,
                    sel("insertAttributedString:atIndex:"),
                    prefix,
                    insert_at,
                );
            }
            release(prefix);
        }
    }
    if warn {
        // 卡顿嫌疑行用低饱和深红提示（比 systemOrangeColor 对比度高、不晃眼），不占列宽、不动 tab 对齐
        let color = warn_color();
        let len: u64 = msg_send!(
            unsafe extern "C" fn(Id, Sel) -> u64,
            attr_str,
            sel("length")
        );
        let key: Id = unsafe { NSForegroundColorAttributeName };
        add_attr(
            attr_str,
            key,
            color,
            NSRange {
                location: 0,
                length: len,
            },
        );
    }
    call1(item, sel_c(c"setAttributedTitle:"), attr_str);
    release(attr_str);
}

// initWithFrame: 传 CGRect 按值（非指针），返回 +1 对象
pub fn init_with_frame(receiver: Id, selector: Sel, frame: CGRect) -> Id {
    type F = unsafe extern "C" fn(Id, Sel, CGRect) -> Id;
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, frame) }
}

// 创建 NSTextField 子视图（显示表头文字），返回 +1 对象
pub fn make_label_with_size(text: &str, frame: CGRect, size: f64) -> Id {
    let _pool = AutoreleasePool::new();
    let tf = call0(class("NSTextField"), sel("alloc"));
    let tf = init_with_frame(tf, sel("initWithFrame:"), frame);
    call1(tf, sel("setStringValue:"), str_to_ns(text));
    call_bool(tf, sel("setBezeled:"), 0);
    call_bool(tf, sel("setDrawsBackground:"), 0);
    call_bool(tf, sel("setEditable:"), 0);
    call_bool(tf, sel("setSelectable:"), 0);
    call1(tf, sel("setFont:"), mono_font(size));
    tf
}

// 查询对象是否为指定类（或其子类）的实例；obj 为空或类不存在返回 false
pub fn is_kind_of_class(obj: Id, class_name: &str) -> bool {
    if obj.is_null() {
        return false;
    }
    let cls = class(class_name);
    if cls.is_null() {
        return false;
    }
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id) -> i8,
        obj,
        sel("isKindOfClass:"),
        cls
    ) != 0
}

// NSString -> Rust String（obj 为 nil 或不是 NSString 时返回 None）
pub fn ns_to_string(obj: Id) -> Option<String> {
    if obj.is_null() || !is_kind_of_class(obj, "NSString") {
        return None;
    }
    let c = call0(obj, sel("UTF8String")) as *const c_char;
    if c.is_null() {
        return None;
    }
    unsafe {
        std::ffi::CStr::from_ptr(c)
            .to_str()
            .ok()
            .map(|s| s.to_owned())
    }
}

// XML plist 解析 helper（供 diskutil -plist 输出使用；返回 +1 字典，调用方 release）
pub fn plist_dict_from_bytes(bytes: &[u8]) -> Id {
    let _pool = AutoreleasePool::new();
    let data: Id = msg_send!(
        unsafe extern "C" fn(Id, Sel, *const u8, usize) -> Id,
        class("NSData"),
        sel("dataWithBytes:length:"),
        bytes.as_ptr(),
        bytes.len()
    );
    if data.is_null() {
        return std::ptr::null_mut();
    }
    // NSPropertyListFormat 是 NSUInteger（64 位 8 字节），不能用 u32 否则栈被写坏
    let mut fmt: u64 = 0;
    let dict: Id = msg_send!(
        unsafe extern "C" fn(Id, Sel, Id, u64, *mut u64, *mut Id) -> Id,
        class("NSPropertyListSerialization"),
        sel("propertyListWithData:options:format:error:"),
        data,
        0u64,
        &mut fmt,
        std::ptr::null_mut::<Id>()
    );
    if dict.is_null() || !is_kind_of_class(dict, "NSDictionary") {
        return std::ptr::null_mut();
    }
    call0(dict, sel("retain"))
}

fn plist_object(dict: Id, key: &str) -> Id {
    if dict.is_null() {
        return std::ptr::null_mut();
    }
    msg_send!(
        unsafe extern "C" fn(Id, Sel, Id) -> Id,
        dict,
        sel("objectForKey:"),
        str_to_ns(key)
    )
}

pub fn plist_string(dict: Id, key: &str) -> Option<String> {
    let _pool = AutoreleasePool::new();
    ns_to_string(plist_object(dict, key))
}

pub fn plist_i64(dict: Id, key: &str) -> Option<i64> {
    let _pool = AutoreleasePool::new();
    let obj = plist_object(dict, key);
    if obj.is_null() || !is_kind_of_class(obj, "NSNumber") {
        return None;
    }
    Some(msg_send!(
        unsafe extern "C" fn(Id, Sel) -> i64,
        obj,
        sel("longLongValue")
    ))
}

pub fn plist_dict_value(dict: Id, key: &str) -> Id {
    let _pool = AutoreleasePool::new();
    let obj = plist_object(dict, key);
    if obj.is_null() || !is_kind_of_class(obj, "NSDictionary") {
        return std::ptr::null_mut();
    }
    call0(obj, sel("retain"))
}

// NSUserDefaults 读写（偏好设置，持久化到应用域 plist）
pub fn defaults_string(key: &str) -> Option<String> {
    let _pool = AutoreleasePool::new();
    let defaults = call0(class("NSUserDefaults"), sel("standardUserDefaults"));
    let obj = call1(defaults, sel("objectForKey:"), str_to_ns(key));
    ns_to_string(obj)
}

// 写入偏好（NSUserDefaults 自动持久化，无需 synchronize）
pub fn defaults_set_string(key: &str, value: &str) {
    let _pool = AutoreleasePool::new();
    let defaults = call0(class("NSUserDefaults"), sel("standardUserDefaults"));
    call2(
        defaults,
        sel("setObject:forKey:"),
        str_to_ns(value),
        str_to_ns(key),
    );
}

// 设置视图的悬停提示（状态栏按钮 tooltip）
pub fn set_tooltip(view: Id, text: &str) {
    let _pool = AutoreleasePool::new();
    call1_void(view, sel("setToolTip:"), str_to_ns(text));
}

// 写入系统剪贴板（纯文本）
pub fn set_clipboard(text: &str) {
    let _pool = AutoreleasePool::new();
    type VoidFn = unsafe extern "C" fn(Id, Sel);
    let clear: VoidFn = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let pb = call0(class("NSPasteboard"), sel("generalPasteboard"));
    if pb.is_null() {
        return;
    }
    unsafe { clear(pb, sel("clearContents")) };
    call2(
        pb,
        sel("setString:forType:"),
        str_to_ns(text),
        str_to_ns("public.utf8-plain-text"),
    );
}

// 调整状态栏项长度（「仅圆点」模式收窄占位，其余模式固定 STATUS_WIDTH）
pub fn set_status_item_length(item: Id, width: f64) {
    type F = unsafe extern "C" fn(Id, Sel, f64);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(item, sel("setLength:"), width) };
}

// 返回 +1 NSMenuItem
pub fn new_menu_item(title: &str) -> Id {
    let _pool = AutoreleasePool::new();
    let item = call0(class("NSMenuItem"), sel("alloc"));
    call3(
        item,
        sel("initWithTitle:action:keyEquivalent:"),
        str_to_ns(title),
        std::ptr::null_mut(),
        str_to_ns(""),
    )
}

// BOOL 参数消息（setBezeled: 等）
pub fn call_bool(receiver: Id, selector: Sel, value: i8) {
    type F = unsafe extern "C" fn(Id, Sel, i8);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, value) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_dict_from_bytes_parses_simple_plist() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>SMARTStatus</key><string>Verified</string>
<key>SolidState</key><true/>
<key>ParentWholeDisk</key><string>disk0</string>
<key>PERCENTAGE_USED</key><integer>12</integer>
</dict></plist>"#;
        let dict = plist_dict_from_bytes(xml);
        assert!(!dict.is_null());
        assert_eq!(
            plist_string(dict, "SMARTStatus").as_deref(),
            Some("Verified")
        );
        assert_eq!(
            plist_string(dict, "ParentWholeDisk").as_deref(),
            Some("disk0")
        );
        assert_eq!(plist_i64(dict, "PERCENTAGE_USED"), Some(12));
        release(dict);
    }

    #[test]
    fn set_status_text_keeps_text() {
        let _app = call0(class("NSApplication"), sel("sharedApplication"));
        let btn = call0(class("NSButton"), sel("new"));
        set_status_text(
            btn,
            "Safari 12%",
            crate::layout::STATUS_FONT_SIZE_MAX,
            crate::layout::STATUS_METRICS,
        );
        let att = call0(btn, sel("attributedTitle"));
        assert_eq!(
            ns_to_string(call0(att, sel("string"))).as_deref(),
            Some(" Safari 12%")
        );
        release(btn);
    }

    #[test]
    fn set_app_title_embeds_attachment() {
        let _g = crate::layout::test_layout_lock();
        let _pool = AutoreleasePool::new();
        let _app = call0(class("NSApplication"), sel("sharedApplication"));
        let text = "▰▰▰▰▰\tActivity Monitor\t12.3%\t100M\t2p\t-\t-";
        let item = new_menu_item(text);
        let icon = crate::appmeta::icon_for_bundle(
            "/System/Applications/Utilities/Activity Monitor.app",
            crate::config::IconStyle::Color,
        );
        set_app_title(item, text, 13.0, icon, false, crate::layout::menu_tabs());
        let att = call0(item, sel("attributedTitle"));
        assert!(!att.is_null());
        let s = ns_to_string(call0(att, sel("string"))).unwrap_or_default();
        if icon.is_some() {
            assert!(
                s.contains("\t\u{FFFC} Activity Monitor\t12.3%"),
                "got: {s:?}"
            );
        } else {
            assert_eq!(s, text);
        }
        release(item);
    }

    #[test]
    fn prepare_icon_returns_scaled_image() {
        let _app = call0(class("NSApplication"), sel("sharedApplication"));
        let raw = call1(
            call0(class("NSWorkspace"), sel("sharedWorkspace")),
            sel("iconForFile:"),
            str_to_ns("/System/Applications/Utilities/Activity Monitor.app"),
        );
        if raw.is_null() {
            return;
        }
        for mono in [false, true] {
            let Some(icon) = prepare_icon(raw, 16.0, mono) else {
                panic!("icon preparation failed (mono={mono})");
            };
            #[repr(C)]
            struct NSSize {
                w: f64,
                h: f64,
            }
            let size: NSSize =
                msg_send!(unsafe extern "C" fn(Id, Sel) -> NSSize, icon, sel("size"));
            assert_eq!((size.w, size.h), (16.0, 16.0));
            release(icon);
        }
    }

    #[test]
    fn ns_to_string_rejects_non_string() {
        let _pool = AutoreleasePool::new();
        assert_eq!(ns_to_string(std::ptr::null_mut()), None);
        let num = call1f(class("NSNumber"), sel("numberWithDouble:"), 1.0);
        assert_eq!(ns_to_string(num), None);
        assert_eq!(ns_to_string(str_to_ns("ok")).as_deref(), Some("ok"));
    }

    #[test]
    fn truncate_status_name_at_uses_measured_pixel_width() {
        let m = crate::layout::STATUS_METRICS;
        let (min, max) = (m.font_min, m.font_max);
        // 短名放得下：原样返回，不加省略号
        assert_eq!(truncate_status_name_at("A", " 50%", max, m), "A 50%");
        // 超长名：截断后保留后缀、带省略号，且实测宽度不超过预算
        let long = "AnExtremelyLongApplicationNameThatCannotFit";
        let size = fit_font_size(&format!("{long} 100%"), m);
        let out = truncate_status_name_at(long, " 100%", size, m);
        assert!(out.ends_with("… 100%"));
        assert!(out.len() < long.len() + 6);
        assert!((min..=max).contains(&size), "size {}", size);
        let _pool = AutoreleasePool::new();
        let attrs = status_attrs(status_font(size));
        assert!(status_measure(&out, attrs) <= status_text_budget(m));
        release(attrs);
        // 中文名同样按实测宽度截断
        let zh_size = fit_font_size("活动监视器测试应用名称 42%", m);
        assert!(
            truncate_status_name_at("活动监视器测试应用名称", " 42%", zh_size, m)
                .ends_with("… 42%")
        );
    }

    #[test]
    fn rotation_font_size_is_integer_and_fits_all_candidates() {
        let m = crate::layout::STATUS_METRICS;
        let names = ["A", "Safari"];
        let size = fit_rotation_font_size(&names, m);
        assert_eq!(size.fract(), 0.0);
        assert!((m.font_min..=m.font_max).contains(&size));
        let _pool = AutoreleasePool::new();
        let attrs = status_attrs(status_font(size));
        for name in &names {
            assert!(status_measure(&format!("{name} 100%"), attrs) <= status_text_budget(m));
        }
        release(attrs);
        assert!(fit_rotation_font_size(&["AnExtremelyLongApplicationNameForTesting"], m) < size);
    }

    #[test]
    fn truncate_status_name_at_keeps_suffix() {
        let m = crate::layout::STATUS_METRICS;
        assert_eq!(truncate_status_name_at("A", " 50%", 12.0, m), "A 50%");
        let out = truncate_status_name_at(
            "AnExtremelyLongApplicationNameForTesting",
            " 100%",
            m.font_min,
            m,
        );
        assert!(out.ends_with("… 100%"));
    }

    #[test]
    fn truncate_menu_text_cache_is_bounded_and_consistent() {
        let bucket = (
            crate::layout::SUB_NAME_MAX_W.ceil().to_bits(),
            13.0f64.to_bits(),
        );
        for i in 0..(TRUNC_CACHE_MAX + 40) {
            let name = format!("ProcessName{i}VeryLongSuffix");
            assert_eq!(
                truncate_menu_text(&name, crate::layout::SUB_NAME_MAX_W, 13.0),
                truncate_menu_text_uncached(&name, crate::layout::SUB_NAME_MAX_W, 13.0)
            );
        }
        // 大量不同宽度桶只淘汰最旧桶，固定热桶（子菜单名宽）保留
        for w in 100..180 {
            truncate_menu_text("EvictProbeVeryLongProcessName", w as f64, 13.0);
        }
        let guard = TRUNC_CACHE.get().unwrap().lock().unwrap();
        assert!(guard.buckets.len() <= TRUNC_BUCKET_MAX);
        assert!(guard.hits.len() == guard.buckets.len());
        assert!(guard.seq.len() == guard.buckets.len());
        assert!(guard.buckets.contains_key(&bucket), "热桶应保留");
        assert!(guard.buckets[&bucket].len() <= TRUNC_CACHE_MAX);
    }

    #[test]
    fn font_size_scales_with_text_length() {
        let m = crate::layout::STATUS_METRICS;
        let (min, max) = (m.font_min, m.font_max);
        // 短文本放大到上限，长文本缩到下限，中等长度落在区间内
        assert_eq!(fit_font_size("A 50%", m), max);
        assert_eq!(
            fit_font_size("AnExtremelyLongApplicationNameThatCannotFit 100%", m),
            min
        );
        let t = "Microsoft Edge 2%";
        let mid = fit_font_size(t, m);
        assert!((min..=max).contains(&mid), "size {}", mid);
        // 选定字号下整段文本一定不超过预算
        assert!(measure_at_size(t, mid) <= status_text_budget(m));
        // 字号越小宽度越小（单调性）
        assert!(measure_at_size("WorkBuddy 40%", min) < measure_at_size("WorkBuddy 40%", max));
    }
}
