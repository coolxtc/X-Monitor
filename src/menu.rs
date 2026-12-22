// AppKit 菜单栏菜单（纯 FFI）：动态注册 target 类处理点击。
// stateful：持有同一个 NSMenu，update 只改 item title，让展开中的菜单实时重绘。

use crate::objc::{self, call0, call1, class, sel, Id};
use crate::sampler::{Snapshot, HEADER_PREFIX, MORE_PREFIX, OPEN_ACTIVITY, QUIT_SELF, SEP};
use std::ffi::c_void;

// 表头列位置（与 objc.rs 的 tabStops 一一对应）：bar / name / CPU / 内存 / 进程 / 网络 / 磁盘
// 列 x = 数据行 tabStops + 26px 补偿：
// 数据行用 setAttributedTitle（菜单栏 text 区有左缩进），表头用 setView（AppKit 重置 view origin），
// 故偏移必须加在每个 cell 的相对 x 上（实测 26px 才与数据列对齐）
const HEADER_COLS: [(f64, f64); 6] = [
    (75.0, 193.0),  // 应用
    (279.0, 69.0),  // CPU
    (359.0, 59.0),  // 内存
    (429.0, 55.0),  // 进程
    (495.0, 55.0),  // 网络
    (561.0, 59.0),  // 磁盘
];

static HEADER_LABELS: std::sync::OnceLock<std::sync::Mutex<[usize; 6]>> = std::sync::OnceLock::new();

// 空 action：让菜单项可激活，避免 NSMenuItem 无 action 时被系统渲染成灰色
extern "C" fn noop(_this: Id, _cmd: *const c_void, _sender: Id) {}

// 自定义 HeaderCellView.mouseDown: — 拦截点击，菜单不消失，按点击的列直接设置排序键
extern "C" fn header_cell_mouse_down(this: Id, _cmd: *const c_void, _event: Id) {
    unsafe {
        let ivar = objc::class_getInstanceVariable(
            objc::object_getClass(this),
            c"col".as_ptr(),
        );
        if !ivar.is_null() {
            let col = objc::object_getIvar(this, ivar) as usize;
            if let Some(key) = crate::sampler::SortKey::from_index(col) {
                crate::sampler::set_sort_key(key);
                // 用当前缓存数据立即重排 + 刷新菜单，不等下次采样
                crate::refresh_after_sort();
            }
        }
        if let Some(labels) = HEADER_LABELS.get() {
            let labels = *labels.lock().unwrap();
            let texts = crate::sampler::header_labels();
            for (i, &label) in labels.iter().enumerate() {
                if label != 0 {
                    call1(label as Id, sel("setStringValue:"), objc::str_to_ns(&texts[i]));
                }
            }
        }
    }
}

fn register_header_cell_class() -> Id {
    unsafe {
        let superclass = class("NSView") as *const c_void;
        let name = std::ffi::CString::new("XMonHeaderCellView").unwrap();
        let cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
        objc::class_addIvar(cls, c"col".as_ptr(), 8, 3, c"q".as_ptr());
        objc::class_addMethod(
            cls,
            sel("mouseDown:"),
            std::mem::transmute(header_cell_mouse_down as extern "C" fn(Id, *const c_void, Id)),
            c"v@:@".as_ptr(),
        );
        objc::objc_registerClassPair(cls);
        cls as Id
    }
}

// 打开活动监视器
extern "C" fn open_activity(_this: Id, _cmd: *const c_void, _sender: Id) {
    let _ = std::process::Command::new("/usr/bin/open")
        .args(["-a", "Activity Monitor"])
        .spawn();
}

// 退出 X-Monitor 自身
extern "C" fn quit_self(_this: Id, _cmd: *const c_void, _sender: Id) {
    unsafe {
        let app = call0(class("NSApplication"), sel("sharedApplication"));
        call1(app, sel("terminate:"), std::ptr::null_mut());
    }
}

// 点击应用子菜单的退出按钮：从 sender (NSMenuItem) 取 representedObject (NSNumber pid)
extern "C" fn quit_app(_this: Id, _cmd: *const c_void, sender: Id) {
    unsafe {
        let obj = call0(sender, sel("representedObject"));
        if obj.is_null() {
            return;
        }
        let pid = objc::call_int_msg(obj, sel("intValue"));
        if pid > 1 {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .spawn();
        }
    }
}

fn register_target_class() -> Id {
    unsafe {
        let superclass = class("NSObject") as *const c_void;
        let name = std::ffi::CString::new("XMonTarget").unwrap();
        let cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
        objc::class_addMethod(
            cls,
            sel("quitApp:"),
            std::mem::transmute(quit_app as extern "C" fn(Id, *const c_void, Id)),
            c"v@:@".as_ptr(),
        );
        objc::class_addMethod(
            cls,
            sel("noop:"),
            std::mem::transmute(noop as extern "C" fn(Id, *const c_void, Id)),
            c"v@:@".as_ptr(),
        );
        objc::class_addMethod(
            cls,
            sel("openActivity:"),
            std::mem::transmute(open_activity as extern "C" fn(Id, *const c_void, Id)),
            c"v@:@".as_ptr(),
        );
        objc::class_addMethod(
            cls,
            sel("quitSelf:"),
            std::mem::transmute(quit_self as extern "C" fn(Id, *const c_void, Id)),
            c"v@:@".as_ptr(),
        );
        objc::objc_registerClassPair(cls);
        let instance = call0(cls as Id, sel("alloc"));
        call0(instance, sel("init"))
    }
}

pub struct MenuBuilder {
    target: Id,
    target_responds: bool,
    menu: Option<Id>,
    items: Vec<(Id, f64)>, // (NSMenuItem, font size)
}

unsafe impl Send for MenuBuilder {}

// 从带前缀的 line 提取 (显示文本, action)
fn parse_line(line: &str) -> (&str, objc::Sel) {
    if line == OPEN_ACTIVITY {
        ("打开活动监视器 ↗", sel("openActivity:"))
    } else if line == QUIT_SELF {
        ("退出 X-Monitor", sel("quitSelf:"))
    } else if let Some(rest) = line.strip_prefix(MORE_PREFIX) {
        (rest, sel("noop:"))
    } else if let Some(rest) = line.strip_prefix(HEADER_PREFIX) {
        (rest, sel("noop:"))
    } else {
        (line, sel("noop:"))
    }
}

fn is_mem_line(line: &str) -> bool {
    // 内存/电池/存储看板都用同一套三栏 tabStops
    line.starts_with("内存压力:")
        || line.starts_with("\t物理内存:")
        || line.starts_with("\t已使用内存:")
        || line.starts_with("\t已缓存文件:")
        || line.starts_with("\t已用交换:")
        || line.starts_with("电池:")
        || line.starts_with("最大容量:")
        || line.starts_with("储存:")
}

impl MenuBuilder {
    pub fn new() -> Self {
        let target = register_target_class();
        unsafe {
            let responds = objc::class_respondsToSelector(
                objc::object_getClass(target),
                sel("quitApp:"),
            );
            Self {
                target,
                target_responds: responds,
                menu: None,
                items: Vec::new(),
            }
        }
    }

    pub fn selftest(&self) -> bool {
        self.target_responds
    }

    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    fn make_quit_item(&self, pid: i32, name: &str) -> Id {
        unsafe {
            let title = format!("退出 {}", name);
            let item = objc::new_menu_item(&title);
            objc::set_monospace_title(item, &title, 13.0);
            let num = objc::call_int_to_obj(class("NSNumber"), sel("numberWithInt:"), pid);
            call1(item, sel("setRepresentedObject:"), num);
            call1(item, sel("setTarget:"), self.target);
            objc::call_with_sel(item, sel("setAction:"), sel("quitApp:"));
            item
        }
    }

    fn attach_submenu(&self, item: Id, app: &crate::sampler::AppStat) {
        unsafe {
            if app.main_pid <= 1 || !self.target_responds {
                return;
            }
            let submenu = call0(class("NSMenu"), sel("new"));
            for (cpu, _rss, comm) in &app.tops {
                let text = format!("{}  {:.1}%", comm, cpu);
                let sub_item = objc::new_menu_item(&text);
                objc::set_monospace_title(sub_item, &text, 13.0);
                call1(sub_item, sel("setTarget:"), self.target);
                objc::call_with_sel(sub_item, sel("setAction:"), sel("noop:"));
                call1(submenu, sel("addItem:"), sub_item);
            }
            call1(submenu, sel("addItem:"), call0(class("NSMenuItem"), sel("separatorItem")));
            let quit = self.make_quit_item(app.main_pid, &app.name);
            call1(submenu, sel("addItem:"), quit);
            objc::call_obj_msg(item, sel("setSubmenu:"), submenu);
        }
    }

    /// 首次构建菜单。返回要设到 statusItem 的 NSMenu。
    pub fn build(&mut self, snap: &Snapshot) -> Id {
        unsafe {
            let menu = call0(class("NSMenu"), sel("new"));
            let lines = snap.render_lines();
            let mut items = Vec::new();
            let cell_cls = register_header_cell_class();

            for (i, line) in lines.iter().enumerate() {
                if line == SEP {
                    call1(menu, sel("addItem:"), call0(class("NSMenuItem"), sel("separatorItem")));
                    continue;
                }
                let footer = line == OPEN_ACTIVITY || line == QUIT_SELF;
                let is_compact = i == 0
                    || footer
                    || line.starts_with("共 ")
                    || line.starts_with("内存压力")
                    || line == "内存详情"
                    || line == "电池状态"
                    || line.starts_with("电池:")
                    || line.starts_with("电源:")
                    || line.starts_with("最大容量:")
                    || line.starts_with("循环次数:")
                    || line.starts_with("温度:");
                let size = 13.0;
                let (text, action) = parse_line(line);
                let item = objc::new_menu_item(text);

                if line.starts_with(HEADER_PREFIX) {
                    // 表头容器：整行拦截点击（点空白也不关菜单）
                    // 注意：setView: 后 AppKit 会重置 view 的 origin，
                    // 所以对齐偏移加在每个 cell 的相对 x 上（见 HEADER_COLS）
                    let container = objc::init_with_frame(
                        call0(cell_cls as Id, sel("alloc")),
                        sel("initWithFrame:"),
                        objc::CGRect { x: 0.0, y: 0.0, w: 660.0, h: 20.0 },
                    );
                    let ivar = objc::class_getInstanceVariable(cell_cls as Id, c"col".as_ptr());
                    objc::object_setIvar(container, ivar, 0usize as Id);
                    let texts = crate::sampler::header_labels();
                    let mut labels = [0usize; 6];
                    for (idx, &(x, w)) in HEADER_COLS.iter().enumerate() {
                        let frame = objc::CGRect { x, y: 0.0, w, h: 20.0 };
                        let cell = objc::init_with_frame(
                            call0(cell_cls as Id, sel("alloc")),
                            sel("initWithFrame:"),
                            frame,
                        );
                        // idx: 0=应用(不排序) 1=CPU 2=内存 3=进程 4=网络 5=磁盘
                        objc::object_setIvar(cell, ivar, idx as usize as Id);
                        // label 在 cell 内部，坐标相对 cell（0,0），不能再用绝对 x
                        let label = objc::make_label_with_size(
                            &texts[idx],
                            objc::CGRect { x: 0.0, y: 0.0, w, h: 20.0 },
                            13.0,
                        );
                        objc::call_obj_msg(cell, sel("addSubview:"), label);
                        objc::call_obj_msg(container, sel("addSubview:"), cell);
                        labels[idx] = label as usize;
                    }
                    let _ = HEADER_LABELS.set(std::sync::Mutex::new(labels));
                    objc::call_obj_msg(item, sel("setView:"), container);
                } else if is_mem_line(line) {
                    objc::set_mem_title(item, text, 13.0);
                } else {
                    objc::set_monospace_title(item, text, size);
                }
                call1(item, sel("setTarget:"), self.target);
                objc::call_with_sel(item, sel("setAction:"), action);
                call1(menu, sel("addItem:"), item);
                items.push((item, size));
            }
            self.menu = Some(menu);
            self.items = items;
            self.update(snap); // 挂子菜单
            menu
        }
    }

    /// 更新现有菜单项的标题 + 子菜单。展开中的菜单会实时重绘。
    pub fn update(&self, snap: &Snapshot) {
        unsafe {
            let lines = snap.render_lines();
            let mut data_idx = 0;
            for line in &lines {
                if line == SEP {
                    continue;
                }
                if data_idx >= self.items.len() {
                    break;
                }
                let (item, size) = self.items[data_idx];
                data_idx += 1;
                let (text, _action) = parse_line(line);
                if line.starts_with(HEADER_PREFIX) {
                    // 表头 view 独立更新各列 label
                    if let Some(labels) = HEADER_LABELS.get() {
                        let labels = *labels.lock().unwrap();
                        let texts = crate::sampler::header_labels();
                        for (i, &label) in labels.iter().enumerate() {
                            if label != 0 {
                                call1(label as Id, sel("setStringValue:"), objc::str_to_ns(&texts[i]));
                            }
                        }
                    }
                } else if is_mem_line(line) {
                    objc::set_mem_title(item, text, 13.0);
                } else {
                    objc::set_monospace_title(item, text, size);
                }
                // 更新 app 行的子菜单
                let limit = if crate::sampler::show_all() { snap.apps.len() } else { 14 };
                if let Some(app) = snap.apps.iter().take(limit).find(|a| text.contains(&a.name)) {
                    self.attach_submenu(item, app);
                }
            }
        }
    }
}
