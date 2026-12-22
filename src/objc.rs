// Objective-C runtime 最小 FFI：只声明用到的函数与类型。

use std::ffi::{c_char, c_int, c_void};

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
    pub fn objc_msgSend(receiver: Id, selector: Sel, ...) -> Id;
    pub fn objc_allocateClassPair(superclass: Cls, name: *const c_char, extra_bytes: usize) -> Cls;
    pub fn class_addMethod(cls: Cls, name: Sel, imp: extern "C" fn(), types: *const c_char) -> bool;
    pub fn objc_registerClassPair(cls: Cls);
    pub fn class_getInstanceMethod(cls: Cls, name: Sel) -> *const c_void;
    pub fn method_getImplementation(method: *const c_void) -> *const c_void;
    pub fn class_respondsToSelector(cls: Cls, name: Sel) -> bool;
    pub fn object_setIvar(object: Id, ivar: *const c_void, value: Id);
    pub fn class_getInstanceVariable(cls: Cls, name: *const c_char) -> *const c_void;
    pub fn object_getIvar(object: Id, ivar: *const c_void) -> Id;
    pub fn class_addIvar(
        cls: Cls,
        name: *const c_char,
        size: usize,
        alignment: u8,
        types: *const c_char,
    ) -> bool;
}

pub fn sel(name: &str) -> Sel {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { sel_registerName(c.as_ptr()) }
}

pub fn class(name: &str) -> Id {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe { objc_getClass(c.as_ptr()) }
}

pub fn str_to_ns(s: &str) -> Id {
    let c = std::ffi::CString::new(s).unwrap();
    unsafe {
        let cls = class("NSString");
        let ns = objc_msgSend(cls, sel("alloc"));
        objc_msgSend(ns, sel("initWithUTF8String:"), c.as_ptr())
    }
}

pub fn call0(receiver: Id, selector: Sel) -> Id {
    unsafe { objc_msgSend(receiver, selector) }
}

pub fn call1(receiver: Id, selector: Sel, arg: Id) -> Id {
    unsafe { objc_msgSend(receiver, selector, arg) }
}

pub fn call1f(receiver: Id, selector: Sel, arg: f64) -> Id {
    unsafe { objc_msgSend(receiver, selector, arg) }
}

pub fn call1i(receiver: Id, selector: Sel, arg: c_int) -> Id {
    unsafe { objc_msgSend(receiver, selector, arg) }
}

pub fn call1ll(receiver: Id, selector: Sel, arg: i64) -> Id {
    unsafe { objc_msgSend(receiver, selector, arg) }
}

pub fn call2(receiver: Id, selector: Sel, a: Id, b: Id) -> Id {
    unsafe { objc_msgSend(receiver, selector, a, b) }
}

pub fn call3(receiver: Id, selector: Sel, a: Id, b: Id, c: Id) -> Id {
    unsafe { objc_msgSend(receiver, selector, a, b, c) }
}

pub fn call5(receiver: Id, selector: Sel, a: f64, b: Id, c: Sel, d: Id, e: i8) -> Id {
    // objc_msgSend 是 variadic，Rust 不允许传整数/scalar 给 variadic，
    // 故转成具体签名的函数指针再调用。
    type Fn5 = unsafe extern "C" fn(Id, Sel, f64, Id, Sel, Id, i8) -> Id;
    let f: Fn5 = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, a, b, c, d, e) }
}

// --- 带标量参数的消息：统一用 transmute 成具体签名 ---

pub fn call_int_msg(receiver: Id, selector: Sel) -> i32 {
    type F = unsafe extern "C" fn(Id, Sel) -> i32;
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

pub fn call_bool_msg(receiver: Id, selector: Sel, value: i8) {
    type F = unsafe extern "C" fn(Id, Sel, i8);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, value) }
}

pub fn call_int_to_obj(receiver: Id, selector: Sel, value: i32) -> Id {
    type F = unsafe extern "C" fn(Id, Sel, i32) -> Id;
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, value) }
}

pub fn call_void_i64(receiver: Id, selector: Sel, value: i64) {
    type F = unsafe extern "C" fn(Id, Sel, i64);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, value) }
}

pub fn call_with_sel(receiver: Id, selector: Sel, arg: Sel) {
    unsafe { objc_msgSend(receiver, selector, arg) };
}

pub fn call_obj_msg(receiver: Id, selector: Sel, arg: Id) {
    unsafe { objc_msgSend(receiver, selector, arg) };
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: Id;
    static NSParagraphStyleAttributeName: Id;
}

// 给菜单项设置等宽字体 + 固定 tab stops（按像素定位列，中英混排也精确对齐）
pub fn set_monospace_title(item: Id, text: &str, size: f64) {
    // 表格行：bar / name / CPU / 内存 / 进程 / 网络 / 磁盘（13pt 字号，列宽相应放大）
    set_title_with_tabs(item, text, size, &[0.0, 64.0, 268.0, 348.0, 418.0, 484.0, 550.0]);
}

pub fn set_mem_title(item: Id, text: &str, size: f64) {
    // 内存看板：左栏(压力) / 中栏(物理·已用·缓存·交换) / 右栏(App·联动·压缩)
    set_title_with_tabs(item, text, size, &[0.0, 230.0, 465.0]);
}

fn set_title_with_tabs(item: Id, text: &str, size: f64, locations: &[f64]) {
    unsafe {
        type FontFn = unsafe extern "C" fn(Id, Sel, f64, f64) -> Id;
        let font_fn: FontFn = std::mem::transmute(objc_msgSend as *const ());
        let font = font_fn(
            class("NSFont"),
            sel("monospacedSystemFontOfSize:weight:"),
            size,
            0.0,
        );

        let locations = locations;
        let mut tabs: Vec<Id> = Vec::new();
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
        );
        let para = call0(class("NSMutableParagraphStyle"), sel("new"));
        call_obj_msg(para, sel("setTabStops:"), tab_array);

        // 可变字典逐个设置，避开 variadic 多参数
        let dict = call0(class("NSMutableDictionary"), sel("new"));
        call2_obj(dict, sel("setObject:forKey:"), font, NSFontAttributeName);
        call2_obj(dict, sel("setObject:forKey:"), para, NSParagraphStyleAttributeName);

        let attr_str = call2(
            call0(class("NSAttributedString"), sel("alloc")),
            sel("initWithString:attributes:"),
            str_to_ns(text),
            dict,
        );
        call_obj_msg(item, sel("setAttributedTitle:"), attr_str);
    }
}

pub fn call2_obj(receiver: Id, selector: Sel, a: Id, b: Id) {
    unsafe { objc_msgSend(receiver, selector, a, b) };
}

// initWithFrame: 传 CGRect 按值（非指针）
pub fn init_with_frame(receiver: Id, selector: Sel, frame: CGRect) -> Id {
    type F = unsafe extern "C" fn(Id, Sel, CGRect) -> Id;
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, frame) }
}

// setFrame: 传 CGRect
pub fn set_frame(receiver: Id, selector: Sel, frame: CGRect) {
    type F = unsafe extern "C" fn(Id, Sel, CGRect);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, frame) }
}

// BOOL 参数消息（setBezeled: 等）
pub fn call_bool(receiver: Id, selector: Sel, value: i8) {
    type F = unsafe extern "C" fn(Id, Sel, i8);
    let f: F = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, value) };
}

// NSColor 系统色（class methods）
pub fn system_color(name: &str) -> Id {
    unsafe { call0(class("NSColor"), sel(name)) }
}

// 画圆角矩形填充：NSBezierPath bezierPathWithRoundedRect:cornerRadius: + setFill + fill
pub fn fill_rounded_rect(rect: CGRect, radius: f64, color: Id) {
    unsafe {
        type PathFn = unsafe extern "C" fn(Id, Sel, CGRect, f64) -> Id;
        let path_fn: PathFn = std::mem::transmute(objc_msgSend as *const ());
        let path = path_fn(
            class("NSBezierPath"),
            sel("bezierPathWithRoundedRect:cornerRadius:"),
            rect,
            radius,
        );
        unsafe { objc_msgSend(color, sel("setFill")); }
        unsafe { objc_msgSend(path, sel("fill")); }
    }
}

// 创建纯色条 view：用 NSTextField 设 backgroundColor，避免自定义 drawRect
pub fn make_color_bar(frame: CGRect, color: Id) -> Id {
    unsafe {
        let tf = call0(class("NSTextField"), sel("alloc"));
        let tf = init_with_frame(tf, sel("initWithFrame:"), frame);
        call_bool(tf, sel("setBezeled:"), 0);
        call_bool(tf, sel("setDrawsBackground:"), 1);
        call_bool(tf, sel("setEditable:"), 0);
        call1(tf, sel("setBackgroundColor:"), color);
        tf
    }
}

// 创建 NSTextField 子视图（显示表头文字）
pub fn make_label(text: &str, frame: CGRect) -> Id {
    make_label_with_size(text, frame, 11.0)
}

pub fn make_label_with_size(text: &str, frame: CGRect, size: f64) -> Id {
    unsafe {
        let tf = call0(class("NSTextField"), sel("alloc"));
        let tf = init_with_frame(tf, sel("initWithFrame:"), frame);
        call1(tf, sel("setStringValue:"), str_to_ns(text));
        call_bool(tf, sel("setBezeled:"), 0);
        call_bool(tf, sel("setDrawsBackground:"), 0);
        call_bool(tf, sel("setEditable:"), 0);
        call_bool(tf, sel("setSelectable:"), 0);
        type FontFn = unsafe extern "C" fn(Id, Sel, f64, f64) -> Id;
        let font_fn: FontFn = std::mem::transmute(objc_msgSend as *const ());
        let font = font_fn(class("NSFont"), sel("monospacedSystemFontOfSize:weight:"), size, 0.0);
        call1(tf, sel("setFont:"), font);
        tf
    }
}

pub fn new_menu_item(title: &str) -> Id {
    unsafe {
        let item = call0(class("NSMenuItem"), sel("alloc"));
        let item = call3(
            item,
            sel("initWithTitle:action:keyEquivalent:"),
            str_to_ns(title),
            std::ptr::null_mut(),
            str_to_ns(""),
        );
        item
    }
}
