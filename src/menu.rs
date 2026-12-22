// AppKit 菜单栏菜单（纯 FFI）：动态注册 target 类处理点击。
// stateful：持有同一个 NSMenu，update 只改 item title / 子项文本，让展开中的菜单实时重绘。

use crate::autostart;
use crate::config::{self, Settings};
use crate::i18n::{tr, Lang, Msg};
use crate::layout;
use crate::objc::{self, call0, call1, class, sel, AutoreleasePool, Id};
use crate::sampler::{AppStat, Row, RowAction, Snapshot};
use std::ffi::c_void;

const FONT_SIZE: f64 = 13.0;
const SIGTERM: i32 = 15;

// 设置子菜单项 tag
const TAG_BATTERY: i64 = 1;
const TAG_STORAGE: i64 = 2;
const TAG_AUTOSTART: i64 = 3;
const TAG_LANG_ZH: i64 = 4;
const TAG_LANG_EN: i64 = 5;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

// 空 action：让菜单项可激活，避免 NSMenuItem 无 action 时被系统渲染成灰色
extern "C" fn noop(_this: Id, _cmd: *const c_void, _sender: Id) {}

// 把 extern "C" fn(Id, _cmd, sender) 转成 class_addMethod 需要的无类型 IMP
fn imp(f: extern "C" fn(Id, *const c_void, Id)) -> extern "C" fn() {
    unsafe { std::mem::transmute::<extern "C" fn(Id, *const c_void, Id), extern "C" fn()>(f) }
}

fn clear_submenu(item: Id) {
    call1(item, sel("setSubmenu:"), std::ptr::null_mut());
}

// 自定义 HeaderCellView.mouseDown: — 拦截点击，菜单不消失，按点击的列直接设置排序键
extern "C" fn header_cell_mouse_down(this: Id, _cmd: *const c_void, _event: Id) {
    unsafe {
        let cls = objc::object_getClass(this);
        let ivar = objc::class_getInstanceVariable(cls, c"col".as_ptr());
        if !ivar.is_null() {
            let offset = objc::ivar_getOffset(ivar) as usize;
            let col = *((this as *const u8).add(offset) as *const i64) as usize;
            if let Some(key) = crate::sampler::SortKey::from_index(col) {
                crate::sampler::click_header(key);
                // 用当前缓存数据立即重排 + 刷新菜单（update 内会同步刷新表头箭头）
                crate::refresh_after_sort();
            }
        }
    }
}

// 幂等：类已注册则直接复用，避免重复 objc_allocateClassPair 返回 NULL 后继续操作崩溃
fn register_header_cell_class() -> Id {
    unsafe {
        let existing = objc::objc_getClass(c"XMonHeaderCellView".as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let superclass = class("NSView") as *const c_void;
        let name = std::ffi::CString::new("XMonHeaderCellView").unwrap();
        let cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
        objc::class_addIvar(cls, c"col".as_ptr(), 8, 3, c"q".as_ptr());
        objc::class_addMethod(
            cls,
            sel("mouseDown:"),
            imp(header_cell_mouse_down),
            c"v@:@".as_ptr(),
        );
        objc::objc_registerClassPair(cls);
        cls as Id
    }
}

// 设置子菜单统一入口：读 sender tag 分发，改配置后由 main 重建菜单
extern "C" fn settings_action(_this: Id, _cmd: *const c_void, sender: Id) {
    let tag = objc::call_i64_msg(sender, sel("tag"));
    let cur = config::settings();
    match tag {
        TAG_BATTERY => {
            config::set_show_battery(!cur.show_battery);
        }
        TAG_STORAGE => {
            config::set_show_storage(!cur.show_storage);
        }
        TAG_AUTOSTART => {
            autostart::set_enabled(!autostart::is_enabled());
        }
        TAG_LANG_ZH => {
            config::set_lang(Lang::Zh);
        }
        TAG_LANG_EN => {
            config::set_lang(Lang::En);
        }
        _ => return,
    }
    crate::on_settings_changed();
}

// 打开活动监视器（等待 open 退出，避免残留僵尸进程）
extern "C" fn open_activity(_this: Id, _cmd: *const c_void, _sender: Id) {
    let _ = std::process::Command::new("/usr/bin/open")
        .args(["-a", "Activity Monitor"])
        .status();
}

// NSMenuDelegate 回调：只做状态通知，刷新/调频由 main 统一处理
extern "C" fn menu_will_open(_this: Id, _cmd: *const c_void, _menu: Id) {
    crate::on_menu_open();
}

extern "C" fn menu_did_close(_this: Id, _cmd: *const c_void, _menu: Id) {
    crate::on_menu_close();
}

// 退出 X-Monitor 自身
extern "C" fn quit_self(_this: Id, _cmd: *const c_void, _sender: Id) {
    let app = call0(class("NSApplication"), sel("sharedApplication"));
    call1(app, sel("terminate:"), std::ptr::null_mut());
}

// 点击应用子菜单的退出按钮：从 sender (NSMenuItem) 取 representedObject (NSNumber pid)
extern "C" fn quit_app(_this: Id, _cmd: *const c_void, sender: Id) {
    let obj = call0(sender, sel("representedObject"));
    if obj.is_null() {
        return;
    }
    let pid = objc::call_int_msg(obj, sel("intValue"));
    if pid > 1 {
        // 直接 kill(2)，不 fork 子进程
        unsafe { kill(pid, SIGTERM) };
    }
}

fn register_target_class() -> Id {
    unsafe {
        let mut cls = objc::objc_getClass(c"XMonTarget".as_ptr());
        if cls.is_null() {
            let superclass = class("NSObject") as *const c_void;
            let name = std::ffi::CString::new("XMonTarget").unwrap();
            let new_cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
            objc::class_addMethod(new_cls, sel("quitApp:"), imp(quit_app), c"v@:@".as_ptr());
            objc::class_addMethod(new_cls, sel("noop:"), imp(noop), c"v@:@".as_ptr());
            objc::class_addMethod(
                new_cls,
                sel("openActivity:"),
                imp(open_activity),
                c"v@:@".as_ptr(),
            );
            objc::class_addMethod(new_cls, sel("quitSelf:"), imp(quit_self), c"v@:@".as_ptr());
            objc::class_addMethod(
                new_cls,
                sel("settingsAction:"),
                imp(settings_action),
                c"v@:@".as_ptr(),
            );
            // NSMenuDelegate：跟踪菜单展开状态（展开时提频到 1s，关闭时停止重建菜单）
            objc::class_addMethod(
                new_cls,
                sel("menuWillOpen:"),
                imp(menu_will_open),
                c"v@:@".as_ptr(),
            );
            objc::class_addMethod(
                new_cls,
                sel("menuDidClose:"),
                imp(menu_did_close),
                c"v@:@".as_ptr(),
            );
            objc::objc_registerClassPair(new_cls);
            cls = new_cls as Id;
        }
        let instance = call0(cls, sel("alloc"));
        call0(instance, sel("init"))
    }
}

// 某个应用行已建好的子菜单缓存：用于内容未变时只刷新 CPU 文本，不替换 submenu
struct SubmenuState {
    main_pid: i32,
    names: Vec<String>, // tops 的 comm 列表（决定子项数量/顺序）
    items: Vec<Id>,     // tops 子项指针（由 submenu 持有，随 submenu 一起失效）
}

// 设置子项的 NSMenuItem 指针（由设置子菜单持有），用于同步勾选状态
struct SettingsItems {
    battery: Id,
    storage: Id,
    autostart: Id,
    lang_zh: Id,
    lang_en: Id,
}

pub struct MenuBuilder {
    target: Id,
    target_responds: bool,
    menu: Option<Id>,
    items: Vec<Id>,
    header_labels: Vec<usize>, // 表头 NSTextField 指针（由 header view 持有）
    submenus: Vec<Option<SubmenuState>>, // 与 items 等长，仅 App 行有值
    settings_items: Option<SettingsItems>,
}

// 把 +1 的 item 交给 menu（menu 会 retain），随后释放本地持有
fn add_item(menu: Id, item: Id) {
    call1(menu, sel("addItem:"), item);
    objc::release(item);
}

impl MenuBuilder {
    pub fn new() -> Self {
        let target = register_target_class();
        let responds = unsafe {
            objc::class_respondsToSelector(objc::object_getClass(target), sel("quitApp:"))
        };
        Self {
            target,
            target_responds: responds,
            menu: None,
            items: Vec::new(),
            header_labels: Vec::new(),
            submenus: Vec::new(),
            settings_items: None,
        }
    }

    pub fn selftest(&self) -> bool {
        self.target_responds
    }

    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    fn refresh_header_labels(&self) {
        let _pool = AutoreleasePool::new();
        let texts = crate::sampler::header_labels(config::settings().lang);
        for (i, &label) in self.header_labels.iter().enumerate() {
            if label != 0 {
                if let Some(text) = texts.get(i) {
                    call1(label as Id, sel("setStringValue:"), objc::str_to_ns(text));
                }
            }
        }
    }

    // 返回 +1 NSMenuItem
    fn make_quit_item(&self, pid: i32, name: &str) -> Id {
        let _pool = AutoreleasePool::new();
        let lang = config::settings().lang;
        let title = format!("{} {}", tr(lang, Msg::QuitVerb), name);
        let item = objc::new_menu_item(&title);
        objc::set_monospace_title(item, &title, FONT_SIZE);
        let num = objc::call_int_to_obj(class("NSNumber"), sel("numberWithInt:"), pid);
        call1(item, sel("setRepresentedObject:"), num);
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("quitApp:") as Id);
        item
    }

    // 设置子项：带 tag 的可勾选菜单项，返回 +1
    fn make_settings_item(&self, title: &str, tag: i64) -> Id {
        let _pool = AutoreleasePool::new();
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, FONT_SIZE);
        objc::call1ll(item, sel("setTag:"), tag);
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("settingsAction:") as Id);
        item
    }

    // 构建设置子菜单：返回 +1 NSMenu 与各子项指针
    fn build_settings_submenu(&self, cfg: &Settings) -> (Id, SettingsItems) {
        let _pool = AutoreleasePool::new();
        let lang = cfg.lang;
        let submenu = call0(class("NSMenu"), sel("new")); // +1

        let battery = self.make_settings_item(tr(lang, Msg::ShowBattery), TAG_BATTERY);
        add_item(submenu, battery);
        let storage = self.make_settings_item(tr(lang, Msg::ShowStorage), TAG_STORAGE);
        add_item(submenu, storage);

        let sep = call0(class("NSMenuItem"), sel("separatorItem"));
        call1(submenu, sel("addItem:"), sep);

        let autostart_item = self.make_settings_item(tr(lang, Msg::LaunchAtLogin), TAG_AUTOSTART);
        if !autostart::available() {
            objc::call_bool(autostart_item, sel("setEnabled:"), 0);
        }
        add_item(submenu, autostart_item);

        let sep = call0(class("NSMenuItem"), sel("separatorItem"));
        call1(submenu, sel("addItem:"), sep);

        // 语言分组标题（禁用，不可点）
        let heading_title = tr(lang, Msg::Language);
        let heading = objc::new_menu_item(heading_title);
        objc::set_monospace_title(heading, heading_title, FONT_SIZE);
        objc::call_bool(heading, sel("setEnabled:"), 0);
        add_item(submenu, heading);
        let lang_zh = self.make_settings_item("简体中文", TAG_LANG_ZH);
        add_item(submenu, lang_zh);
        let lang_en = self.make_settings_item("English", TAG_LANG_EN);
        add_item(submenu, lang_en);

        (
            submenu,
            SettingsItems {
                battery,
                storage,
                autostart: autostart_item,
                lang_zh,
                lang_en,
            },
        )
    }

    // 同步设置子菜单勾选状态（菜单展开时调用，覆盖系统设置里被外部改动的登录项状态）
    pub fn sync_settings(&self, cfg: &Settings) {
        let items = match &self.settings_items {
            Some(i) => i,
            None => return,
        };
        let states = [
            (items.battery, cfg.show_battery),
            (items.storage, cfg.show_storage),
            (items.autostart, autostart::is_enabled()),
            (items.lang_zh, cfg.lang == Lang::Zh),
            (items.lang_en, cfg.lang == Lang::En),
        ];
        for (item, on) in states {
            let state: i64 = if on { 1 } else { 0 };
            objc::call1ll(item, sel("setState:"), state);
        }
    }

    // 新建应用子菜单，返回 +1 NSMenu 与 tops 子项指针
    fn build_submenu(&self, app: &AppStat) -> (Id, Vec<Id>) {
        let _pool = AutoreleasePool::new();
        let submenu = call0(class("NSMenu"), sel("new")); // +1
        let mut top_items = Vec::with_capacity(app.tops.len());
        for (cpu, _rss, comm) in &app.tops {
            let text = format!("{}  {:.1}%", comm, cpu);
            let sub_item = objc::new_menu_item(&text);
            objc::set_monospace_title(sub_item, &text, FONT_SIZE);
            call1(sub_item, sel("setTarget:"), self.target);
            call1(sub_item, sel("setAction:"), sel("noop:") as Id);
            add_item(submenu, sub_item);
            top_items.push(sub_item);
        }
        let sep = call0(class("NSMenuItem"), sel("separatorItem"));
        call1(submenu, sel("addItem:"), sep);
        let quit = self.make_quit_item(app.main_pid, &app.name);
        add_item(submenu, quit);
        (submenu, top_items)
    }

    // 同步某个应用行的子菜单：结构未变只刷新文本；结构变化才重建并替换 submenu
    fn sync_submenu(&mut self, slot: usize, item: Id, app: &AppStat) {
        if app.main_pid <= 1 || !self.target_responds {
            clear_submenu(item);
            self.submenus[slot] = None;
            return;
        }
        if let Some(state) = &self.submenus[slot] {
            let same = state.main_pid == app.main_pid
                && state.names.len() == app.tops.len()
                && state
                    .names
                    .iter()
                    .zip(&app.tops)
                    .all(|(name, (_, _, comm))| name == comm);
            if same {
                for ((cpu, _, comm), &sub_item) in app.tops.iter().zip(&state.items) {
                    let text = format!("{}  {:.1}%", comm, cpu);
                    objc::set_monospace_title(sub_item, &text, FONT_SIZE);
                }
                return;
            }
        }
        let (submenu, top_items) = self.build_submenu(app);
        call1(item, sel("setSubmenu:"), submenu);
        objc::release(submenu);
        self.submenus[slot] = Some(SubmenuState {
            main_pid: app.main_pid,
            names: app.tops.iter().map(|(_, _, comm)| comm.clone()).collect(),
            items: top_items,
        });
    }

    /// 首次构建菜单。返回 +1 NSMenu（调用方 setMenu: 后需 release）。
    pub fn build(&mut self, snap: &Snapshot) -> Id {
        unsafe {
            let _pool = AutoreleasePool::new();
            let menu = call0(class("NSMenu"), sel("new")); // +1
            // target 实例与进程同生命周期，作为 delegate 弱引用安全
            call1(menu, sel("setDelegate:"), self.target);
            let rows = snap.render_rows();
            let mut items = Vec::new();
            let mut submenus = Vec::new();
            let mut header_labels = Vec::new();
            let mut settings_state: Option<SettingsItems> = None;
            let cell_cls = register_header_cell_class();

            for row in &rows {
                if let Row::Sep = row {
                    let sep = call0(class("NSMenuItem"), sel("separatorItem"));
                    call1(menu, sel("addItem:"), sep);
                    continue;
                }
                let item = objc::new_menu_item(row.text()); // +1
                let mut sub_state: Option<SubmenuState> = None;
                match row {
                    Row::Header(_) => {
                        // 表头容器：整行拦截点击（点空白也不关菜单）
                        // 注意：setView: 后 AppKit 会重置 view 的 origin，
                        // 所以对齐偏移加在每个 cell 的相对 x 上（见 layout::COLUMNS）
                        let ivar = objc::class_getInstanceVariable(cell_cls, c"col".as_ptr());
                        let offset = objc::ivar_getOffset(ivar) as usize;
                        let set_col = |obj: Id, v: i64| {
                            *((obj as *mut u8).add(offset) as *mut i64) = v;
                        };
                        let container = objc::init_with_frame(
                            call0(cell_cls, sel("alloc")),
                            sel("initWithFrame:"),
                            objc::CGRect { x: 0.0, y: 0.0, w: 660.0, h: 20.0 },
                        ); // +1
                        set_col(container, 0);
                        let texts = crate::sampler::header_labels(snap.settings.lang);
                        let mut labels = Vec::with_capacity(layout::COLUMNS.len());
                        for (idx, col) in layout::COLUMNS.iter().enumerate() {
                            let frame = objc::CGRect { x: col.x, y: 0.0, w: col.w, h: 20.0 };
                            let cell = objc::init_with_frame(
                                call0(cell_cls, sel("alloc")),
                                sel("initWithFrame:"),
                                frame,
                            ); // +1
                            set_col(cell, idx as i64);
                            // label 在 cell 内部，坐标相对 cell（0,0），不能再用绝对 x
                            let label = objc::make_label_with_size(
                                &texts[idx],
                                objc::CGRect { x: 0.0, y: 0.0, w: col.w, h: 20.0 },
                                FONT_SIZE,
                            ); // +1
                            call1(cell, sel("addSubview:"), label);
                            objc::release(label);
                            call1(container, sel("addSubview:"), cell);
                            objc::release(cell);
                            labels.push(label as usize);
                        }
                        header_labels = labels;
                        call1(item, sel("setView:"), container);
                        objc::release(container);
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::App { idx, text } => {
                        if let Some(app) = snap.apps.get(*idx) {
                            if app.main_pid > 1 && self.target_responds {
                                let (submenu, top_items) = self.build_submenu(app);
                                call1(item, sel("setSubmenu:"), submenu);
                                objc::release(submenu);
                                sub_state = Some(SubmenuState {
                                    main_pid: app.main_pid,
                                    names: app.tops.iter().map(|(_, _, c)| c.clone()).collect(),
                                    items: top_items,
                                });
                            }
                        }
                        objc::set_monospace_title(item, text, FONT_SIZE);
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Mem(text) => {
                        objc::set_mem_title(item, text, FONT_SIZE);
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Text(text) => {
                        objc::set_monospace_title(item, text, FONT_SIZE);
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Settings(_) => {
                        let (submenu, state) = self.build_settings_submenu(&snap.settings);
                        objc::set_monospace_title(item, row.text(), FONT_SIZE);
                        call1(item, sel("setSubmenu:"), submenu);
                        objc::release(submenu);
                        settings_state = Some(state);
                    }
                    Row::Action { text, action } => {
                        objc::set_monospace_title(item, text, FONT_SIZE);
                        call1(item, sel("setTarget:"), self.target);
                        let action_sel = match action {
                            RowAction::OpenActivity => sel("openActivity:"),
                            RowAction::QuitSelf => sel("quitSelf:"),
                        };
                        call1(item, sel("setAction:"), action_sel as Id);
                    }
                    Row::Sep => unreachable!(),
                }
                add_item(menu, item);
                items.push(item);
                submenus.push(sub_state);
            }
            self.menu = Some(menu);
            self.items = items;
            self.header_labels = header_labels;
            self.submenus = submenus;
            self.settings_items = settings_state;
            self.sync_settings(&snap.settings);
            menu
        }
    }

    /// 更新现有菜单项的标题 + 子菜单。展开中的菜单会实时重绘。
    pub fn update(&mut self, snap: &Snapshot) {
        let _pool = AutoreleasePool::new();
        if self.submenus.len() != self.items.len() {
            self.submenus.resize_with(self.items.len(), || None);
        }
        let rows = snap.render_rows();
        let mut idx = 0usize;
        for row in &rows {
            if let Row::Sep = row {
                continue;
            }
            let item = match self.items.get(idx) {
                Some(&item) => item,
                None => {
                    debug_assert!(false, "菜单行数多于构建时的菜单项数");
                    break;
                }
            };
            match row {
                Row::Sep => {}
                Row::Header(_) => self.refresh_header_labels(),
                Row::App { idx: app_idx, text } => {
                    objc::set_monospace_title(item, text, FONT_SIZE);
                    match snap.apps.get(*app_idx) {
                        Some(app) => self.sync_submenu(idx, item, app),
                        None => {
                            clear_submenu(item);
                            self.submenus[idx] = None;
                        }
                    }
                }
                Row::Mem(text) => {
                    clear_submenu(item);
                    self.submenus[idx] = None;
                    objc::set_mem_title(item, text, FONT_SIZE);
                }
                Row::Text(text) => {
                    clear_submenu(item);
                    self.submenus[idx] = None;
                    objc::set_monospace_title(item, text, FONT_SIZE);
                }
                Row::Settings(_) => {}
                Row::Action { text, .. } => {
                    clear_submenu(item);
                    self.submenus[idx] = None;
                    objc::set_monospace_title(item, text, FONT_SIZE);
                }
            }
            idx += 1;
        }
        debug_assert_eq!(idx, self.items.len(), "菜单行数与菜单项数不一致");
    }
}
