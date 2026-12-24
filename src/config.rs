// 用户配置：看板开关、界面语言、状态栏模式、告警参数、泄漏观察哨与排序偏好；
// 持久化到 NSUserDefaults。设置菜单内切换即时生效；外部 `defaults write` 需重启应用。

use crate::i18n::Lang;
use crate::layout::{SortDir, SortKey};
use crate::objc;
use std::sync::{Mutex, OnceLock};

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
    pub alert_cpu: u8,           // 整机 CPU 告警阈值（50..=99，默认 90）
    pub alert_streak: u32,       // 连续超限采样次数（1..=60，默认 3）
    pub alert_cooldown_min: u64, // 同类通知冷却分钟数（1..=1440，默认 30）
    pub leak_alert: bool,        // 内存泄漏观察哨（默认关闭）
}

static SETTINGS: OnceLock<Mutex<Settings>> = OnceLock::new();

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
        alert_streak: parse_range(get("XMonAlertStreak"), 1u32, 60, alert_default.streak),
        alert_cooldown_min: parse_range(
            get("XMonAlertCooldownMin"),
            1u64,
            1440,
            alert_default.cooldown.as_secs() / 60,
        ),
        leak_alert: parse_bool(get("XMonLeakAlert").as_deref(), false),
        dot_breath: parse_bool(get("XMonDotBreath").as_deref(), true),
    }
}

fn load() -> Settings {
    parse_settings(&|key| objc::defaults_string(key))
}

pub fn settings() -> Settings {
    *SETTINGS.get_or_init(|| Mutex::new(load())).lock().unwrap()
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
    if s.alert_streak != before.alert_streak {
        objc::defaults_set_string("XMonAlertStreak", &s.alert_streak.to_string());
    }
    if s.alert_cooldown_min != before.alert_cooldown_min {
        objc::defaults_set_string("XMonAlertCooldownMin", &s.alert_cooldown_min.to_string());
    }
    if s.leak_alert != before.leak_alert {
        objc::defaults_set_string("XMonLeakAlert", if s.leak_alert { "1" } else { "0" });
    }
    if s.dot_breath != before.dot_breath {
        objc::defaults_set_string("XMonDotBreath", if s.dot_breath { "1" } else { "0" });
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

fn clamp_alert_streak(v: u32) -> u32 {
    v.clamp(1, 60)
}

fn clamp_alert_cooldown_min(v: u64) -> u64 {
    v.clamp(1, 1440)
}

pub fn set_alert_cpu(v: u8) -> Settings {
    update(|s| s.alert_cpu = clamp_alert_cpu(v))
}

pub fn set_alert_streak(v: u32) -> Settings {
    update(|s| s.alert_streak = clamp_alert_streak(v))
}

pub fn set_alert_cooldown_min(v: u64) -> Settings {
    update(|s| s.alert_cooldown_min = clamp_alert_cooldown_min(v))
}

pub fn set_leak_alert(v: bool) -> Settings {
    update(|s| s.leak_alert = v)
}

// 纯换算：从 Settings 材质化告警状态机参数（阈值减 10 为迟滞下限，冷却分钟换算为秒）
pub fn alert_config_from(s: Settings) -> crate::alert::AlertConfig {
    crate::alert::AlertConfig {
        cpu_threshold: s.alert_cpu as f64,
        cpu_exit_threshold: s.alert_cpu as f64 - 10.0,
        streak: s.alert_streak,
        cooldown: std::time::Duration::from_secs(s.alert_cooldown_min * 60),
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
        assert_eq!(s.alert_cpu, 90);
        assert_eq!(s.alert_streak, 3);
        assert_eq!(s.alert_cooldown_min, 30);
        assert!(!s.leak_alert);

        let s = parse(&[
            ("XMonAlertCpu", "70"),
            ("XMonAlertStreak", "5"),
            ("XMonAlertCooldownMin", "10"),
            ("XMonLeakAlert", "1"),
        ]);
        assert_eq!(s.alert_cpu, 70);
        assert_eq!(s.alert_streak, 5);
        assert_eq!(s.alert_cooldown_min, 10);
        assert!(s.leak_alert);

        // 越界值回退到默认值
        let s = parse(&[
            ("XMonAlertCpu", "20"),
            ("XMonAlertStreak", "0"),
            ("XMonAlertCooldownMin", "9999"),
        ]);
        assert_eq!(s.alert_cpu, 90);
        assert_eq!(s.alert_streak, 3);
        assert_eq!(s.alert_cooldown_min, 30);
    }

    #[test]
    fn parse_range_includes_bounds_and_falls_back_outside() {
        // CPU 阈值 50..=99，默认 90
        assert_eq!(parse_range(Some("50".into()), 50u8, 99, 90), 50);
        assert_eq!(parse_range(Some("99".into()), 50u8, 99, 90), 99);
        assert_eq!(parse_range(Some("49".into()), 50u8, 99, 90), 90);
        assert_eq!(parse_range(Some("100".into()), 50u8, 99, 90), 90);
        // 连续次数 1..=60，默认 3
        assert_eq!(parse_range(Some("1".into()), 1u32, 60, 3), 1);
        assert_eq!(parse_range(Some("60".into()), 1u32, 60, 3), 60);
        assert_eq!(parse_range(Some("0".into()), 1u32, 60, 3), 3);
        assert_eq!(parse_range(Some("61".into()), 1u32, 60, 3), 3);
        // 冷却分钟 1..=1440，默认 30
        assert_eq!(parse_range(Some("1".into()), 1u64, 1440, 30), 1);
        assert_eq!(parse_range(Some("1440".into()), 1u64, 1440, 30), 1440);
        assert_eq!(parse_range(Some("0".into()), 1u64, 1440, 30), 30);
        assert_eq!(parse_range(Some("1441".into()), 1u64, 1440, 30), 30);
        // 非法字符串与缺失值同样回退默认值
        assert_eq!(parse_range(Some("abc".into()), 50u8, 99, 90), 90);
        assert_eq!(parse_range::<u8>(None, 50, 99, 90), 90);
    }

    #[test]
    fn alert_setters_clamp_to_allowed_ranges() {
        assert_eq!(clamp_alert_cpu(0), 50);
        assert_eq!(clamp_alert_cpu(49), 50);
        assert_eq!(clamp_alert_cpu(50), 50);
        assert_eq!(clamp_alert_cpu(99), 99);
        assert_eq!(clamp_alert_cpu(100), 99);
        assert_eq!(clamp_alert_cpu(u8::MAX), 99);

        assert_eq!(clamp_alert_streak(0), 1);
        assert_eq!(clamp_alert_streak(1), 1);
        assert_eq!(clamp_alert_streak(60), 60);
        assert_eq!(clamp_alert_streak(61), 60);
        assert_eq!(clamp_alert_streak(u32::MAX), 60);

        assert_eq!(clamp_alert_cooldown_min(0), 1);
        assert_eq!(clamp_alert_cooldown_min(1), 1);
        assert_eq!(clamp_alert_cooldown_min(1440), 1440);
        assert_eq!(clamp_alert_cooldown_min(1441), 1440);
        assert_eq!(clamp_alert_cooldown_min(u64::MAX), 1440);
    }

    #[test]
    fn alert_config_converts_exit_threshold_and_cooldown() {
        let def = alert_config_from(parse(&[]));
        assert_eq!(def.cpu_threshold, 90.0);
        assert_eq!(def.cpu_exit_threshold, def.cpu_threshold - 10.0);
        assert_eq!(def.streak, 3);
        assert_eq!(def.cooldown, std::time::Duration::from_secs(30 * 60));

        let custom = alert_config_from(parse(&[
            ("XMonAlertCpu", "70"),
            ("XMonAlertStreak", "5"),
            ("XMonAlertCooldownMin", "10"),
        ]));
        assert_eq!(custom.cpu_threshold, 70.0);
        assert_eq!(custom.cpu_exit_threshold, 60.0);
        assert_eq!(custom.cpu_exit_threshold, custom.cpu_threshold - 10.0);
        assert_eq!(custom.streak, 5);
        assert_eq!(custom.cooldown, std::time::Duration::from_secs(10 * 60));

        let bounds = alert_config_from(parse(&[
            ("XMonAlertCpu", "50"),
            ("XMonAlertStreak", "60"),
            ("XMonAlertCooldownMin", "1440"),
        ]));
        assert_eq!(bounds.cpu_exit_threshold, bounds.cpu_threshold - 10.0);
        assert_eq!(bounds.cooldown, std::time::Duration::from_secs(1440 * 60));
    }
}
