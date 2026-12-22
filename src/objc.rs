// Objective-C runtime 最小 FFI：只声明用到的函数与类型。

use crate::layout;
use std::ffi::{c_char, c_void};

pub type Id = *mut c_void;
pub type Sel = *const c_void;
pub type Cls = *const c_void;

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
    pub fn class_addMethod(cls: Cls, name: Sel, imp: extern "C" fn(), types: *const c_char) -> bool;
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

pub fn sel(name: &str) -> Sel {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { sel_registerName(c.as_ptr()) }
}

pub fn class(name: &str) -> Id {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { objc_getClass(c.as_ptr()) }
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
    let c = std::ffi::CString::new(s).unwrap();
    let cls = class("NSString");
    msg_send!(
        unsafe extern "C" fn(Id, Sel, *const c_char) -> Id,
        cls,
        sel("stringWithUTF8String:"),
        c.as_ptr()
    )
}

pub fn call0(receiver: Id, selector: Sel) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel) -> Id, receiver, selector)
}

pub fn call1(receiver: Id, selector: Sel, arg: Id) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel, Id) -> Id, receiver, selector, arg)
}

pub fn call1f(receiver: Id, selector: Sel, arg: f64) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel, f64) -> Id, receiver, selector, arg)
}

pub fn call1ll(receiver: Id, selector: Sel, arg: i64) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel, i64) -> Id, receiver, selector, arg)
}

pub fn call2(receiver: Id, selector: Sel, a: Id, b: Id) -> Id {
    msg_send!(unsafe extern "C" fn(Id, Sel, Id, Id) -> Id, receiver, selector, a, b)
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

pub fn call_int_msg(receiver: Id, selector: Sel) -> i32 {
    msg_send!(unsafe extern "C" fn(Id, Sel) -> i32, receiver, selector)
}

pub fn call_i64_msg(receiver: Id, selector: Sel) -> i64 {
    msg_send!(unsafe extern "C" fn(Id, Sel) -> i64, receiver, selector)
}

pub fn call_int_to_obj(receiver: Id, selector: Sel, value: i32) -> Id {
    msg_send!(
        unsafe extern "C" fn(Id, Sel, i32) -> Id,
        receiver,
        selector,
        value
    )
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: Id;
    static NSParagraphStyleAttributeName: Id;
    static NSForegroundColorAttributeName: Id;
}

// 状态栏标题：首字符「●」单独一段，按 on 控制透明度（亮/灭），占位宽度不变；
// 文字沿用 button 当前字体，其余文字走系统默认前景色。
pub fn set_status_title(button: Id, text: &str, on: bool) {
    let _pool = AutoreleasePool::new();
    let mut chars = text.char_indices();
    let (_, dot_ch) = match chars.next() {
        Some(v) => v,
        None => return,
    };
    let split = dot_ch.len_utf8();
    let font = call0(button, sel("font"));
    let font_key: Id = unsafe { NSFontAttributeName };
    let color_key: Id = unsafe { NSForegroundColorAttributeName };

    let text_dict = call0(class("NSMutableDictionary"), sel("new")); // +1
    let dot_dict = call0(class("NSMutableDictionary"), sel("new")); // +1
    if !font.is_null() {
        call2(text_dict, sel("setObject:forKey:"), font, font_key);
        call2(dot_dict, sel("setObject:forKey:"), font, font_key);
    }
    let base = call0(class("NSColor"), sel("labelColor"));
    let dot_color = if on {
        base
    } else {
        call1f(base, sel("colorWithAlphaComponent:"), 0.0)
    };
    call2(
        dot_dict,
        sel("setObject:forKey:"),
        dot_color,
        color_key,
    );

    let dot = call2(
        call0(class("NSAttributedString"), sel("alloc")),
        sel("initWithString:attributes:"),
        str_to_ns(&text[..split]),
        dot_dict,
    ); // +1
    let rest = call2(
        call0(class("NSAttributedString"), sel("alloc")),
        sel("initWithString:attributes:"),
        str_to_ns(&text[split..]),
        text_dict,
    ); // +1
    let result = call1(
        call0(class("NSMutableAttributedString"), sel("alloc")),
        sel("initWithAttributedString:"),
        dot,
    ); // +1
    call1(result, sel("appendAttributedString:"), rest);
    call1(button, sel("setAttributedTitle:"), result);

    release(result);
    release(rest);
    release(dot);
    release(dot_dict);
    release(text_dict);
}

// 给菜单项设置等宽字体 + 固定 tab stops（按像素定位列，中英混排也精确对齐）
pub fn set_monospace_title(item: Id, text: &str, size: f64) {
    let attrs = cached_attrs(&TABLE_ATTRS, &layout::TABLE_TABS, size);
    set_title_with_attrs(item, text, attrs);
}

pub fn set_mem_title(item: Id, text: &str, size: f64) {
    let attrs = cached_attrs(&BOARD_ATTRS, &layout::BOARD_TABS, size);
    set_title_with_attrs(item, text, attrs);
}

// 字体与属性字典（font + paragraphStyle）全局只构建一次：
// 菜单每 tick 更新约 30~50 个标题，之前每次都重建 font/tabs/paragraphStyle 是主要热点。
// 对象为 +1 长期持有，只在主线程访问，进程生命周期内不释放。
static TABLE_ATTRS: std::sync::OnceLock<(u64, usize)> = std::sync::OnceLock::new();
static BOARD_ATTRS: std::sync::OnceLock<(u64, usize)> = std::sync::OnceLock::new();
static FONT: std::sync::OnceLock<(u64, usize)> = std::sync::OnceLock::new();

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

fn mono_font(size: f64) -> Id {
    let bits = size.to_bits();
    match FONT.get_or_init(|| (bits, create_font(size) as usize)) {
        &(b, p) if b == bits => p as Id,
        // 非常规尺寸不缓存（调用方处于 AutoreleasePool 内）
        _ => create_font(size),
    }
}

// 构建 +1 属性字典（font + paragraphStyle），tab stops 按像素定位列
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
        call2(dict, sel("setObject:forKey:"), para, NSParagraphStyleAttributeName);
        release(para);
        dict
    }
}

fn cached_attrs(
    cell: &std::sync::OnceLock<(u64, usize)>,
    locations: &[f64],
    size: f64,
) -> Id {
    let bits = size.to_bits();
    match cell.get_or_init(|| (bits, create_attrs(locations, size) as usize)) {
        &(b, p) if b == bits => p as Id,
        _ => create_attrs(locations, size),
    }
}

// 复用缓存的属性字典：每次只新建 NSString 与 NSAttributedString
fn set_title_with_attrs(item: Id, text: &str, attrs: Id) {
    let _pool = AutoreleasePool::new();
    let attr_str = call2(
        call0(class("NSAttributedString"), sel("alloc")),
        sel("initWithString:attributes:"),
        str_to_ns(text),
        attrs,
    ); // +1
    call1(item, sel("setAttributedTitle:"), attr_str);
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

// NSString -> Rust String（obj 为 nil 或无 UTF-8 内容时返回 None）
pub fn ns_to_string(obj: Id) -> Option<String> {
    if obj.is_null() {
        return None;
    }
    let c = call0(obj, sel("UTF8String")) as *const c_char;
    if c.is_null() {
        return None;
    }
    unsafe { std::ffi::CStr::from_ptr(c).to_str().ok().map(|s| s.to_owned()) }
}

// NSUserDefaults 读写（偏好设置，持久化到应用域 plist）
pub fn defaults_string(key: &str) -> Option<String> {
    let _pool = AutoreleasePool::new();
    let defaults = call0(class("NSUserDefaults"), sel("standardUserDefaults"));
    let obj = call1(defaults, sel("objectForKey:"), str_to_ns(key));
    ns_to_string(obj)
}

// 系统首选语言（BCP 47，如 "zh-Hans-CN"）；AppKit 未加载时返回 None
pub fn defaults_set_string(key: &str, value: &str) {
    let _pool = AutoreleasePool::new();
    let defaults = call0(class("NSUserDefaults"), sel("standardUserDefaults"));
    call2(defaults, sel("setObject:forKey:"), str_to_ns(value), str_to_ns(key));
    call0(defaults, sel("synchronize"));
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
    fn set_status_title_keeps_text_for_both_blink_states() {
        let _app = call0(class("NSApplication"), sel("sharedApplication"));
        let btn = call0(class("NSButton"), sel("new"));
        set_status_title(btn, "● Safari 12%", true);
        let att = call0(btn, sel("attributedTitle"));
        assert_eq!(
            ns_to_string(call0(att, sel("string"))).as_deref(),
            Some("● Safari 12%")
        );
        // 灭态只是透明度变化，字符串与占位不变，保证闪烁时文字不位移
        set_status_title(btn, "● Safari 12%", false);
        let att = call0(btn, sel("attributedTitle"));
        assert_eq!(
            ns_to_string(call0(att, sel("string"))).as_deref(),
            Some("● Safari 12%")
        );
        release(btn);
    }
}
