// AppKit 菜单栏菜单（纯 FFI）：动态注册 target 类处理点击。
// stateful：持有同一个 NSMenu，update 只改 item title / 子项文本，让展开中的菜单实时重绘。

use crate::autostart;
use crate::config::{self, Settings, StatusMode};
use crate::i18n::{tr, Lang, Msg};
use crate::layout;
use crate::objc::{self, call0, call1, call1_void, class, sel, AutoreleasePool, Id};
use crate::sampler::{AppStat, Row, RowAction, Snapshot};
use std::ffi::c_void;
use std::process::Stdio;

pub(crate) const FONT_SIZE: f64 = 13.0;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

// 设置子菜单项 tag
const TAG_BATTERY: i64 = 1;
const TAG_STORAGE: i64 = 2;
const TAG_AUTOSTART: i64 = 3;
const TAG_LANG_ZH: i64 = 4;
const TAG_LANG_EN: i64 = 5;
const TAG_STATUS_ROTATE: i64 = 6;
const TAG_STATUS_CPU: i64 = 7;
const TAG_STATUS_MEM: i64 = 8;
const TAG_STATUS_DOT: i64 = 9;
const TAG_ALERT: i64 = 10;
// 告警规则子菜单项 tag（整机 CPU 阈值 / App CPU 阈值 / 冷却 / 泄漏观察哨）
// 选项值 70/75/80/90（覆盖默认 75 与用户已有 70）
const TAG_ALERT_CPU_70: i64 = 11;
const TAG_ALERT_CPU_75: i64 = 12;
const TAG_ALERT_CPU_80: i64 = 13;
const TAG_ALERT_CPU_90: i64 = 14;
// App CPU 阈值选项（单核口径百分比）
const TAG_ALERT_APP_CPU_100: i64 = 15;
const TAG_ALERT_APP_CPU_150: i64 = 16;
const TAG_ALERT_APP_CPU_200: i64 = 17;
const TAG_ALERT_APP_CPU_300: i64 = 18;
const TAG_ALERT_COOLDOWN_15: i64 = 19;
const TAG_ALERT_COOLDOWN_30: i64 = 20;
const TAG_ALERT_COOLDOWN_60: i64 = 21;
const TAG_LEAK_ALERT: i64 = 22;
// 应用图标开关与色调子菜单项 tag
const TAG_APP_ICONS: i64 = 23;
const TAG_ICON_COLOR: i64 = 24;
const TAG_ICON_MONO: i64 = 25;
// 轮播间隔子菜单项 tag
const TAG_ROTATE_5: i64 = 26;
const TAG_ROTATE_8: i64 = 27;
const TAG_ROTATE_12: i64 = 28;
// 合计行与卡顿分析显示开关
const TAG_SHOW_TOTALS: i64 = 29;
const TAG_SHOW_LAG_ANALYSIS: i64 = 30;
// 圆点呼吸动画开关（关闭后为静态圆点）
const TAG_DOT_BREATH: i64 = 31;
// 持续时长选项（秒）
const TAG_ALERT_FOR_10: i64 = 32;
const TAG_ALERT_FOR_20: i64 = 33;
const TAG_ALERT_FOR_30: i64 = 34;
const TAG_ALERT_FOR_60: i64 = 35;
// 持续告警重发间隔选项（分钟）
const TAG_ALERT_REPEAT_15: i64 = 36;
const TAG_ALERT_REPEAT_30: i64 = 37;
const TAG_ALERT_REPEAT_60: i64 = 38;
// 隐藏数据列子菜单项 tag
const TAG_HIDE_CPU: i64 = 40;
const TAG_HIDE_MEM: i64 = 42;
const TAG_HIDE_PROC: i64 = 43;
const TAG_HIDE_NET: i64 = 44;
const TAG_HIDE_DISK: i64 = 45;

// 数值型设置项：选项值、文案与配置读写由 VALUE_OPTIONS 统一驱动
#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueSetting {
    AlertCpu,
    AlertAppCpu,
    AlertForSecs,
    AlertCooldownMin,
    AlertRepeatMin,
    RotateSecs,
}

impl ValueSetting {
    fn current(self, cfg: &Settings) -> u64 {
        match self {
            ValueSetting::AlertCpu => cfg.alert_cpu as u64,
            ValueSetting::AlertAppCpu => cfg.alert_app_cpu as u64,
            ValueSetting::AlertForSecs => cfg.alert_for_secs,
            ValueSetting::AlertCooldownMin => cfg.alert_cooldown_min,
            ValueSetting::AlertRepeatMin => cfg.alert_repeat_min,
            ValueSetting::RotateSecs => cfg.rotate_secs as u64,
        }
    }

    fn apply(self, value: u64) {
        match self {
            ValueSetting::AlertCpu => {
                config::set_alert_cpu(value as u8);
            }
            ValueSetting::AlertAppCpu => {
                config::set_alert_app_cpu(value as u32);
            }
            ValueSetting::AlertForSecs => {
                config::set_alert_for_secs(value);
            }
            ValueSetting::AlertCooldownMin => {
                config::set_alert_cooldown_min(value);
            }
            ValueSetting::AlertRepeatMin => {
                config::set_alert_repeat_min(value);
            }
            ValueSetting::RotateSecs => {
                config::set_rotate_secs(value as u8);
            }
        }
    }
}

struct ValueOption {
    tag: i64,
    setting: ValueSetting,
    value: u64,
    msg: Msg, // 格式化文案键，{v} 替换为 value
}

// 设置数值选项的唯一真相源：点击分发、子菜单构建、勾选同步全部来自此表
const VALUE_OPTIONS: &[ValueOption] = &[
    ValueOption {
        tag: TAG_ALERT_CPU_70,
        setting: ValueSetting::AlertCpu,
        value: 70,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_CPU_75,
        setting: ValueSetting::AlertCpu,
        value: 75,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_CPU_80,
        setting: ValueSetting::AlertCpu,
        value: 80,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_CPU_90,
        setting: ValueSetting::AlertCpu,
        value: 90,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_APP_CPU_100,
        setting: ValueSetting::AlertAppCpu,
        value: 100,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_APP_CPU_150,
        setting: ValueSetting::AlertAppCpu,
        value: 150,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_APP_CPU_200,
        setting: ValueSetting::AlertAppCpu,
        value: 200,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_APP_CPU_300,
        setting: ValueSetting::AlertAppCpu,
        value: 300,
        msg: Msg::AlertCpuOption,
    },
    ValueOption {
        tag: TAG_ALERT_FOR_10,
        setting: ValueSetting::AlertForSecs,
        value: 10,
        msg: Msg::AlertForSecsOption,
    },
    ValueOption {
        tag: TAG_ALERT_FOR_20,
        setting: ValueSetting::AlertForSecs,
        value: 20,
        msg: Msg::AlertForSecsOption,
    },
    ValueOption {
        tag: TAG_ALERT_FOR_30,
        setting: ValueSetting::AlertForSecs,
        value: 30,
        msg: Msg::AlertForSecsOption,
    },
    ValueOption {
        tag: TAG_ALERT_FOR_60,
        setting: ValueSetting::AlertForSecs,
        value: 60,
        msg: Msg::AlertForSecsOption,
    },
    ValueOption {
        tag: TAG_ALERT_COOLDOWN_15,
        setting: ValueSetting::AlertCooldownMin,
        value: 15,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ALERT_COOLDOWN_30,
        setting: ValueSetting::AlertCooldownMin,
        value: 30,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ALERT_COOLDOWN_60,
        setting: ValueSetting::AlertCooldownMin,
        value: 60,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ALERT_REPEAT_15,
        setting: ValueSetting::AlertRepeatMin,
        value: 15,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ALERT_REPEAT_30,
        setting: ValueSetting::AlertRepeatMin,
        value: 30,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ALERT_REPEAT_60,
        setting: ValueSetting::AlertRepeatMin,
        value: 60,
        msg: Msg::AlertCooldownOption,
    },
    ValueOption {
        tag: TAG_ROTATE_5,
        setting: ValueSetting::RotateSecs,
        value: 5,
        msg: Msg::RotateSecondsOption,
    },
    ValueOption {
        tag: TAG_ROTATE_8,
        setting: ValueSetting::RotateSecs,
        value: 8,
        msg: Msg::RotateSecondsOption,
    },
    ValueOption {
        tag: TAG_ROTATE_12,
        setting: ValueSetting::RotateSecs,
        value: 12,
        msg: Msg::RotateSecondsOption,
    },
];

fn options_for(setting: ValueSetting) -> impl Iterator<Item = &'static ValueOption> {
    VALUE_OPTIONS.iter().filter(move |o| o.setting == setting)
}

fn option_label(lang: Lang, opt: &ValueOption) -> String {
    tr(lang, opt.msg).replace("{v}", &opt.value.to_string())
}

// 开关/枚举/异步设置项：tag、文案、勾选态判定与点击动作的唯一真相源
struct SettingsOption {
    tag: i64,
    label: Msg,
    is_on: fn(&Settings) -> bool,
    apply: fn(&Settings),
}

const SETTINGS_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        tag: TAG_BATTERY,
        label: Msg::ShowBattery,
        is_on: |cfg| cfg.show_battery,
        apply: |cfg| {
            config::set_show_battery(!cfg.show_battery);
        },
    },
    SettingsOption {
        tag: TAG_STORAGE,
        label: Msg::ShowStorage,
        is_on: |cfg| cfg.show_storage,
        apply: |cfg| {
            config::set_show_storage(!cfg.show_storage);
        },
    },
    SettingsOption {
        tag: TAG_SHOW_TOTALS,
        label: Msg::ShowTotals,
        is_on: |cfg| cfg.show_totals,
        apply: |cfg| {
            config::set_show_totals(!cfg.show_totals);
        },
    },
    SettingsOption {
        tag: TAG_SHOW_LAG_ANALYSIS,
        label: Msg::ShowLagAnalysis,
        is_on: |cfg| cfg.show_lag_analysis,
        apply: |cfg| {
            config::set_show_lag_analysis(!cfg.show_lag_analysis);
        },
    },
    SettingsOption {
        tag: TAG_APP_ICONS,
        label: Msg::ShowAppIcons,
        is_on: |cfg| cfg.show_app_icons,
        apply: |cfg| {
            config::set_show_app_icons(!cfg.show_app_icons);
        },
    },
    SettingsOption {
        tag: TAG_ICON_COLOR,
        label: Msg::IconColor,
        is_on: |cfg| cfg.icon_style == config::IconStyle::Color,
        apply: |_| {
            config::set_icon_style(config::IconStyle::Color);
        },
    },
    SettingsOption {
        tag: TAG_ICON_MONO,
        label: Msg::IconMono,
        is_on: |cfg| cfg.icon_style == config::IconStyle::Mono,
        apply: |_| {
            config::set_icon_style(config::IconStyle::Mono);
        },
    },
    SettingsOption {
        tag: TAG_AUTOSTART,
        label: Msg::LaunchAtLogin,
        is_on: |_| autostart::is_enabled(),
        apply: |_| {
            let target = !autostart::is_enabled();
            autostart::set_enabled(target, |ok| {
                if ok {
                    // 回调在后台线程：只调度主 runloop 重建菜单刷新勾选，不直接操作 NSMenu
                    crate::schedule_settings_rebuild();
                } else {
                    eprintln!("[x-monitor] launch at login toggle failed");
                }
            });
        },
    },
    SettingsOption {
        tag: TAG_LANG_ZH,
        label: Msg::LangZh,
        is_on: |cfg| cfg.lang == Lang::Zh,
        apply: |_| {
            config::set_lang(Lang::Zh);
        },
    },
    SettingsOption {
        tag: TAG_LANG_EN,
        label: Msg::LangEn,
        is_on: |cfg| cfg.lang == Lang::En,
        apply: |_| {
            config::set_lang(Lang::En);
        },
    },
    SettingsOption {
        tag: TAG_STATUS_ROTATE,
        label: Msg::StatusRotate,
        is_on: |cfg| cfg.status_mode == StatusMode::Rotate,
        apply: |_| {
            config::set_status_mode(StatusMode::Rotate);
        },
    },
    SettingsOption {
        tag: TAG_STATUS_CPU,
        label: Msg::StatusCpu,
        is_on: |cfg| cfg.status_mode == StatusMode::Cpu,
        apply: |_| {
            config::set_status_mode(StatusMode::Cpu);
        },
    },
    SettingsOption {
        tag: TAG_STATUS_MEM,
        label: Msg::MemoryPressure,
        is_on: |cfg| cfg.status_mode == StatusMode::Memory,
        apply: |_| {
            config::set_status_mode(StatusMode::Memory);
        },
    },
    SettingsOption {
        tag: TAG_STATUS_DOT,
        label: Msg::StatusDot,
        is_on: |cfg| cfg.status_mode == StatusMode::Dot,
        apply: |_| {
            config::set_status_mode(StatusMode::Dot);
        },
    },
    SettingsOption {
        tag: TAG_DOT_BREATH,
        label: Msg::DotBreath,
        is_on: |cfg| cfg.dot_breath,
        apply: |cfg| {
            config::set_dot_breath(!cfg.dot_breath);
        },
    },
    SettingsOption {
        tag: TAG_ALERT,
        label: Msg::NotifyAlert,
        is_on: |cfg| cfg.alert_enabled,
        apply: |cfg| {
            let next = !cfg.alert_enabled;
            config::set_alert_enabled(next);
            if next {
                let _ = crate::notify::request_auth();
            }
        },
    },
    SettingsOption {
        tag: TAG_LEAK_ALERT,
        label: Msg::LeakAlert,
        is_on: |cfg| cfg.leak_alert,
        apply: |cfg| {
            let next = !cfg.leak_alert;
            config::set_leak_alert(next);
            if next {
                let _ = crate::notify::request_auth();
            }
        },
    },
    SettingsOption {
        tag: TAG_HIDE_CPU,
        label: Msg::HideCpu,
        is_on: |cfg| config::is_column_hidden(*cfg, layout::SortKey::Cpu),
        apply: |_| {
            config::toggle_hidden_column(layout::SortKey::Cpu);
        },
    },
    SettingsOption {
        tag: TAG_HIDE_MEM,
        label: Msg::HideMem,
        is_on: |cfg| config::is_column_hidden(*cfg, layout::SortKey::Mem),
        apply: |_| {
            config::toggle_hidden_column(layout::SortKey::Mem);
        },
    },
    SettingsOption {
        tag: TAG_HIDE_PROC,
        label: Msg::HideProc,
        is_on: |cfg| config::is_column_hidden(*cfg, layout::SortKey::Count),
        apply: |_| {
            config::toggle_hidden_column(layout::SortKey::Count);
        },
    },
    SettingsOption {
        tag: TAG_HIDE_NET,
        label: Msg::HideNet,
        is_on: |cfg| config::is_column_hidden(*cfg, layout::SortKey::Net),
        apply: |_| {
            config::toggle_hidden_column(layout::SortKey::Net);
        },
    },
    SettingsOption {
        tag: TAG_HIDE_DISK,
        label: Msg::HideDisk,
        is_on: |cfg| config::is_column_hidden(*cfg, layout::SortKey::Disk),
        apply: |_| {
            config::toggle_hidden_column(layout::SortKey::Disk);
        },
    },
];

fn settings_option(tag: i64) -> &'static SettingsOption {
    SETTINGS_OPTIONS
        .iter()
        .find(|opt| opt.tag == tag)
        .expect("settings tag must exist in SETTINGS_OPTIONS")
}

// 设置菜单结构：唯一真相源，驱动子菜单递归构建与勾选态收集
enum SettingsNode {
    Sep,
    Heading(Msg), // 禁用不可点的分组标题
    Hint(Msg),    // 12pt 说明行，点击不关闭菜单
    Option(i64),  // 对应 SETTINGS_OPTIONS 中的 tag
    ValueGroup {
        heading: Option<Msg>,
        setting: ValueSetting,
    },
    Submenu {
        title: Msg,
        children: &'static [SettingsNode],
    },
}

use SettingsNode as N;

// 告警规则细节：数值项由 VALUE_OPTIONS 按 setting 展开
const ALERT_RULES_NODES: &[SettingsNode] = &[
    N::Hint(Msg::AlertRulesDesc),
    N::Sep,
    N::ValueGroup {
        heading: Some(Msg::AlertCpuHeading),
        setting: ValueSetting::AlertCpu,
    },
    N::Sep,
    N::ValueGroup {
        heading: Some(Msg::AlertAppCpuHeading),
        setting: ValueSetting::AlertAppCpu,
    },
    N::Sep,
    N::ValueGroup {
        heading: Some(Msg::AlertForSecsHeading),
        setting: ValueSetting::AlertForSecs,
    },
    N::Sep,
    N::ValueGroup {
        heading: Some(Msg::AlertCooldownHeading),
        setting: ValueSetting::AlertCooldownMin,
    },
    N::Sep,
    N::ValueGroup {
        heading: Some(Msg::AlertRepeatHeading),
        setting: ValueSetting::AlertRepeatMin,
    },
];

// 设置顶层按四类分组，避免一屏平铺大量配置
const SETTINGS_TREE: &[SettingsNode] = &[
    N::Submenu {
        title: Msg::SettingsDisplay,
        children: &[
            N::Option(TAG_BATTERY),
            N::Option(TAG_STORAGE),
            N::Option(TAG_SHOW_TOTALS),
            N::Option(TAG_SHOW_LAG_ANALYSIS),
            N::Option(TAG_APP_ICONS),
            N::Sep,
            N::Heading(Msg::IconStyle),
            N::Option(TAG_ICON_COLOR),
            N::Option(TAG_ICON_MONO),
            N::Sep,
            N::Submenu {
                title: Msg::SettingsHiddenColumns,
                children: &[
                    N::Option(TAG_HIDE_CPU),
                    N::Option(TAG_HIDE_MEM),
                    N::Option(TAG_HIDE_PROC),
                    N::Option(TAG_HIDE_NET),
                    N::Option(TAG_HIDE_DISK),
                ],
            },
        ],
    },
    N::Submenu {
        title: Msg::SettingsStatusBar,
        children: &[
            N::Heading(Msg::StatusBarMode),
            N::Option(TAG_STATUS_ROTATE),
            N::Option(TAG_STATUS_CPU),
            N::Option(TAG_STATUS_MEM),
            N::Option(TAG_STATUS_DOT),
            N::Sep,
            N::Heading(Msg::RotateInterval),
            N::ValueGroup {
                heading: None,
                setting: ValueSetting::RotateSecs,
            },
            N::Sep,
            N::Option(TAG_DOT_BREATH),
        ],
    },
    N::Submenu {
        title: Msg::SettingsAlerts,
        children: &[
            N::Option(TAG_ALERT),
            N::Option(TAG_LEAK_ALERT),
            N::Hint(Msg::LeakDesc),
            N::Sep,
            N::Submenu {
                title: Msg::AlertRules,
                children: ALERT_RULES_NODES,
            },
        ],
    },
    N::Submenu {
        title: Msg::SettingsGeneral,
        children: &[
            N::Option(TAG_AUTOSTART),
            N::Sep,
            N::Submenu {
                title: Msg::Language,
                children: &[N::Option(TAG_LANG_ZH), N::Option(TAG_LANG_EN)],
            },
        ],
    },
];

// 空 action：让菜单项可激活，避免 NSMenuItem 无 action 时被系统渲染成灰色
extern "C" fn noop(_this: Id, _cmd: *const c_void, _sender: Id) {}

// 把 extern "C" fn(Id, _cmd, sender) 转成 class_addMethod 需要的无类型 IMP
fn imp(f: extern "C" fn(Id, *const c_void, Id)) -> extern "C" fn() {
    unsafe { std::mem::transmute::<extern "C" fn(Id, *const c_void, Id), extern "C" fn()>(f) }
}

fn clear_submenu(item: Id) {
    call1_void(item, sel("setSubmenu:"), std::ptr::null_mut());
}

// 应用子菜单 top 项的显示文本：进程名 + PID + CPU（PID 便于直接 kill / lsof）
// 详情子菜单行：进程名 / PID / CPU / 内存，用 tabStops 垂直对齐
fn top_text(comm: &str, pid: i32, cpu: f64, mem_kb: u64) -> String {
    let name = objc::truncate_menu_text(comm, layout::SUB_NAME_MAX_W, FONT_SIZE);
    format!(
        "{}\t{}\t{:.1}%\t{}",
        name,
        pid,
        cpu,
        crate::sampler::human_mem(mem_kb)
    )
}

// 自定义 HeaderCellView.mouseDown: — 拦截点击，菜单不消失，按点击的列直接设置排序键
extern "C" fn header_cell_mouse_down(this: Id, _cmd: *const c_void, _event: Id) {
    unsafe {
        let cls = objc::object_getClass(this);
        let ivar = objc::class_getInstanceVariable(cls, c"col".as_ptr());
        if !ivar.is_null() {
            let offset = objc::ivar_getOffset(ivar) as usize;
            let col = *((this as *const u8).add(offset) as *const i64) as usize;
            if let Some(key) = crate::layout::sort_key_at_header_index(col) {
                crate::config::click_header(key);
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
        let ns_view = class("NSView");
        let superclass = ns_view as *const c_void;
        let name = std::ffi::CString::new("XMonHeaderCellView").unwrap();
        let cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
        if cls.is_null() {
            eprintln!("[x-monitor] failed to allocate XMonHeaderCellView");
            return ns_view; // 降级为普通 NSView：表头不可点击，但不崩溃
        }
        if !objc::class_addIvar(cls, c"col".as_ptr(), 8, 3, c"q".as_ptr()) {
            eprintln!("[x-monitor] failed to add ivar col to XMonHeaderCellView");
            return ns_view;
        }
        if !objc::class_addMethod(
            cls,
            sel("mouseDown:"),
            imp(header_cell_mouse_down),
            c"v@:@".as_ptr(),
        ) {
            eprintln!("[x-monitor] failed to add mouseDown: to XMonHeaderCellView");
        }
        objc::objc_registerClassPair(cls);
        cls as Id
    }
}

// 设置子菜单统一入口：读 sender tag 分发，改配置后通知主程序重建菜单
extern "C" fn settings_action(_this: Id, _cmd: *const c_void, sender: Id) {
    let _pool = AutoreleasePool::new();
    let tag = objc::call_i64_msg(sender, sel("tag"));
    if let Some(opt) = VALUE_OPTIONS.iter().find(|o| o.tag == tag) {
        opt.setting.apply(opt.value);
        crate::on_settings_changed();
        return;
    }
    if let Some(opt) = SETTINGS_OPTIONS.iter().find(|opt| opt.tag == tag) {
        let cur = config::settings();
        (opt.apply)(&cur);
        crate::on_settings_changed();
    }
}

// 打开活动监视器：在一次性后台线程 spawn 并 wait，既不阻塞主线程又回收子进程
extern "C" fn open_activity(_this: Id, _cmd: *const c_void, _sender: Id) {
    std::thread::spawn(move || {
        let _ = std::process::Command::new("/usr/bin/open")
            .args(["-a", "Activity Monitor"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut child| child.wait());
    });
}

// NSMenuDelegate 回调：只写原子事件，状态更新由主 runloop 延迟处理
extern "C" fn menu_will_open(_this: Id, _cmd: *const c_void, menu: Id) {
    crate::queue_menu_event(crate::is_main_menu(menu as usize), true);
}

extern "C" fn menu_did_close(_this: Id, _cmd: *const c_void, menu: Id) {
    crate::queue_menu_event(crate::is_main_menu(menu as usize), false);
}

// 退出 X-Monitor 自身
extern "C" fn quit_self(_this: Id, _cmd: *const c_void, _sender: Id) {
    let app = call0(class("NSApplication"), sel("sharedApplication"));
    call1(app, sel("terminate:"), std::ptr::null_mut());
}

// 从退出/强制退出菜单项的 representedObject ("<pid>\t<app_name>") 解析目标身份
fn quit_target(sender: Id) -> Option<(i32, String)> {
    let _pool = AutoreleasePool::new();
    let obj = call0(sender, sel("representedObject"));
    let repr = objc::ns_to_string(obj)?;
    let (pid_str, name) = repr.split_once('\t')?;
    let pid = pid_str.parse::<i32>().ok()?;
    if pid <= 1 || name.is_empty() {
        return None;
    }
    Some((pid, name.to_string()))
}

// 点击应用子菜单的退出按钮：单次点击即发 SIGTERM（保留目标身份核验与延迟发信号）
extern "C" fn quit_app(_this: Id, _cmd: *const c_void, sender: Id) {
    let Some((pid, name)) = quit_target(sender) else {
        return;
    };
    crate::schedule_quit(pid, name, SIGTERM);
}

// 点击应用子菜单的强制退出按钮：单次点击即发 SIGKILL
extern "C" fn force_quit_app(_this: Id, _cmd: *const c_void, sender: Id) {
    let Some((pid, name)) = quit_target(sender) else {
        return;
    };
    crate::schedule_quit(pid, name, SIGKILL);
}

// 点击应用子菜单的复制进程详情按钮：从 sender 取 representedObject (NSString 应用名)
extern "C" fn copy_details(_this: Id, _cmd: *const c_void, sender: Id) {
    let obj = call0(sender, sel("representedObject"));
    if let Some(name) = objc::ns_to_string(obj) {
        crate::copy_app_details(&name);
    }
}

fn register_target_class() -> Id {
    unsafe {
        let mut cls = objc::objc_getClass(c"XMonTarget".as_ptr());
        if cls.is_null() {
            let superclass = class("NSObject") as *const c_void;
            let name = std::ffi::CString::new("XMonTarget").unwrap();
            let new_cls = objc::objc_allocateClassPair(superclass, name.as_ptr(), 0);
            if new_cls.is_null() {
                eprintln!("[x-monitor] failed to allocate XMonTarget");
                return std::ptr::null_mut();
            }
            let methods: [(&str, extern "C" fn(Id, *const c_void, Id)); 9] = [
                ("quitApp:", quit_app),
                ("forceQuitApp:", force_quit_app),
                ("copyDetails:", copy_details),
                ("noop:", noop),
                ("openActivity:", open_activity),
                ("quitSelf:", quit_self),
                ("settingsAction:", settings_action),
                // NSMenuDelegate：跟踪菜单展开状态（展开时原地更新菜单项，关闭时停止重建菜单）
                ("menuWillOpen:", menu_will_open),
                ("menuDidClose:", menu_did_close),
            ];
            for (name, f) in methods {
                if !objc::class_addMethod(new_cls, sel(name), imp(f), c"v@:@".as_ptr()) {
                    eprintln!("[x-monitor] failed to add method {name} to XMonTarget");
                }
            }
            objc::objc_registerClassPair(new_cls);
            cls = new_cls as Id;
        }
        let instance = call0(cls, sel("alloc"));
        call0(instance, sel("init"))
    }
}

// 某个应用行已建好的子菜单缓存：用于内容未变时只刷新 CPU 文本，不替换 submenu
#[derive(Default)]
struct SubmenuState {
    app: String, // 记录 app.name，用于冻结行序时校验行标题与子菜单身份一致
    main_pid: i32,
    top_count: usize, // tops 子项数量（决定子项数量/顺序；名单内容不参与身份判定）
    items: Vec<Id>,   // tops 子项指针（由 submenu 持有，随 submenu 一起失效）
    item_texts: Vec<String>, // 各子项当前显示的文本，未变则不重建富文本
}

// 设置子项的 NSMenuItem 指针（由设置子菜单树持有），与 SETTINGS_OPTIONS / VALUE_OPTIONS 绑定以同步勾选状态
struct SettingsItems {
    option_items: Vec<(Id, &'static SettingsOption)>,
    value_items: Vec<(Id, &'static ValueOption)>,
    icon_style_items: Vec<Id>,
}

// 分隔线指针与当前隐藏状态（按 Row::Sep 在菜单中的顺序排列）
// 应用行图标缓存键：直接按字段比较，稳态不再每行 format! 分配 String
#[derive(Clone, PartialEq)]
struct RowIconKey {
    path: String,
    show: bool,
    style: config::IconStyle,
}

impl Default for RowIconKey {
    fn default() -> Self {
        Self {
            path: String::new(),
            show: false,
            style: config::IconStyle::Color,
        }
    }
}

struct SepItem {
    item: Id,
    hidden: bool,
}

// 「系统/后台」汇总行子菜单状态（只读进程列表）
struct SystemSubmenuState {
    summary: Id,
    summary_text: String,
    keys: Vec<(String, i32)>,
    items: Vec<Id>,
    texts: Vec<String>,
}

pub struct MenuBuilder {
    target: Id,
    target_responds: bool,
    menu: Option<Id>,
    items: Vec<Id>,
    last_texts: Vec<String>, // 与 items 等长：各行上次设置的文本（非 Sep 行），未变则跳过重设
    last_icon_paths: Vec<RowIconKey>, // 与 items 等长：应用行上次渲染的图标键，用于刷新图标
    last_warns: Vec<bool>,   // 与 items 等长：应用行上次是否嫌疑高亮，用于 warn 变化时重绘
    last_hidden: Vec<bool>,  // 与 items 等长：各行上次 setHidden: 状态
    last_tooltips: Vec<String>, // 与 items 等长：各行上次 setToolTip: 文本（空串表示已清理）
    sep_items: Vec<SepItem>, // 分隔线 item 指针与隐藏状态，按 Row::Sep 顺序
    header_labels: Vec<usize>, // 表头 NSTextField 指针（由 header view 持有）
    submenus: Vec<Option<SubmenuState>>, // 与 items 等长，仅 App 行有值
    system_submenu: Option<SystemSubmenuState>,
    settings_items: Option<SettingsItems>,
}

// 把 +1 的 item 交给 menu（menu 会 retain），随后释放本地持有
fn add_item(menu: Id, item: Id) {
    call1_void(menu, sel("addItem:"), item);
    objc::release(item);
}

// 隐藏/显示菜单项而不改变 items 数组与行下标
fn set_hidden(item: Id, hidden: bool) {
    objc::call_bool(item, sel("setHidden:"), if hidden { 1 } else { 0 });
}

// 行是否处于隐藏状态（与 Row 枚举定义解耦，仅依据配置与槽位自身标志）
fn row_hidden(row: &Row, settings: &Settings) -> bool {
    match row {
        Row::SystemSummary(_) | Row::Totals(_) => !settings.show_totals,
        Row::LagHeading(_) => !settings.show_lag_analysis,
        Row::SuspectSlot { hidden, .. } | Row::LagVerdict { hidden, .. } => {
            *hidden || !settings.show_lag_analysis
        }
        _ => false,
    }
}

// 分隔线隐藏判定：若紧跟其后的整个分区（直到下一个 Sep）均不可见，
// 则本分隔线也应隐藏，避免关闭「合计行」或「卡顿分析」后出现孤立/连续分隔线。
fn separator_hidden(rows: &[Row], settings: &Settings) -> Vec<bool> {
    let n = rows.len();
    let mut flags = vec![false; n];
    for i in 0..n {
        if !matches!(rows[i], Row::Sep) {
            continue;
        }
        let end = rows[i + 1..]
            .iter()
            .position(|r| matches!(r, Row::Sep))
            .map(|p| i + 1 + p)
            .unwrap_or(n);
        flags[i] = !rows[i + 1..end].iter().any(|r| !row_hidden(r, settings));
    }
    flags
}

// 当前图标设置下的图标对象；关闭图标时返回 None
fn app_icon(app: &AppStat, cfg: &Settings) -> Option<Id> {
    if !cfg.show_app_icons {
        return None;
    }
    crate::appmeta::icon_for_bundle(&app.icon_path, cfg.icon_style)
}

impl MenuBuilder {
    pub fn new() -> Self {
        let target = register_target_class();
        let responds = if target.is_null() {
            false
        } else {
            // 关键 action 与 NSMenuDelegate 方法全部注册成功才算 target 可用
            unsafe {
                let cls = objc::object_getClass(target);
                [
                    "quitApp:",
                    "forceQuitApp:",
                    "copyDetails:",
                    "settingsAction:",
                    "menuWillOpen:",
                    "menuDidClose:",
                ]
                .iter()
                .all(|name| objc::class_respondsToSelector(cls, sel(name)))
            }
        };
        Self {
            target,
            target_responds: responds,
            menu: None,
            items: Vec::new(),
            last_texts: Vec::new(),
            last_icon_paths: Vec::new(),
            last_warns: Vec::new(),
            last_hidden: Vec::new(),
            last_tooltips: Vec::new(),
            sep_items: Vec::new(),
            header_labels: Vec::new(),
            submenus: Vec::new(),
            system_submenu: None,
            settings_items: None,
        }
    }

    pub fn selftest(&self) -> bool {
        self.target_responds
    }

    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    fn refresh_header_labels(&self, lang: Lang) {
        let _pool = AutoreleasePool::new();
        let texts = crate::sampler::header_labels(lang);
        for (i, &label) in self.header_labels.iter().enumerate() {
            if label != 0 {
                if let Some(text) = texts.get(i) {
                    call1(label as Id, sel("setStringValue:"), objc::str_to_ns(text));
                }
            }
        }
    }

    // 返回 +1 NSMenuItem：退出/强制退出共用；标题按武装态取默认或确认文案，
    // representedObject 用稳定内部名核对身份
    fn make_quit_like_item(&self, pid: i32, title: &str, identity: &str, action: &str) -> Id {
        let _pool = AutoreleasePool::new();
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, FONT_SIZE, layout::menu_tabs());
        call1(
            item,
            sel("setRepresentedObject:"),
            objc::str_to_ns(&format!("{pid}\t{identity}")),
        );
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel(action) as Id);
        item
    }

    // 返回 +1 NSMenuItem：复制进程详情
    fn make_copy_item(&self, name: &str) -> Id {
        let _pool = AutoreleasePool::new();
        let lang = config::settings().lang;
        let title = tr(lang, Msg::CopyDetails);
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, FONT_SIZE, layout::menu_tabs());
        call1(item, sel("setRepresentedObject:"), objc::str_to_ns(name));
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("copyDetails:") as Id);
        item
    }

    // 设置子项：带 tag 的可勾选菜单项，返回 +1
    fn make_settings_item(&self, title: &str, tag: i64) -> Id {
        let _pool = AutoreleasePool::new();
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, FONT_SIZE, layout::menu_tabs());
        objc::call1ll(item, sel("setTag:"), tag);
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("settingsAction:") as Id);
        item
    }

    // 创建勾选项并登记到 SETTINGS_OPTIONS 驱动的同步列表
    fn add_option_item(
        &self,
        submenu: Id,
        title: &str,
        tag: i64,
        options: &mut Vec<(Id, &'static SettingsOption)>,
    ) -> Id {
        let item = self.make_settings_item(title, tag);
        add_item(submenu, item);
        options.push((item, settings_option(tag)));
        item
    }

    // 说明行：保留正常文字色（禁用项会被系统灰显导致看不清），仅以 12pt 与点击 noop 区分
    fn make_hint_item(&self, title: &str) -> Id {
        let _pool = AutoreleasePool::new();
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, 12.0, layout::menu_tabs());
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("noop:") as Id);
        item
    }

    // 新增分隔线到菜单
    fn add_separator(&self, submenu: Id) {
        let sep = call0(class("NSMenuItem"), sel("separatorItem"));
        call1_void(submenu, sel("addItem:"), sep);
    }

    // 普通文本项：等宽 13pt，由调用方决定禁用或挂子菜单
    fn make_plain_item(&self, title: &str) -> Id {
        let item = objc::new_menu_item(title);
        objc::set_monospace_title(item, title, FONT_SIZE, layout::menu_tabs());
        item
    }

    // 递归构建设置子菜单节点，并把勾选项指针登记到 state 供勾选同步
    fn build_settings_nodes(
        &self,
        submenu: Id,
        nodes: &[SettingsNode],
        lang: Lang,
        state: &mut SettingsItems,
    ) {
        for node in nodes {
            match node {
                SettingsNode::Sep => self.add_separator(submenu),
                SettingsNode::Heading(msg) => {
                    let item = self.make_plain_item(tr(lang, *msg));
                    objc::call_bool(item, sel("setEnabled:"), 0);
                    add_item(submenu, item);
                }
                SettingsNode::Hint(msg) => {
                    add_item(submenu, self.make_hint_item(tr(lang, *msg)));
                }
                SettingsNode::Option(tag) => {
                    let opt = settings_option(*tag);
                    let item = self.add_option_item(
                        submenu,
                        tr(lang, opt.label),
                        *tag,
                        &mut state.option_items,
                    );
                    match *tag {
                        TAG_ICON_COLOR | TAG_ICON_MONO => state.icon_style_items.push(item),
                        // available() 仅探测框架可用性，不触发同步 XPC
                        TAG_AUTOSTART if !autostart::available() => {
                            objc::call_bool(item, sel("setEnabled:"), 0);
                        }
                        _ => {}
                    }
                }
                SettingsNode::ValueGroup { heading, setting } => {
                    if let Some(msg) = heading {
                        let item = self.make_plain_item(tr(lang, *msg));
                        objc::call_bool(item, sel("setEnabled:"), 0);
                        add_item(submenu, item);
                    }
                    for opt in options_for(*setting) {
                        let item = self.make_settings_item(&option_label(lang, opt), opt.tag);
                        add_item(submenu, item);
                        state.value_items.push((item, opt));
                    }
                }
                SettingsNode::Submenu { title, children } => {
                    let child = call0(class("NSMenu"), sel("new")); // +1
                    call1(child, sel("setDelegate:"), self.target);
                    self.build_settings_nodes(child, children, lang, state);
                    let item = self.make_plain_item(tr(lang, *title));
                    call1(item, sel("setSubmenu:"), child);
                    objc::release(child);
                    add_item(submenu, item);
                }
            }
        }
    }

    // 构建设置子菜单：返回 +1 NSMenu 与各勾选项指针
    fn build_settings_submenu(&self, cfg: &Settings) -> (Id, SettingsItems) {
        let _pool = AutoreleasePool::new();
        let submenu = call0(class("NSMenu"), sel("new")); // +1
        call1(submenu, sel("setDelegate:"), self.target);
        let mut state = SettingsItems {
            option_items: Vec::new(),
            value_items: Vec::new(),
            icon_style_items: Vec::new(),
        };
        self.build_settings_nodes(submenu, SETTINGS_TREE, cfg.lang, &mut state);
        (submenu, state)
    }

    // 同步设置子菜单勾选状态（菜单展开时调用）；登录项勾选读缓存，并按需触发后台刷新，
    // 外部改动的系统登录项状态将在刷新完成后由下次同步/重建反映到菜单
    pub fn sync_settings(&self, cfg: &Settings) {
        let items = match &self.settings_items {
            Some(i) => i,
            None => return,
        };
        autostart::refresh_async();
        // 勾选态统一由 SETTINGS_OPTIONS 判定，避免与子菜单/点击分发脱节
        for &(item, opt) in &items.option_items {
            let state: i64 = if (opt.is_on)(cfg) { 1 } else { 0 };
            objc::call1ll(item, sel("setState:"), state);
        }
        // 数值选项统一由 VALUE_OPTIONS 描述驱动勾选，避免与子菜单/点击分发脱节
        for &(item, opt) in &items.value_items {
            let state: i64 = if opt.value == opt.setting.current(cfg) {
                1
            } else {
                0
            };
            objc::call1ll(item, sel("setState:"), state);
        }
        let enabled: i8 = if cfg.show_app_icons { 1 } else { 0 };
        for &item in &items.icon_style_items {
            objc::call_bool(item, sel("setEnabled:"), enabled);
        }
    }

    // 详情子菜单表头行（可选说明行）：正常深色文字（不 setEnabled:0），点击不关闭菜单
    fn add_sub_header(&self, submenu: Id, lang: Lang, hint: Option<&str>) {
        // 说明行放最顶部，其后才是表头与分隔线
        if let Some(hint) = hint {
            let hint_item = objc::new_menu_item(hint);
            objc::set_monospace_title(hint_item, hint, FONT_SIZE, layout::menu_tabs());
            call1(hint_item, sel("setTarget:"), self.target);
            call1(hint_item, sel("setAction:"), sel("noop:") as Id);
            add_item(submenu, hint_item);
        }
        let text = tr(lang, Msg::SubHeader);
        let item = objc::new_menu_item(text);
        objc::set_sub_title(item, text, FONT_SIZE, layout::menu_tabs());
        call1(item, sel("setTarget:"), self.target);
        call1(item, sel("setAction:"), sel("noop:") as Id);
        add_item(submenu, item);
        self.add_separator(submenu);
    }

    // 「系统/后台」只读详情子菜单：汇总提示 + 表头 + Top N 进程（按 SUB_TABS 对齐）
    fn build_system_submenu(&self, snap: &Snapshot) -> (Id, SystemSubmenuState) {
        let _pool = AutoreleasePool::new();
        let submenu = call0(class("NSMenu"), sel("new")); // +1
        call1(submenu, sel("setDelegate:"), self.target);
        let summary_text = tr(snap.settings.lang, Msg::SystemProcCount)
            .replace("{n}", &snap.system_proc_count.to_string())
            .replace("{k}", &snap.system_procs.len().to_string());
        let hint = objc::new_menu_item(&summary_text);
        objc::set_monospace_title(hint, &summary_text, FONT_SIZE, layout::menu_tabs());
        call1(hint, sel("setTarget:"), self.target);
        call1(hint, sel("setAction:"), sel("noop:") as Id);
        add_item(submenu, hint);
        self.add_sub_header(submenu, snap.settings.lang, None);

        let mut items = Vec::with_capacity(snap.system_procs.len());
        let mut texts = Vec::with_capacity(snap.system_procs.len());
        let mut keys = Vec::with_capacity(snap.system_procs.len());
        for p in &snap.system_procs {
            let text = top_text(&p.comm, p.pid, p.cpu, p.mem_kb);
            let item = objc::new_menu_item(&text);
            objc::set_sub_title(item, &text, FONT_SIZE, layout::menu_tabs());
            call1(item, sel("setTarget:"), self.target);
            call1(item, sel("setAction:"), sel("noop:") as Id);
            add_item(submenu, item);
            items.push(item);
            texts.push(text);
            keys.push((p.comm.clone(), p.pid));
        }
        (
            submenu,
            SystemSubmenuState {
                summary: hint,
                summary_text,
                keys,
                items,
                texts,
            },
        )
    }

    fn sync_system_submenu(&mut self, row_item: Id, snap: &Snapshot, allow_rebuild: bool) {
        let summary_text = tr(snap.settings.lang, Msg::SystemProcCount)
            .replace("{n}", &snap.system_proc_count.to_string())
            .replace("{k}", &snap.system_procs.len().to_string());
        if let Some(state) = self.system_submenu.as_mut() {
            if state.summary_text != summary_text {
                objc::set_monospace_title(
                    state.summary,
                    &summary_text,
                    FONT_SIZE,
                    layout::menu_tabs(),
                );
                state.summary_text = summary_text;
            }
            // 逐元素比较身份，避免每 tick 克隆 20 组 (comm, pid)
            let same_keys = state.keys.len() == snap.system_procs.len()
                && state
                    .keys
                    .iter()
                    .zip(&snap.system_procs)
                    .all(|((comm, pid), p)| comm == &p.comm && *pid == p.pid);
            if same_keys {
                for ((p, &item), cached) in snap
                    .system_procs
                    .iter()
                    .zip(&state.items)
                    .zip(&mut state.texts)
                {
                    let text = top_text(&p.comm, p.pid, p.cpu, p.mem_kb);
                    if *cached != text {
                        objc::set_sub_title(item, &text, FONT_SIZE, layout::menu_tabs());
                        *cached = text;
                    }
                }
                return;
            }
        }
        if !allow_rebuild {
            return;
        }
        let (submenu, state) = self.build_system_submenu(snap);
        call1(row_item, sel("setSubmenu:"), submenu);
        objc::release(submenu);
        self.system_submenu = Some(state);
    }

    // 新建应用子菜单，返回 +1 NSMenu 与对应缓存状态
    fn build_submenu(&self, app: &AppStat) -> (Id, SubmenuState) {
        let _pool = AutoreleasePool::new();
        let submenu = call0(class("NSMenu"), sel("new")); // +1
        call1(submenu, sel("setDelegate:"), self.target);
        let lang = config::settings().lang;
        let hint =
            tr(lang, Msg::TopProcHint).replace("{k}", &crate::sampler::TOPS_PER_APP.to_string());
        self.add_sub_header(submenu, lang, Some(&hint));
        let mut top_items = Vec::with_capacity(app.tops.len());
        let mut item_texts = Vec::with_capacity(app.tops.len());
        for (cpu, mem_kb, pid, comm) in &app.tops {
            let text = top_text(comm, *pid, *cpu, *mem_kb);
            let sub_item = objc::new_menu_item(&text);
            objc::set_sub_title(sub_item, &text, FONT_SIZE, layout::menu_tabs());
            call1(sub_item, sel("setTarget:"), self.target);
            call1(sub_item, sel("setAction:"), sel("noop:") as Id);
            add_item(submenu, sub_item);
            top_items.push(sub_item);
            item_texts.push(text);
        }
        self.add_separator(submenu);
        let display = app.display_or_name();
        let copy = self.make_copy_item(&app.name);
        add_item(submenu, copy);
        let lang = config::settings().lang;
        let quit_title = format!("{} {}", tr(lang, Msg::QuitVerb), display);
        let force_quit_title = format!("{} {}", tr(lang, Msg::ForceQuitVerb), display);
        let quit = self.make_quit_like_item(app.main_pid, &quit_title, &app.name, "quitApp:");
        add_item(submenu, quit);
        let force_quit =
            self.make_quit_like_item(app.main_pid, &force_quit_title, &app.name, "forceQuitApp:");
        add_item(submenu, force_quit);
        (
            submenu,
            SubmenuState {
                app: app.name.clone(),
                main_pid: app.main_pid,
                top_count: app.tops.len(),
                items: top_items,
                item_texts,
            },
        )
    }

    // 清理某行的子菜单（若有）
    fn drop_submenu(&mut self, slot: usize, item: Id) {
        if self.submenus[slot].is_some() {
            clear_submenu(item);
            self.submenus[slot] = None;
        }
    }

    // 同步某个应用行的子菜单：结构未变只刷新文本；结构变化才重建并替换 submenu
    // 归属与行数不变即可原地刷新文本；Top3 名单换人不是结构变化
    fn can_refresh_in_place(
        state: &SubmenuState,
        app_name: &str,
        main_pid: i32,
        top_count: usize,
    ) -> bool {
        state.app == app_name && state.main_pid == main_pid && state.top_count == top_count
    }

    fn sync_submenu(&mut self, slot: usize, item: Id, app: &AppStat, allow_rebuild: bool) {
        if app.main_pid <= 1 || !self.target_responds {
            if allow_rebuild {
                self.drop_submenu(slot, item);
            }
            return;
        }
        if let Some(state) = &mut self.submenus[slot] {
            if Self::can_refresh_in_place(state, &app.name, app.main_pid, app.tops.len()) {
                // 归属与行数不变即可原地刷新文本：即使 Top3 名单换人，也不重建 submenu，
                // 不会中断 AppKit 菜单跟踪，且展开中的详情与主菜单行始终同帧
                for (((cpu, mem_kb, pid, comm), &sub_item), cached) in
                    app.tops.iter().zip(&state.items).zip(&mut state.item_texts)
                {
                    let text = top_text(comm, *pid, *cpu, *mem_kb);
                    if *cached != text {
                        objc::set_sub_title(sub_item, &text, FONT_SIZE, layout::menu_tabs());
                        *cached = text;
                    }
                }
                return;
            }
        }
        // 菜单 tracking 期间 setSubmenu: 会中断 AppKit 当前展开的子菜单链（含三级菜单），
        // 因此推迟到菜单关闭后的下一轮采样再重建
        if !allow_rebuild {
            return;
        }
        let (submenu, state) = self.build_submenu(app);
        call1_void(item, sel("setSubmenu:"), submenu);
        objc::release(submenu);
        self.submenus[slot] = Some(state);
    }

    /// 首次构建菜单。返回 +1 NSMenu（调用方 setMenu: 后需 release）。
    pub fn build(&mut self, snap: &Snapshot) -> Id {
        unsafe {
            let _pool = AutoreleasePool::new();
            // target 实例与进程同生命周期，作为 delegate 弱引用安全
            let menu = call0(class("NSMenu"), sel("new")); // +1
            call1(menu, sel("setDelegate:"), self.target);
            layout::sync_table_tabs(&config::hidden_column_keys(snap.settings));
            let rows = crate::render::render_rows(snap);
            let sep_hidden = separator_hidden(&rows, &snap.settings);
            let mut sep_items = Vec::new();
            let mut items = Vec::new();
            let mut last_texts = Vec::new();
            let mut last_icon_paths = Vec::new();
            let mut last_warns = Vec::new();
            let mut last_hidden = Vec::new();
            let mut last_tooltips = Vec::new();
            let mut submenus = Vec::new();
            let mut header_labels = Vec::new();
            let mut settings_state: Option<SettingsItems> = None;
            let mut system_submenu: Option<SystemSubmenuState> = None;
            let cell_cls = register_header_cell_class();
            let texts = crate::sampler::header_labels(snap.settings.lang);
            let cols = layout::columns();
            assert_eq!(texts.len(), cols.len(), "表头文案与可见列数不一致");

            for (row_idx, row) in rows.iter().enumerate() {
                if let Row::Sep = row {
                    let sep = call0(class("NSMenuItem"), sel("separatorItem"));
                    let hidden = sep_hidden[row_idx];
                    set_hidden(sep, hidden);
                    call1_void(menu, sel("addItem:"), sep);
                    sep_items.push(SepItem { item: sep, hidden });
                    continue;
                }
                let item = objc::new_menu_item(row.text()); // +1
                let hidden = row_hidden(row, &snap.settings);
                let tooltip: &str = match row {
                    Row::SuspectSlot { tooltip, .. } | Row::LagVerdict { tooltip, .. } => tooltip,
                    _ => "",
                };
                set_hidden(item, hidden);
                if !tooltip.is_empty() {
                    call1_void(item, sel("setToolTip:"), objc::str_to_ns(tooltip));
                }
                let mut sub_state: Option<SubmenuState> = None;
                let warn = match row {
                    Row::App { idx, .. } => snap
                        .apps
                        .get(*idx)
                        .is_some_and(|a| snap.suspects.iter().any(|s| s.name == a.name)),
                    _ => false,
                };
                let shown = match row {
                    Row::Header(_) => texts.join("\t"),
                    _ => row.text().to_string(),
                };
                match row {
                    Row::Header(_) => {
                        // 表头容器：整行拦截点击（点空白也不关菜单）
                        // 注意：setView: 后 AppKit 会重置 view 的 origin，
                        // 所以对齐偏移加在每个 cell 的相对 x 上（见 layout::columns()）
                        let ivar = objc::class_getInstanceVariable(cell_cls, c"col".as_ptr());
                        let offset = if ivar.is_null() {
                            None
                        } else {
                            Some(objc::ivar_getOffset(ivar) as usize)
                        };
                        let set_col = |obj: Id, v: i64| {
                            if let Some(offset) = offset {
                                *((obj as *mut u8).add(offset) as *mut i64) = v;
                            }
                        };
                        let container = objc::init_with_frame(
                            call0(cell_cls, sel("alloc")),
                            sel("initWithFrame:"),
                            objc::CGRect {
                                x: 0.0,
                                y: 0.0,
                                w: layout::panel_width(),
                                h: layout::HEADER_HEIGHT,
                            },
                        ); // +1
                        set_col(container, 0);
                        let (app_x, app_w) = layout::app_column(snap.settings.show_app_icons);
                        let mut labels = Vec::with_capacity(cols.len());
                        for (idx, col) in cols.iter().enumerate() {
                            let (x, w) = if idx == 0 {
                                (app_x, app_w)
                            } else {
                                (col.x, col.w)
                            };
                            let frame = objc::CGRect {
                                x,
                                y: 0.0,
                                w,
                                h: layout::HEADER_HEIGHT,
                            };
                            let cell = objc::init_with_frame(
                                call0(cell_cls, sel("alloc")),
                                sel("initWithFrame:"),
                                frame,
                            ); // +1
                            set_col(cell, idx as i64);
                            // label 在 cell 内部，坐标相对 cell（0,0），不能再用绝对 x
                            let label = objc::make_label_with_size(
                                &texts[idx],
                                objc::CGRect {
                                    x: 0.0,
                                    y: 0.0,
                                    w,
                                    h: layout::HEADER_HEIGHT,
                                },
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
                        let app = snap.apps.get(*idx);
                        if let Some(app) = app {
                            if app.main_pid > 1 && self.target_responds {
                                let (submenu, state) = self.build_submenu(app);
                                call1_void(item, sel("setSubmenu:"), submenu);
                                objc::release(submenu);
                                sub_state = Some(state);
                            }
                        }
                        let icon = app.and_then(|a| app_icon(a, &snap.settings));
                        objc::set_app_title(item, text, FONT_SIZE, icon, warn, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Mem(text) => {
                        objc::set_mem_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::SystemSummary(text) => {
                        objc::set_monospace_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                        if self.target_responds {
                            let (submenu, state) = self.build_system_submenu(snap);
                            call1_void(item, sel("setSubmenu:"), submenu);
                            objc::release(submenu);
                            system_submenu = Some(state);
                        }
                    }
                    Row::Totals(text) => {
                        objc::set_monospace_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::LagHeading(text) => {
                        objc::set_monospace_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::SuspectSlot { text, .. } | Row::LagVerdict { text, .. } => {
                        objc::set_monospace_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Text(text) => {
                        objc::set_monospace_title(item, text, FONT_SIZE, layout::menu_tabs());
                        call1(item, sel("setTarget:"), self.target);
                        call1(item, sel("setAction:"), sel("noop:") as Id);
                    }
                    Row::Settings(_) => {
                        let (submenu, state) = self.build_settings_submenu(&snap.settings);
                        objc::set_monospace_title(item, row.text(), FONT_SIZE, layout::menu_tabs());
                        call1_void(item, sel("setSubmenu:"), submenu);
                        objc::release(submenu);
                        settings_state = Some(state);
                    }
                    Row::Action { text, action } => {
                        objc::set_action_title(item, text.as_str(), FONT_SIZE, layout::menu_tabs());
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
                last_texts.push(shown);
                last_icon_paths.push(match row {
                    Row::App { idx, .. } => snap
                        .apps
                        .get(*idx)
                        .map(|a| RowIconKey {
                            path: a.icon_path.clone(),
                            show: snap.settings.show_app_icons,
                            style: snap.settings.icon_style,
                        })
                        .unwrap_or_default(),
                    _ => RowIconKey::default(),
                });
                submenus.push(sub_state);
                last_warns.push(warn);
                last_hidden.push(hidden);
                last_tooltips.push(tooltip.to_string());
            }
            self.menu = Some(menu);
            crate::set_main_menu_ptr(menu as usize);
            self.items = items;
            self.last_texts = last_texts;
            self.last_icon_paths = last_icon_paths;
            self.last_warns = last_warns;
            self.last_hidden = last_hidden;
            self.last_tooltips = last_tooltips;
            self.sep_items = sep_items;
            self.header_labels = header_labels;
            self.submenus = submenus;
            self.system_submenu = system_submenu;
            self.settings_items = settings_state;
            self.sync_settings(&snap.settings);
            menu
        }
    }

    fn text_changed(&self, idx: usize, text: &str) -> bool {
        self.last_texts.get(idx).map(String::as_str) != Some(text)
    }

    fn set_last_text(&mut self, idx: usize, text: &str) {
        if let Some(slot) = self.last_texts.get_mut(idx) {
            slot.clear();
            slot.push_str(text);
        }
    }

    fn set_last_tooltip(&mut self, idx: usize, tooltip: &str) {
        if let Some(slot) = self.last_tooltips.get_mut(idx) {
            slot.clear();
            slot.push_str(tooltip);
        }
    }

    // 文本行通用更新：仅在文本变化时重设富文本标题与缓存，避免重复模板
    fn update_text_row(
        &mut self,
        idx: usize,
        item: Id,
        text: &str,
        set_title: fn(Id, &str, f64, crate::objc::MenuTabs),
    ) {
        if self.text_changed(idx, text) {
            set_title(item, text, FONT_SIZE, layout::menu_tabs());
            self.set_last_text(idx, text);
        }
    }

    /// 更新现有菜单项的标题 + 子菜单。allow_submenu_rebuild=false 时只改文本，不替换子菜单。
    pub fn update(&mut self, snap: &Snapshot, allow_submenu_rebuild: bool) {
        let _pool = AutoreleasePool::new();
        layout::sync_table_tabs(&config::hidden_column_keys(snap.settings));
        let rows = crate::render::render_rows(snap);
        let row_items = rows.iter().filter(|r| !matches!(r, Row::Sep)).count();
        // 设置切换后快照行数可能先于菜单重建变化：行数不一致时整轮跳过，
        // 等菜单按新设置重建后再对齐，避免 debug_assert 或行错位
        if row_items != self.items.len() {
            return;
        }
        if self.submenus.len() != self.items.len() {
            self.submenus.resize_with(self.items.len(), || None);
        }
        if self.last_texts.len() != self.items.len() {
            self.last_texts.resize(self.items.len(), String::new());
        }
        if self.last_icon_paths.len() != self.items.len() {
            self.last_icon_paths
                .resize(self.items.len(), RowIconKey::default());
        }
        if self.last_warns.len() != self.items.len() {
            self.last_warns.resize(self.items.len(), false);
        }
        if self.last_hidden.len() != self.items.len() {
            self.last_hidden.resize(self.items.len(), false);
        }
        if self.last_tooltips.len() != self.items.len() {
            self.last_tooltips.resize(self.items.len(), String::new());
        }
        let sep_hidden = separator_hidden(&rows, &snap.settings);
        let lang = snap.settings.lang;
        let mut idx = 0usize;
        let mut sep_idx = 0usize;
        for (row_idx, row) in rows.iter().enumerate() {
            if let Row::Sep = row {
                if let Some(sep) = self.sep_items.get_mut(sep_idx) {
                    let hidden = sep_hidden[row_idx];
                    if sep.hidden != hidden {
                        set_hidden(sep.item, hidden);
                        sep.hidden = hidden;
                    }
                }
                sep_idx += 1;
                continue;
            }
            let item = match self.items.get(idx) {
                Some(&item) => item,
                None => {
                    debug_assert!(false, "菜单行数多于构建时的菜单项数");
                    break;
                }
            };
            // 显隐与悬停说明按差分发送；空 tooltip 显式传空串清理上一条嫌疑说明
            let hidden = row_hidden(row, &snap.settings);
            if self.last_hidden.get(idx).copied() != Some(hidden) {
                set_hidden(item, hidden);
                if let Some(slot) = self.last_hidden.get_mut(idx) {
                    *slot = hidden;
                }
            }
            let tooltip: &str = match row {
                Row::SuspectSlot { tooltip, .. } | Row::LagVerdict { tooltip, .. } => tooltip,
                _ => "",
            };
            if self.last_tooltips.get(idx).map(String::as_str) != Some(tooltip) {
                call1_void(item, sel("setToolTip:"), objc::str_to_ns(tooltip));
                self.set_last_tooltip(idx, tooltip);
            }
            match row {
                Row::Sep => {}
                Row::Header(header_text) => {
                    if self.text_changed(idx, header_text) {
                        self.refresh_header_labels(lang);
                        self.set_last_text(idx, header_text);
                    }
                }
                Row::App { idx: app_idx, text } => {
                    // 冻结期间若该行身份（app 名 / main_pid）与缓存子菜单不一致，
                    // 说明靠前 app 退出导致行左移：整行跳过，保持标题与子菜单同属旧 app
                    let current = snap
                        .apps
                        .get(*app_idx)
                        .map(|app| (app.name.as_str(), app.main_pid, app.icon_path.as_str()));
                    let cached = self
                        .submenus
                        .get(idx)
                        .and_then(|s| s.as_ref())
                        .map(|s| (s.app.as_str(), s.main_pid));
                    if allow_submenu_rebuild
                        || cached.is_none()
                        || current.map(|(name, pid, _)| (name, pid)) == cached
                    {
                        let show_icons = snap.settings.show_app_icons;
                        let style = snap.settings.icon_style;
                        let icon_path = current.map(|(_, _, path)| path).unwrap_or("");
                        // 稳态直接比较缓存字段，不再每行 format! 分配 String
                        let icon_changed = self.last_icon_paths.get(idx).is_none_or(|k| {
                            k.show != show_icons
                                || k.style != style
                                || (show_icons && k.path != icon_path)
                        });
                        let warn = snap
                            .apps
                            .get(*app_idx)
                            .is_some_and(|a| snap.suspects.iter().any(|s| s.name == a.name));
                        if self.text_changed(idx, text)
                            || icon_changed
                            || self.last_warns.get(idx).copied() != Some(warn)
                        {
                            let icon = snap
                                .apps
                                .get(*app_idx)
                                .and_then(|a| app_icon(a, &snap.settings));
                            objc::set_app_title(
                                item,
                                text,
                                FONT_SIZE,
                                icon,
                                warn,
                                layout::menu_tabs(),
                            );
                            self.set_last_text(idx, text);
                            if let Some(slot) = self.last_icon_paths.get_mut(idx) {
                                slot.path.clear();
                                slot.path.push_str(icon_path);
                                slot.show = show_icons;
                                slot.style = style;
                            }
                            if let Some(slot) = self.last_warns.get_mut(idx) {
                                *slot = warn;
                            }
                        }
                        match snap.apps.get(*app_idx) {
                            Some(app) => self.sync_submenu(idx, item, app, allow_submenu_rebuild),
                            None => {
                                if allow_submenu_rebuild {
                                    self.drop_submenu(idx, item);
                                }
                            }
                        }
                    }
                }
                Row::Mem(text) => {
                    self.update_text_row(idx, item, text, objc::set_mem_title);
                }
                Row::SystemSummary(text) => {
                    self.update_text_row(idx, item, text, objc::set_monospace_title);
                    self.sync_system_submenu(item, snap, allow_submenu_rebuild);
                }
                Row::Totals(text)
                | Row::LagHeading(text)
                | Row::SuspectSlot { text, .. }
                | Row::LagVerdict { text, .. } => {
                    self.update_text_row(idx, item, text, objc::set_monospace_title);
                }
                Row::Text(text) => {
                    self.update_text_row(idx, item, text, objc::set_monospace_title);
                }
                Row::Settings(_) => {}
                Row::Action { text, .. } => {
                    self.update_text_row(idx, item, text.as_str(), objc::set_action_title);
                }
            }
            idx += 1;
        }
        debug_assert_eq!(idx, self.items.len(), "菜单行数与菜单项数不一致");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_text_aligns_columns_with_memory() {
        let text = top_text("Electron", 1985, 32.6, 512 * 1024);
        assert_eq!(text, "Electron\t1985\t32.6%\t512M");
        assert_eq!(text.matches('\t').count(), 3);
    }

    #[test]
    fn top_text_truncates_long_process_names() {
        let _g = layout::test_layout_lock();
        for name in [
            "com.apple.SiriTTSService.TrialProxy",
            "超级长的中文进程名称测试应用后台服务代理程序",
        ] {
            let text = top_text(name, 47633, 0.2, 3 * 1024);
            let trunc = text.split('\t').next().unwrap();
            assert!(trunc.ends_with('…'), "{}", text);
            assert_eq!(text.matches('\t').count(), 3);
            let w = objc::menu_text_width(trunc, FONT_SIZE);
            assert!(w <= layout::SUB_NAME_MAX_W, "{}: width {w}", trunc);
        }
    }

    #[test]
    fn submenu_refreshes_in_place_when_top3_names_change() {
        let state = SubmenuState {
            app: "WorkBuddy".to_string(),
            main_pid: 1985,
            top_count: 2,
            items: vec![std::ptr::null_mut(); 2],
            item_texts: vec![String::new(); 2],
        };
        // 名单换人但行数不变：允许原地刷新文本，避免子菜单冻结在旧帧
        assert!(MenuBuilder::can_refresh_in_place(
            &state,
            "WorkBuddy",
            1985,
            2
        ));
        assert!(!MenuBuilder::can_refresh_in_place(
            &state,
            "WorkBuddy",
            1985,
            3
        ));
        assert!(!MenuBuilder::can_refresh_in_place(&state, "Other", 1985, 2));
    }

    fn test_settings(show_totals: bool, show_lag_analysis: bool) -> Settings {
        Settings {
            show_totals,
            show_lag_analysis,
            ..config::settings()
        }
    }

    fn empty_snap(settings: Settings) -> Snapshot {
        Snapshot {
            apps: Vec::new(),
            system: None,
            peak: None,
            total_procs: 0,
            has_cpu: false,
            mem: crate::meminfo::MemInfo {
                pressure_free: 0,
                pressure_state: 0,
                physical_gb: 0.0,
                used_gb: 0.0,
                cached_gb: 0.0,
                swap_used_gb: 0.0,
                app_gb: 0.0,
                wired_gb: 0.0,
                compressed_gb: 0.0,
            },
            batt: Default::default(),
            storage: Default::default(),
            sys_cpu: 0.0,
            rotation: crate::sampler::RotationView {
                current: None,
                candidates: Vec::new(),
                font_size: FONT_SIZE,
            },
            system_procs: Vec::new(),
            system_proc_count: 0,
            suspects: Vec::new(),
            verdict_override: None,
            settings,
        }
    }

    #[test]
    fn suspect_slot_tooltip_clears_when_suspect_disappears() {
        let _g = layout::test_layout_lock();
        let mut mb = MenuBuilder::new();
        let snap = empty_snap(test_settings(true, true));
        let rows = crate::render::render_rows(&snap);
        let non_sep = rows.iter().filter(|r| !matches!(r, Row::Sep)).count();
        let slot_idx = rows
            .iter()
            .filter(|r| !matches!(r, Row::Sep))
            .position(|r| matches!(r, Row::SuspectSlot { .. }))
            .unwrap();
        let item = objc::new_menu_item("旧嫌疑");
        call1_void(item, sel("setToolTip:"), objc::str_to_ns("旧说明"));
        mb.items = vec![std::ptr::null_mut(); non_sep];
        mb.items[slot_idx] = item;
        mb.last_texts = vec![String::new(); non_sep];
        mb.last_icon_paths = vec![RowIconKey::default(); non_sep];
        mb.last_warns = vec![false; non_sep];
        mb.last_hidden = vec![false; non_sep];
        mb.last_tooltips = vec![String::new(); non_sep];
        mb.last_tooltips[slot_idx] = "旧说明".to_string();
        mb.submenus = std::iter::repeat_with(|| None).take(non_sep).collect();
        mb.sep_items = rows
            .iter()
            .filter(|r| matches!(r, Row::Sep))
            .map(|_| SepItem {
                item: std::ptr::null_mut(),
                hidden: false,
            })
            .collect();

        mb.update(&snap, false);
        assert_eq!(mb.last_tooltips[slot_idx], "");
        assert_eq!(
            objc::ns_to_string(call0(item, sel("toolTip"))).as_deref(),
            Some("")
        );
        objc::release(item);
    }

    #[test]
    fn update_ignores_snapshot_with_different_row_count() {
        let _g = layout::test_layout_lock();
        let mut mb = MenuBuilder::new();
        // 菜单按 1 行构建，快照切到多行（如刚开启电池/存储）：update 直接跳过，不错位不越界
        mb.items = vec![std::ptr::null_mut(); 1];
        let snap = empty_snap(test_settings(true, true));
        let rows = crate::render::render_rows(&snap);
        assert!(rows.iter().filter(|r| !matches!(r, Row::Sep)).count() > 1);
        mb.update(&snap, true);
        assert_eq!(mb.items.len(), 1);
    }

    #[test]
    fn separator_hidden_hides_orphans_when_sections_off() {
        let _g = layout::test_layout_lock();
        let find_sep_before = |rows: &[Row], pred: fn(&Row) -> bool| -> usize {
            rows.windows(2)
                .position(|w| matches!(w[0], Row::Sep) && pred(&w[1]))
                .unwrap()
        };
        let is_totals = |r: &Row| matches!(r, Row::Totals(_));
        let is_lag = |r: &Row| matches!(r, Row::LagHeading(_));
        let is_mem =
            |r: &Row| matches!(r, Row::Text(t) if t.contains("内存") || t.contains("Memory"));

        for (totals, lag) in [(true, true), (true, false), (false, true), (false, false)] {
            let rows = crate::render::render_rows(&empty_snap(test_settings(totals, lag)));
            let flags = separator_hidden(&rows, &test_settings(totals, lag));
            assert_eq!(
                flags[find_sep_before(&rows, is_totals)],
                !totals,
                "totals sep (totals={totals}, lag={lag})"
            );
            assert_eq!(
                flags[find_sep_before(&rows, is_lag)],
                !lag,
                "lag sep (totals={totals}, lag={lag})"
            );
            assert!(!flags[find_sep_before(&rows, is_mem)], "memory sep");
        }
    }

    #[test]
    fn settings_tree_groups_all_options_without_omission() {
        fn collect(nodes: &[SettingsNode]) -> (Vec<i64>, Vec<ValueSetting>) {
            let mut tags = Vec::new();
            let mut values = Vec::new();
            for node in nodes {
                match node {
                    SettingsNode::Option(tag) => tags.push(*tag),
                    SettingsNode::ValueGroup { setting, .. } => values.push(*setting),
                    SettingsNode::Submenu { children, .. } => {
                        let (t, v) = collect(children);
                        tags.extend(t);
                        values.extend(v);
                    }
                    _ => {}
                }
            }
            (tags, values)
        }

        // 顶层全部是分类入口，分类一眼可辨
        assert_eq!(SETTINGS_TREE.len(), 4);
        assert!(SETTINGS_TREE
            .iter()
            .all(|n| matches!(n, SettingsNode::Submenu { .. })));

        let (tags, values) = collect(SETTINGS_TREE);
        assert_eq!(tags.len(), SETTINGS_OPTIONS.len());
        for opt in SETTINGS_OPTIONS {
            assert_eq!(
                tags.iter().filter(|&&t| t == opt.tag).count(),
                1,
                "设置项 tag {} 未在结构树中恰好出现一次",
                opt.tag
            );
        }
        assert_eq!(values.len(), 6);
        for setting in [
            ValueSetting::AlertCpu,
            ValueSetting::AlertAppCpu,
            ValueSetting::AlertForSecs,
            ValueSetting::AlertCooldownMin,
            ValueSetting::AlertRepeatMin,
            ValueSetting::RotateSecs,
        ] {
            assert_eq!(values.iter().filter(|&&v| v == setting).count(), 1);
        }
    }

    #[test]
    fn settings_options_tags_unique_and_dot_breath_registered() {
        for (i, a) in SETTINGS_OPTIONS.iter().enumerate() {
            assert!(
                SETTINGS_OPTIONS[i + 1..].iter().all(|b| b.tag != a.tag),
                "duplicate settings option tag {}",
                a.tag
            );
            for b in VALUE_OPTIONS {
                assert_ne!(
                    a.tag, b.tag,
                    "settings/value option tag collision {}",
                    a.tag
                );
            }
        }
        let opt = settings_option(TAG_DOT_BREATH);
        let mut cfg = test_settings(true, true);
        cfg.dot_breath = true;
        assert!((opt.is_on)(&cfg));
        cfg.dot_breath = false;
        assert!(!(opt.is_on)(&cfg));
    }

    #[test]
    fn value_options_table_covers_expected_choices_and_labels() {
        assert_eq!(options_for(ValueSetting::AlertCpu).count(), 4);
        assert_eq!(options_for(ValueSetting::AlertAppCpu).count(), 4);
        assert_eq!(options_for(ValueSetting::AlertForSecs).count(), 4);
        assert_eq!(options_for(ValueSetting::AlertCooldownMin).count(), 3);
        assert_eq!(options_for(ValueSetting::AlertRepeatMin).count(), 3);
        assert_eq!(options_for(ValueSetting::RotateSecs).count(), 3);
        for (i, a) in VALUE_OPTIONS.iter().enumerate() {
            assert!(VALUE_OPTIONS[i + 1..].iter().all(|b| b.tag != a.tag));
            assert!(
                (1..=38).contains(&a.tag),
                "value option tag out of range: {}",
                a.tag
            );
        }
        assert_eq!(
            options_for(ValueSetting::AlertCpu)
                .map(|o| o.value)
                .collect::<Vec<_>>(),
            vec![70, 75, 80, 90]
        );
        assert_eq!(
            options_for(ValueSetting::AlertAppCpu)
                .map(|o| o.value)
                .collect::<Vec<_>>(),
            vec![100, 150, 200, 300]
        );
        assert_eq!(
            options_for(ValueSetting::AlertForSecs)
                .map(|o| o.value)
                .collect::<Vec<_>>(),
            vec![10, 20, 30, 60]
        );
        assert_eq!(
            options_for(ValueSetting::AlertCooldownMin)
                .map(|o| o.value)
                .collect::<Vec<_>>(),
            vec![15, 30, 60]
        );
        assert_eq!(
            options_for(ValueSetting::AlertRepeatMin)
                .map(|o| o.value)
                .collect::<Vec<_>>(),
            vec![15, 30, 60]
        );
        assert_eq!(option_label(Lang::Zh, &VALUE_OPTIONS[0]), "70%");
        assert_eq!(option_label(Lang::En, &VALUE_OPTIONS[0]), "70%");
        let app_cpu = options_for(ValueSetting::AlertAppCpu).next().unwrap();
        assert_eq!(option_label(Lang::Zh, app_cpu), "100%");
        assert_eq!(option_label(Lang::En, app_cpu), "100%");
        let for_secs = options_for(ValueSetting::AlertForSecs).next().unwrap();
        assert_eq!(option_label(Lang::Zh, for_secs), "10 秒");
        assert_eq!(option_label(Lang::En, for_secs), "10 s");
        let cooldown = options_for(ValueSetting::AlertCooldownMin).next().unwrap();
        assert_eq!(option_label(Lang::Zh, cooldown), "15 分钟");
        assert_eq!(option_label(Lang::En, cooldown), "15 min");
        let repeat = options_for(ValueSetting::AlertRepeatMin).next().unwrap();
        assert_eq!(option_label(Lang::Zh, repeat), "15 分钟");
        assert_eq!(option_label(Lang::En, repeat), "15 min");
        let rotate = options_for(ValueSetting::RotateSecs).next().unwrap();
        assert_eq!(option_label(Lang::Zh, rotate), "5 秒");
        assert_eq!(option_label(Lang::En, rotate), "5s");
        let cfg = test_settings(true, true);
        assert_eq!(
            options_for(ValueSetting::RotateSecs)
                .filter(|o| o.value == ValueSetting::RotateSecs.current(&cfg))
                .count(),
            1
        );
    }
}
