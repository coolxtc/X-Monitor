// 用户配置：看板开关、界面语言、状态栏模式、告警参数、泄漏观察哨与排序偏好；
// 持久化到 NSUserDefaults。设置菜单内切换即时生效；外部 `defaults write` 需重启应用。

use crate::i18n::Lang;
use crate::layout::{SortDir, SortKey, ALL_DATA_COLUMNS};
use crate::objc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Copy)]
pub struct SortPref {
    pub key: SortKey,
    pub dir: SortDir,
}

static SORT: OnceLock<Mutex<SortPref>> = OnceLock::new();

// 状态栏展示模式：轮播高 CPU 应用（默认）/ 整机 CPU / 内存压力 / 仅呼吸圆点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusMode {
    Rotate,
    Cpu,
    Memory,
    Dot,
}

impl StatusMode {
    pub fn as_name(self) -> &'static str {
        match self {
            StatusMode::Rotate => "rotate",
            StatusMode::Cpu => "cpu",
            StatusMode::Memory => "mem",
            StatusMode::Dot => "dot",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "rotate" => Some(StatusMode::Rotate),
            "cpu" => Some(StatusMode::Cpu),
            "mem" => Some(StatusMode::Memory),
            "dot" => Some(StatusMode::Dot),
            _ => None,
        }
    }
}

// 应用图标色调：彩色 / 黑白（去饱和灰度）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconStyle {
    Color,
    Mono,
}

impl IconStyle {
    pub fn as_name(self) -> &'static str {
        match self {
            IconStyle::Color => "color",
            IconStyle::Mono => "mono",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "color" => Some(IconStyle::Color),
            "mono" => Some(IconStyle::Mono),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    pub show_battery: bool,
    pub show_storage: bool,
    pub show_totals: bool, // 显示合计行（用户应用合计 / 系统后台 / 整机负载）
    pub show_lag_analysis: bool, // 显示卡顿分析小节
    pub show_app_icons: bool,
    pub icon_style: IconStyle,
    pub lang: Lang,
    pub status_mode: StatusMode,
    pub rotate_secs: u8,  // 状态栏轮播停留秒数（5..=30，默认 5）
    pub dot_breath: bool, // 圆点呼吸动画（默认开启；关闭后静态圆点，省去 WindowServer 逐帧合成开销）
    pub alert_enabled: bool,
    pub alert_cpu: u8,           // 整机 CPU 告警阈值（50..=99，默认 75）
    pub alert_app_cpu: u32,      // 应用 CPU 告警阈值（单核口径，100..=600，默认 150）
    pub alert_for_secs: u64,     // 越限持续时长秒数（5..=300，默认 10）
    pub alert_cooldown_min: u64, // 同类通知冷却分钟数（1..=1440，默认 15）
    pub alert_repeat_min: u64,   // 持续告警重发间隔分钟数（5..=1440，默认 30）
    pub leak_alert: bool,        // 内存泄漏观察哨（默认关闭）
    pub hidden_columns: u8, // 隐藏列位掩码（5 位），bit i 对应 ALL_DATA_COLUMNS[i]，0 表示全部显示
}

static SETTINGS: OnceLock<Mutex<Settings>> = OnceLock::new();
// --bench-ctl 仅覆盖进程内圆点呼吸开关，不写 NSUserDefaults，避免基准跑完改掉用户配置
static BENCH_DOT_BREATH: OnceLock<Mutex<Option<bool>>> = OnceLock::new();

// 轮播间隔的解析边界、默认与钳制策略共用同一组常量，防止外部配置与菜单勾选脱节
const ROTATE_SECS_MIN: u8 = 5;
const ROTATE_SECS_MAX: u8 = 30;
const ROTATE_SECS_DEFAULT: u8 = 5;

fn clamp_rotate_secs(v: u8) -> u8 {
    v.clamp(ROTATE_SECS_MIN, ROTATE_SECS_MAX)
}

fn parse_bool(raw: Option<&str>, default: bool) -> bool {
    match raw {
        Some("0") => false,
        Some("1") => true,
        _ => default,
    }
}

fn parse_range<T: PartialOrd + std::str::FromStr>(
    raw: Option<String>,
    min: T,
    max: T,
    default: T,
) -> T {
    match raw {
        Some(s) => match s.parse::<T>() {
            Ok(v) if v >= min && v <= max => v,
            _ => default,
        },
        None => default,
    }
}

// 隐藏列位掩码（5 位）：至少保留 1 列可见；全隐藏的非法持久化值回退为 0
const ALL_HIDDEN_MASK: u8 = (1u8 << ALL_DATA_COLUMNS.len()) - 1;

fn column_bit(key: SortKey) -> Option<u8> {
    ALL_DATA_COLUMNS
        .iter()
        .position(|&k| k == key)
        .map(|i| 1u8 << i)
}

fn parse_hidden_columns(raw: Option<&str>) -> u8 {
    let mut mask = 0u8;
    if let Some(s) = raw {
        for name in s.split(',') {
            if let Some(bit) = SortKey::from_name(name.trim()).and_then(column_bit) {
                mask |= bit;
            }
        }
    }
    if mask == ALL_HIDDEN_MASK {
        0
    } else {
        mask
    }
}

fn hidden_columns_string(mask: u8) -> String {
    ALL_DATA_COLUMNS
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1u8 << *i) != 0)
        .map(|(_, &k)| k.as_name())
        .collect::<Vec<_>>()
        .join(",")
}

// 纯切换：至少保留 1 列可见，若切换后全隐藏则拒绝该次切换
fn toggle_hidden_bits(mask: u8, key: SortKey) -> u8 {
    match column_bit(key) {
        Some(bit) => {
            let next = mask ^ bit;
            if next == ALL_HIDDEN_MASK {
                mask
            } else {
                next
            }
        }
        None => mask,
    }
}

pub fn hidden_column_keys(s: Settings) -> Vec<SortKey> {
    ALL_DATA_COLUMNS
        .iter()
        .enumerate()
        .filter(|(i, _)| s.hidden_columns & (1u8 << *i) != 0)
        .map(|(_, &k)| k)
        .collect()
}

pub fn is_column_hidden(s: Settings, key: SortKey) -> bool {
    column_bit(key).is_some_and(|bit| s.hidden_columns & bit != 0)
}

// 纯推导：当前排序列被隐藏时切到首个可见列（新列默认降序），否则保持原排序偏好
fn sort_pref_for_visible_columns(cur: SortPref, s: Settings) -> SortPref {
    if is_column_hidden(s, cur.key) {
        match ALL_DATA_COLUMNS
            .iter()
            .copied()
            .find(|&k| !is_column_hidden(s, k))
        {
            Some(first) => next_sort_pref(cur, first),
            None => cur,
        }
    } else {
        cur
    }
}

pub fn toggle_hidden_column(key: SortKey) -> Settings {
    let s = update(|s| s.hidden_columns = toggle_hidden_bits(s.hidden_columns, key));
    let cur = sort_pref();
    let next = sort_pref_for_visible_columns(cur, s);
    // 排序键被隐藏时同步切换并持久化，避免列表仍按不可见列排序、表头却无箭头
    if next.key != cur.key {
        click_header(next.key);
    }
    s
}

// 纯解析：缺省显示全部看板、界面英文（可在设置中切换为简体中文）、
// 状态栏轮播应用、高负载通知关闭（opt-in）、告警参数默认值单一来源 AlertConfig::default()
fn parse_settings(get: &dyn Fn(&str) -> Option<String>) -> Settings {
    let alert_default = crate::alert::AlertConfig::default();
    Settings {
        show_battery: parse_bool(get("XMonShowBattery").as_deref(), true),
        show_storage: parse_bool(get("XMonShowStorage").as_deref(), true),
        show_totals: parse_bool(get("XMonShowTotals").as_deref(), true),
        show_lag_analysis: parse_bool(get("XMonShowLagAnalysis").as_deref(), true),
        show_app_icons: parse_bool(get("XMonShowAppIcons").as_deref(), true),
        icon_style: get("XMonIconStyle")
            .and_then(|s| IconStyle::from_name(&s))
            .unwrap_or(IconStyle::Color),
        lang: get("XMonLang")
            .and_then(|s| Lang::from_name(&s))
            .unwrap_or(Lang::En),
        status_mode: get("XMonStatusMode")
            .and_then(|s| StatusMode::from_name(&s))
            .unwrap_or(StatusMode::Rotate),
        rotate_secs: parse_range(
            get("XMonRotateInterval"),
            ROTATE_SECS_MIN,
            ROTATE_SECS_MAX,
            ROTATE_SECS_DEFAULT,
        ),
        alert_enabled: parse_bool(get("XMonAlert").as_deref(), false),
        alert_cpu: parse_range(
            get("XMonAlertCpu"),
            50u8,
            99,
            alert_default.cpu_threshold as u8,
        ),
        alert_app_cpu: parse_range(
            get("XMonAlertAppCpu"),
            100u32,
            600,
            alert_default.app_cpu_threshold as u32,
        ),
        alert_for_secs: parse_range(
            get("XMonAlertForSecs"),
            5u64,
            300,
            alert_default.for_duration.as_secs(),
        ),
        alert_cooldown_min: parse_range(
            get("XMonAlertCooldownMin"),
            1u64,
            1440,
            alert_default.cooldown.as_secs() / 60,
        ),
        alert_repeat_min: parse_range(
            get("XMonAlertRepeatMin"),
            5u64,
            1440,
            alert_default.repeat.as_secs() / 60,
        ),
        leak_alert: parse_bool(get("XMonLeakAlert").as_deref(), false),
        dot_breath: parse_bool(get("XMonDotBreath").as_deref(), true),
        hidden_columns: parse_hidden_columns(get("XMonHiddenColumns").as_deref()),
    }
}

fn load() -> Settings {
    parse_settings(&|key| objc::defaults_string(key))
}

pub fn settings() -> Settings {
    let mut s = *SETTINGS.get_or_init(|| Mutex::new(load())).lock().unwrap();
    if let Some(v) = *BENCH_DOT_BREATH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap()
    {
        s.dot_breath = v;
    }
    s
}

// 仅 --bench 模式调用；返回上一次覆盖值，不触碰 NSUserDefaults
pub(crate) fn set_bench_dot_breath(v: Option<bool>) -> Option<bool> {
    let cell = BENCH_DOT_BREATH.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().unwrap();
    let prev = *guard;
    *guard = v;
    prev
}

fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    let cell = SETTINGS.get_or_init(|| Mutex::new(load()));
    let mut guard = cell.lock().unwrap();
    let before = *guard;
    f(&mut guard);
    let s = *guard;
    drop(guard);
    // 只写发生变化的 key（NSUserDefaults 自动持久化，无需 synchronize）
    if s.show_battery != before.show_battery {
        objc::defaults_set_string("XMonShowBattery", if s.show_battery { "1" } else { "0" });
    }
    if s.show_storage != before.show_storage {
        objc::defaults_set_string("XMonShowStorage", if s.show_storage { "1" } else { "0" });
    }
    if s.show_totals != before.show_totals {
        objc::defaults_set_string("XMonShowTotals", if s.show_totals { "1" } else { "0" });
    }
    if s.show_lag_analysis != before.show_lag_analysis {
        objc::defaults_set_string(
            "XMonShowLagAnalysis",
            if s.show_lag_analysis { "1" } else { "0" },
        );
    }
    if s.show_app_icons != before.show_app_icons {
        objc::defaults_set_string("XMonShowAppIcons", if s.show_app_icons { "1" } else { "0" });
    }
    if s.icon_style != before.icon_style {
        objc::defaults_set_string("XMonIconStyle", s.icon_style.as_name());
    }
    if s.lang != before.lang {
        objc::defaults_set_string("XMonLang", s.lang.as_name());
    }
    if s.status_mode != before.status_mode {
        objc::defaults_set_string("XMonStatusMode", s.status_mode.as_name());
    }
    if s.rotate_secs != before.rotate_secs {
        objc::defaults_set_string("XMonRotateInterval", &s.rotate_secs.to_string());
    }
    if s.alert_enabled != before.alert_enabled {
        objc::defaults_set_string("XMonAlert", if s.alert_enabled { "1" } else { "0" });
    }
    if s.alert_cpu != before.alert_cpu {
        objc::defaults_set_string("XMonAlertCpu", &s.alert_cpu.to_string());
    }
    if s.alert_app_cpu != before.alert_app_cpu {
        objc::defaults_set_string("XMonAlertAppCpu", &s.alert_app_cpu.to_string());
    }
    if s.alert_for_secs != before.alert_for_secs {
        objc::defaults_set_string("XMonAlertForSecs", &s.alert_for_secs.to_string());
    }
    if s.alert_cooldown_min != before.alert_cooldown_min {
        objc::defaults_set_string("XMonAlertCooldownMin", &s.alert_cooldown_min.to_string());
    }
    if s.alert_repeat_min != before.alert_repeat_min {
        objc::defaults_set_string("XMonAlertRepeatMin", &s.alert_repeat_min.to_string());
    }
    if s.leak_alert != before.leak_alert {
        objc::defaults_set_string("XMonLeakAlert", if s.leak_alert { "1" } else { "0" });
    }
    if s.dot_breath != before.dot_breath {
        objc::defaults_set_string("XMonDotBreath", if s.dot_breath { "1" } else { "0" });
    }
    if s.hidden_columns != before.hidden_columns {
        objc::defaults_set_string(
            "XMonHiddenColumns",
            &hidden_columns_string(s.hidden_columns),
        );
    }
    s
}

pub fn set_show_battery(v: bool) -> Settings {
    update(|s| s.show_battery = v)
}

pub fn set_show_storage(v: bool) -> Settings {
    update(|s| s.show_storage = v)
}

pub fn set_show_totals(v: bool) -> Settings {
    update(|s| s.show_totals = v)
}

pub fn set_show_lag_analysis(v: bool) -> Settings {
    update(|s| s.show_lag_analysis = v)
}

pub fn set_show_app_icons(v: bool) -> Settings {
    update(|s| s.show_app_icons = v)
}

pub fn set_icon_style(style: IconStyle) -> Settings {
    update(|s| s.icon_style = style)
}

pub fn set_lang(lang: Lang) -> Settings {
    update(|s| s.lang = lang)
}

pub fn set_status_mode(mode: StatusMode) -> Settings {
    update(|s| s.status_mode = mode)
}

pub fn set_rotate_secs(v: u8) -> Settings {
    update(|s| s.rotate_secs = clamp_rotate_secs(v))
}

pub fn set_dot_breath(v: bool) -> Settings {
    update(|s| s.dot_breath = v)
}

pub fn set_alert_enabled(v: bool) -> Settings {
    update(|s| s.alert_enabled = v)
}

// 纯 clamp 函数：与 parse_range 的上下界保持一致，便于无副作用单测
fn clamp_alert_cpu(v: u8) -> u8 {
    v.clamp(50, 99)
}

fn clamp_alert_app_cpu(v: u32) -> u32 {
    v.clamp(100, 600)
}

fn clamp_alert_for_secs(v: u64) -> u64 {
    v.clamp(5, 300)
}

fn clamp_alert_cooldown_min(v: u64) -> u64 {
    v.clamp(1, 1440)
}

fn clamp_alert_repeat_min(v: u64) -> u64 {
    v.clamp(5, 1440)
}

pub fn set_alert_cpu(v: u8) -> Settings {
    update(|s| s.alert_cpu = clamp_alert_cpu(v))
}

pub fn set_alert_app_cpu(v: u32) -> Settings {
    update(|s| s.alert_app_cpu = clamp_alert_app_cpu(v))
}

pub fn set_alert_for_secs(v: u64) -> Settings {
    update(|s| s.alert_for_secs = clamp_alert_for_secs(v))
}

pub fn set_alert_cooldown_min(v: u64) -> Settings {
    update(|s| s.alert_cooldown_min = clamp_alert_cooldown_min(v))
}

pub fn set_alert_repeat_min(v: u64) -> Settings {
    update(|s| s.alert_repeat_min = clamp_alert_repeat_min(v))
}

pub fn set_leak_alert(v: bool) -> Settings {
    update(|s| s.leak_alert = v)
}

// 纯换算：从 Settings 材质化告警状态机参数
// 整机 CPU 低于阈值 10 个百分点退出、应用 CPU 低于阈值 30 个百分点退出；
// 持续时长按秒，冷却与重发间隔由分钟换算为秒
pub fn alert_config_from(s: Settings) -> crate::alert::AlertConfig {
    crate::alert::AlertConfig {
        cpu_threshold: s.alert_cpu as f64,
        cpu_exit_threshold: s.alert_cpu as f64 - 10.0,
        app_cpu_threshold: s.alert_app_cpu as f64,
        app_cpu_exit_threshold: s.alert_app_cpu as f64 - 30.0,
        for_duration: Duration::from_secs(s.alert_for_secs),
        cooldown: Duration::from_secs(s.alert_cooldown_min * 60),
        repeat: Duration::from_secs(s.alert_repeat_min * 60),
    }
}

pub fn leak_alert_enabled() -> bool {
    settings().leak_alert
}

// 上次排序偏好写入 NSUserDefaults，重启后保留；无记录时默认 CPU 降序
fn load_sort_pref() -> SortPref {
    let key = objc::defaults_string("XMonSortKey")
        .and_then(|s| SortKey::from_name(&s))
        .unwrap_or(SortKey::Cpu);
    let dir = objc::defaults_string("XMonSortDir")
        .and_then(|s| SortDir::from_name(&s))
        .unwrap_or(SortDir::Desc);
    SortPref { key, dir }
}

pub fn sort_pref() -> SortPref {
    *SORT
        .get_or_init(|| Mutex::new(load_sort_pref()))
        .lock()
        .unwrap()
}

// 点击表头：点同一列切换升降序，点新列重置为降序
pub fn next_sort_pref(cur: SortPref, clicked: SortKey) -> SortPref {
    if clicked == cur.key {
        let dir = match cur.dir {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        };
        SortPref { key: clicked, dir }
    } else {
        SortPref {
            key: clicked,
            dir: SortDir::Desc,
        }
    }
}

// 点击表头立即切换并持久化偏好
pub fn click_header(clicked: SortKey) {
    let cell = SORT.get_or_init(|| Mutex::new(load_sort_pref()));
    let mut guard = cell.lock().unwrap();
    let next = next_sort_pref(*guard, clicked);
    *guard = next;
    drop(guard);
    objc::defaults_set_string("XMonSortKey", next.key.as_name());
    objc::defaults_set_string("XMonSortDir", next.dir.as_name());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn sort_dir_toggles_and_resets_on_new_column() {
        let def = SortPref {
            key: SortKey::Cpu,
            dir: SortDir::Desc,
        };
        // 点当前列切换方向
        let asc = next_sort_pref(def, SortKey::Cpu);
        assert_eq!((asc.key, asc.dir), (SortKey::Cpu, SortDir::Asc));
        let desc = next_sort_pref(asc, SortKey::Cpu);
        assert_eq!((desc.key, desc.dir), (SortKey::Cpu, SortDir::Desc));
        // 点新列重置为降序
        let mem = next_sort_pref(asc, SortKey::Mem);
        assert_eq!((mem.key, mem.dir), (SortKey::Mem, SortDir::Desc));
    }

    fn parse(map: &[(&str, &str)]) -> Settings {
        let m: HashMap<&str, &str> = map.iter().copied().collect();
        parse_settings(&|k| m.get(k).map(|v| v.to_string()))
    }

    #[test]
    fn defaults_show_all_panels_and_english() {
        let s = parse(&[]);
        assert!(s.show_battery);
        assert!(s.show_storage);
        assert!(s.show_totals);
        assert!(s.show_lag_analysis);
        assert!(s.show_app_icons);
        assert_eq!(s.icon_style, IconStyle::Color);
        assert_eq!(s.lang, Lang::En);
        assert_eq!(s.status_mode, StatusMode::Rotate);
        assert_eq!(s.rotate_secs, 5);
        assert!(s.dot_breath);
        assert!(!s.alert_enabled);
        // 告警参数默认值单一来源 AlertConfig::default()
        assert_eq!(s.alert_cpu, 75);
        assert_eq!(s.alert_app_cpu, 150);
        assert_eq!(s.alert_for_secs, 10);
        assert_eq!(s.alert_cooldown_min, 15);
        assert_eq!(s.alert_repeat_min, 30);
        assert_eq!(s.hidden_columns, 0);
        assert!(hidden_column_keys(s).is_empty());
    }

    #[test]
    fn persisted_values_override_defaults() {
        let s = parse(&[
            ("XMonShowBattery", "0"),
            ("XMonShowStorage", "0"),
            ("XMonShowTotals", "0"),
            ("XMonShowLagAnalysis", "0"),
            ("XMonShowAppIcons", "0"),
            ("XMonIconStyle", "mono"),
            ("XMonLang", "zh"),
            ("XMonStatusMode", "cpu"),
            ("XMonRotateInterval", "12"),
            ("XMonDotBreath", "0"),
            ("XMonAlert", "1"),
            ("XMonAlertCpu", "70"),
            ("XMonAlertAppCpu", "200"),
            ("XMonAlertForSecs", "20"),
            ("XMonAlertCooldownMin", "30"),
            ("XMonAlertRepeatMin", "45"),
            ("XMonHiddenColumns", "mem,net"),
        ]);
        assert!(!s.show_battery);
        assert!(!s.show_storage);
        assert!(!s.show_totals);
        assert!(!s.show_lag_analysis);
        assert!(!s.show_app_icons);
        assert_eq!(s.icon_style, IconStyle::Mono);
        assert_eq!(s.lang, Lang::Zh);
        assert_eq!(s.status_mode, StatusMode::Cpu);
        assert_eq!(s.rotate_secs, 12);
        assert!(!s.dot_breath);
        assert!(s.alert_enabled);
        assert_eq!(s.alert_cpu, 70);
        assert_eq!(s.alert_app_cpu, 200);
        assert_eq!(s.alert_for_secs, 20);
        assert_eq!(s.alert_cooldown_min, 30);
        assert_eq!(s.alert_repeat_min, 45);
        assert_eq!(s.hidden_columns, (1 << 1) | (1 << 3));
        assert_eq!(hidden_column_keys(s), vec![SortKey::Mem, SortKey::Net]);
        assert!(is_column_hidden(s, SortKey::Mem));
        assert!(is_column_hidden(s, SortKey::Net));
        assert!(!is_column_hidden(s, SortKey::Cpu));
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let s = parse(&[
            ("XMonShowBattery", "yes"),
            ("XMonShowStorage", "1"),
            ("XMonLang", "fr"),
            ("XMonStatusMode", "bogus"),
            ("XMonRotateInterval", "1"),
            ("XMonAlert", "maybe"),
            ("XMonAlertCpu", "20"),
            ("XMonAlertAppCpu", "50"),
            ("XMonAlertForSecs", "1"),
            ("XMonAlertCooldownMin", "0"),
            ("XMonAlertRepeatMin", "9999"),
            ("XMonHiddenColumns", "unknown,999,"),
        ]);
        assert!(s.show_battery);
        assert!(s.show_storage);
        assert!(s.show_totals);
        assert!(s.show_lag_analysis);
        assert!(s.show_app_icons);
        assert_eq!(s.icon_style, IconStyle::Color);
        assert_eq!(s.lang, Lang::En);
        assert_eq!(s.status_mode, StatusMode::Rotate);
        assert_eq!(s.rotate_secs, 5);
        assert!(!s.alert_enabled);
        assert_eq!(s.alert_cpu, 75);
        assert_eq!(s.alert_app_cpu, 150);
        assert_eq!(s.alert_for_secs, 10);
        assert_eq!(s.alert_cooldown_min, 15);
        assert_eq!(s.alert_repeat_min, 30);
        assert_eq!(s.hidden_columns, 0);
    }

    #[test]
    fn rotate_interval_clamps_to_supported_range() {
        assert_eq!(parse(&[("XMonRotateInterval", "8")]).rotate_secs, 8);
        assert_eq!(parse(&[("XMonRotateInterval", "30")]).rotate_secs, 30);
        assert_eq!(parse(&[("XMonRotateInterval", "4")]).rotate_secs, 5);
        assert_eq!(parse(&[("XMonRotateInterval", "99")]).rotate_secs, 5);
        // 解析边界与 setter 的 clamp 策略共用同一组常量
        assert_eq!(clamp_rotate_secs(0), ROTATE_SECS_MIN);
        assert_eq!(clamp_rotate_secs(5), ROTATE_SECS_MIN);
        assert_eq!(clamp_rotate_secs(30), ROTATE_SECS_MAX);
        assert_eq!(clamp_rotate_secs(u8::MAX), ROTATE_SECS_MAX);
    }

    #[test]
    fn icon_style_names_roundtrip_for_persistence() {
        for style in [IconStyle::Color, IconStyle::Mono] {
            assert_eq!(IconStyle::from_name(style.as_name()), Some(style));
        }
        assert_eq!(IconStyle::from_name("bogus"), None);
    }

    #[test]
    fn status_mode_names_roundtrip_for_persistence() {
        for mode in [
            StatusMode::Rotate,
            StatusMode::Cpu,
            StatusMode::Memory,
            StatusMode::Dot,
        ] {
            assert_eq!(StatusMode::from_name(mode.as_name()), Some(mode));
        }
        assert_eq!(StatusMode::from_name(""), None);
    }

    #[test]
    fn alert_config_defaults_and_overrides() {
        let s = parse(&[]);
        assert_eq!(s.alert_cpu, 75);
        assert_eq!(s.alert_app_cpu, 150);
        assert_eq!(s.alert_for_secs, 10);
        assert_eq!(s.alert_cooldown_min, 15);
        assert_eq!(s.alert_repeat_min, 30);
        assert!(!s.leak_alert);

        let s = parse(&[
            ("XMonAlertCpu", "70"),
            ("XMonAlertAppCpu", "200"),
            ("XMonAlertForSecs", "20"),
            ("XMonAlertCooldownMin", "10"),
            ("XMonAlertRepeatMin", "15"),
            ("XMonLeakAlert", "1"),
        ]);
        assert_eq!(s.alert_cpu, 70);
        assert_eq!(s.alert_app_cpu, 200);
        assert_eq!(s.alert_for_secs, 20);
        assert_eq!(s.alert_cooldown_min, 10);
        assert_eq!(s.alert_repeat_min, 15);
        assert!(s.leak_alert);

        // 越界值回退到默认值
        let s = parse(&[
            ("XMonAlertCpu", "20"),
            ("XMonAlertAppCpu", "50"),
            ("XMonAlertForSecs", "1"),
            ("XMonAlertCooldownMin", "9999"),
            ("XMonAlertRepeatMin", "1"),
        ]);
        assert_eq!(s.alert_cpu, 75);
        assert_eq!(s.alert_app_cpu, 150);
        assert_eq!(s.alert_for_secs, 10);
        assert_eq!(s.alert_cooldown_min, 15);
        assert_eq!(s.alert_repeat_min, 30);
    }

    #[test]
    fn alert_app_cpu_uses_own_range_not_system_cpu_range() {
        // 150 合法且不会被整机 CPU 的 50..=99 边界误判
        assert_eq!(parse(&[("XMonAlertAppCpu", "150")]).alert_app_cpu, 150);
        assert_eq!(parse(&[("XMonAlertAppCpu", "100")]).alert_app_cpu, 100);
        assert_eq!(parse(&[("XMonAlertAppCpu", "600")]).alert_app_cpu, 600);
        // 越界值回退默认 150
        assert_eq!(parse(&[("XMonAlertAppCpu", "50")]).alert_app_cpu, 150);
        assert_eq!(parse(&[("XMonAlertAppCpu", "999")]).alert_app_cpu, 150);
    }

    #[test]
    fn parse_range_includes_bounds_and_falls_back_outside() {
        // 整机 CPU 阈值 50..=99，默认 75
        assert_eq!(parse_range(Some("50".into()), 50u8, 99, 75), 50);
        assert_eq!(parse_range(Some("99".into()), 50u8, 99, 75), 99);
        assert_eq!(parse_range(Some("49".into()), 50u8, 99, 75), 75);
        assert_eq!(parse_range(Some("100".into()), 50u8, 99, 75), 75);
        // 应用 CPU 阈值 100..=600，默认 150
        assert_eq!(parse_range(Some("100".into()), 100u32, 600, 150), 100);
        assert_eq!(parse_range(Some("600".into()), 100u32, 600, 150), 600);
        assert_eq!(parse_range(Some("99".into()), 100u32, 600, 150), 150);
        assert_eq!(parse_range(Some("601".into()), 100u32, 600, 150), 150);
        // 持续时长 5..=300，默认 10
        assert_eq!(parse_range(Some("5".into()), 5u64, 300, 10), 5);
        assert_eq!(parse_range(Some("300".into()), 5u64, 300, 10), 300);
        assert_eq!(parse_range(Some("4".into()), 5u64, 300, 10), 10);
        assert_eq!(parse_range(Some("301".into()), 5u64, 300, 10), 10);
        // 冷却分钟 1..=1440，默认 15
        assert_eq!(parse_range(Some("1".into()), 1u64, 1440, 15), 1);
        assert_eq!(parse_range(Some("1440".into()), 1u64, 1440, 15), 1440);
        assert_eq!(parse_range(Some("0".into()), 1u64, 1440, 15), 15);
        assert_eq!(parse_range(Some("1441".into()), 1u64, 1440, 15), 15);
        // 重发分钟 5..=1440，默认 30
        assert_eq!(parse_range(Some("5".into()), 5u64, 1440, 30), 5);
        assert_eq!(parse_range(Some("1440".into()), 5u64, 1440, 30), 1440);
        assert_eq!(parse_range(Some("4".into()), 5u64, 1440, 30), 30);
        assert_eq!(parse_range(Some("1441".into()), 5u64, 1440, 30), 30);
        // 非法字符串与缺失值同样回退默认值
        assert_eq!(parse_range(Some("abc".into()), 50u8, 99, 75), 75);
        assert_eq!(parse_range::<u8>(None, 50, 99, 75), 75);
    }

    #[test]
    fn alert_setters_clamp_to_allowed_ranges() {
        assert_eq!(clamp_alert_cpu(0), 50);
        assert_eq!(clamp_alert_cpu(49), 50);
        assert_eq!(clamp_alert_cpu(50), 50);
        assert_eq!(clamp_alert_cpu(99), 99);
        assert_eq!(clamp_alert_cpu(100), 99);
        assert_eq!(clamp_alert_cpu(u8::MAX), 99);

        assert_eq!(clamp_alert_app_cpu(0), 100);
        assert_eq!(clamp_alert_app_cpu(99), 100);
        assert_eq!(clamp_alert_app_cpu(100), 100);
        assert_eq!(clamp_alert_app_cpu(150), 150);
        assert_eq!(clamp_alert_app_cpu(600), 600);
        assert_eq!(clamp_alert_app_cpu(601), 600);
        assert_eq!(clamp_alert_app_cpu(u32::MAX), 600);

        assert_eq!(clamp_alert_for_secs(0), 5);
        assert_eq!(clamp_alert_for_secs(4), 5);
        assert_eq!(clamp_alert_for_secs(5), 5);
        assert_eq!(clamp_alert_for_secs(300), 300);
        assert_eq!(clamp_alert_for_secs(301), 300);
        assert_eq!(clamp_alert_for_secs(u64::MAX), 300);

        assert_eq!(clamp_alert_cooldown_min(0), 1);
        assert_eq!(clamp_alert_cooldown_min(1), 1);
        assert_eq!(clamp_alert_cooldown_min(1440), 1440);
        assert_eq!(clamp_alert_cooldown_min(1441), 1440);
        assert_eq!(clamp_alert_cooldown_min(u64::MAX), 1440);

        assert_eq!(clamp_alert_repeat_min(0), 5);
        assert_eq!(clamp_alert_repeat_min(4), 5);
        assert_eq!(clamp_alert_repeat_min(5), 5);
        assert_eq!(clamp_alert_repeat_min(1440), 1440);
        assert_eq!(clamp_alert_repeat_min(1441), 1440);
        assert_eq!(clamp_alert_repeat_min(u64::MAX), 1440);
    }

    #[test]
    fn alert_config_converts_exit_threshold_and_cooldown() {
        let def = alert_config_from(parse(&[]));
        assert_eq!(def.cpu_threshold, 75.0);
        assert_eq!(def.cpu_exit_threshold, 65.0);
        assert_eq!(def.cpu_exit_threshold, def.cpu_threshold - 10.0);
        assert_eq!(def.app_cpu_threshold, 150.0);
        assert_eq!(def.app_cpu_exit_threshold, 120.0);
        assert_eq!(def.app_cpu_exit_threshold, def.app_cpu_threshold - 30.0);
        assert_eq!(def.for_duration, Duration::from_secs(10));
        assert_eq!(def.cooldown, Duration::from_secs(15 * 60));
        assert_eq!(def.repeat, Duration::from_secs(30 * 60));

        let custom = alert_config_from(parse(&[
            ("XMonAlertCpu", "70"),
            ("XMonAlertAppCpu", "200"),
            ("XMonAlertForSecs", "20"),
            ("XMonAlertCooldownMin", "10"),
            ("XMonAlertRepeatMin", "15"),
        ]));
        assert_eq!(custom.cpu_threshold, 70.0);
        assert_eq!(custom.cpu_exit_threshold, 60.0);
        assert_eq!(custom.cpu_exit_threshold, custom.cpu_threshold - 10.0);
        assert_eq!(custom.app_cpu_threshold, 200.0);
        assert_eq!(custom.app_cpu_exit_threshold, 170.0);
        assert_eq!(
            custom.app_cpu_exit_threshold,
            custom.app_cpu_threshold - 30.0
        );
        assert_eq!(custom.for_duration, Duration::from_secs(20));
        assert_eq!(custom.cooldown, Duration::from_secs(10 * 60));
        assert_eq!(custom.repeat, Duration::from_secs(15 * 60));

        let bounds = alert_config_from(parse(&[
            ("XMonAlertCpu", "50"),
            ("XMonAlertAppCpu", "600"),
            ("XMonAlertForSecs", "300"),
            ("XMonAlertCooldownMin", "1440"),
            ("XMonAlertRepeatMin", "1440"),
        ]));
        assert_eq!(bounds.cpu_threshold, 50.0);
        assert_eq!(bounds.cpu_exit_threshold, 40.0);
        assert_eq!(bounds.cpu_exit_threshold, bounds.cpu_threshold - 10.0);
        assert_eq!(bounds.app_cpu_threshold, 600.0);
        assert_eq!(bounds.app_cpu_exit_threshold, 570.0);
        assert_eq!(
            bounds.app_cpu_exit_threshold,
            bounds.app_cpu_threshold - 30.0
        );
        assert_eq!(bounds.for_duration, Duration::from_secs(300));
        assert_eq!(bounds.cooldown, Duration::from_secs(1440 * 60));
        assert_eq!(bounds.repeat, Duration::from_secs(1440 * 60));
    }

    #[test]
    fn hidden_columns_parse_ignores_unknown_and_keeps_one_visible() {
        assert_eq!(parse_hidden_columns(None), 0);
        assert_eq!(parse_hidden_columns(Some("")), 0);
        assert_eq!(parse_hidden_columns(Some(" , , ")), 0);
        // 旧配置残留的已废弃列名应被忽略（bit0=Cpu, bit3=Net）
        assert_eq!(parse_hidden_columns(Some("gpu")), 0, "旧 gpu 列忽略");
        assert_eq!(
            parse_hidden_columns(Some("cpu, gpu ,bogus,net")),
            0b01001,
            "旧配置残留的已废弃列名应被忽略"
        );
        assert_eq!(parse_hidden_columns(Some("disk,cpu,cpu")), 0b10001);
        // 5 位掩码下隐藏 4 列仍保留 1 列可见
        assert_eq!(parse_hidden_columns(Some("cpu,mem,count,net")), 0b01111);
        let keep_one = parse(&[("XMonHiddenColumns", "cpu,mem,count,net")]);
        assert_eq!(
            crate::layout::visible_data_columns(&hidden_column_keys(keep_one)),
            vec![SortKey::Disk],
            "至少保留 1 列可见"
        );
        // 全隐藏的非法持久化值回退为全部显示
        assert_eq!(parse_hidden_columns(Some("cpu,mem,count,net,disk")), 0);
    }

    #[test]
    fn hidden_columns_mask_roundtrip_for_persistence() {
        for mask in 0..ALL_HIDDEN_MASK {
            let s = parse(&[("XMonHiddenColumns", &hidden_columns_string(mask))]);
            assert_eq!(s.hidden_columns, mask, "mask {mask}");
            let expected: Vec<SortKey> = ALL_DATA_COLUMNS
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1u8 << *i) != 0)
                .map(|(_, &k)| k)
                .collect();
            assert_eq!(hidden_column_keys(s), expected);
            for (i, &key) in ALL_DATA_COLUMNS.iter().enumerate() {
                assert_eq!(is_column_hidden(s, key), mask & (1u8 << i) != 0);
            }
        }
    }

    #[test]
    fn toggle_hidden_bits_keeps_at_least_one_visible() {
        let mut mask = 0u8;
        for &key in &ALL_DATA_COLUMNS[..ALL_DATA_COLUMNS.len() - 1] {
            mask = toggle_hidden_bits(mask, key);
            let s = Settings {
                hidden_columns: mask,
                ..parse(&[])
            };
            assert!(is_column_hidden(s, key));
        }
        // 再隐藏最后一列会被拒绝并保持原掩码
        let last = ALL_DATA_COLUMNS[ALL_DATA_COLUMNS.len() - 1];
        assert_eq!(toggle_hidden_bits(mask, last), mask);
        // 再次切换可取消隐藏（bit1=Mem）
        assert_eq!(toggle_hidden_bits(mask, SortKey::Mem), mask ^ (1 << 1));
    }

    #[test]
    fn hiding_current_sort_key_switches_to_first_visible_column() {
        // 纯函数推导，不触碰全局 SORT 与 NSUserDefaults
        let cur = SortPref {
            key: SortKey::Cpu,
            dir: SortDir::Asc,
        };
        let s = parse(&[("XMonHiddenColumns", "cpu")]);
        let next = sort_pref_for_visible_columns(cur, s);
        assert_eq!((next.key, next.dir), (SortKey::Mem, SortDir::Desc));
        let s = parse(&[("XMonHiddenColumns", "cpu,mem,count")]);
        let next = sort_pref_for_visible_columns(cur, s);
        assert_eq!((next.key, next.dir), (SortKey::Net, SortDir::Desc));
        // 隐藏当前磁盘排序列时回退到首个可见列 Cpu
        let cur = SortPref {
            key: SortKey::Disk,
            dir: SortDir::Desc,
        };
        let s = parse(&[("XMonHiddenColumns", "disk")]);
        let next = sort_pref_for_visible_columns(cur, s);
        assert_eq!((next.key, next.dir), (SortKey::Cpu, SortDir::Desc));
    }

    #[test]
    fn hiding_other_column_keeps_sort_pref_unchanged() {
        let cur = SortPref {
            key: SortKey::Cpu,
            dir: SortDir::Asc,
        };
        let s = parse(&[("XMonHiddenColumns", "net,disk")]);
        let next = sort_pref_for_visible_columns(cur, s);
        assert_eq!((next.key, next.dir), (cur.key, cur.dir));
    }
}
