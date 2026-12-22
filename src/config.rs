// 用户配置：显示电池/存储看板、界面语言、排序偏好；持久化到 NSUserDefaults。
// 兼容外部修改：`defaults write com.echo.x-monitor XMonLang en` 后重启生效。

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    pub show_battery: bool,
    pub show_storage: bool,
    pub lang: Lang,
    pub status_mode: StatusMode,
    pub alert_enabled: bool,
}

static SETTINGS: OnceLock<Mutex<Settings>> = OnceLock::new();

fn parse_bool(raw: Option<&str>, default: bool) -> bool {
    match raw {
        Some("0") => false,
        Some("1") => true,
        _ => default,
    }
}

// 纯解析：缺省显示全部看板、界面英文（可在设置中切换为简体中文）、
// 状态栏轮播应用、高负载通知关闭（opt-in）
fn parse_settings(get: &dyn Fn(&str) -> Option<String>) -> Settings {
    Settings {
        show_battery: parse_bool(get("XMonShowBattery").as_deref(), true),
        show_storage: parse_bool(get("XMonShowStorage").as_deref(), true),
        lang: get("XMonLang")
            .and_then(|s| Lang::from_name(&s))
            .unwrap_or(Lang::En),
        status_mode: get("XMonStatusMode")
            .and_then(|s| StatusMode::from_name(&s))
            .unwrap_or(StatusMode::Rotate),
        alert_enabled: parse_bool(get("XMonAlert").as_deref(), false),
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
    if s.lang != before.lang {
        objc::defaults_set_string("XMonLang", s.lang.as_name());
    }
    if s.status_mode != before.status_mode {
        objc::defaults_set_string("XMonStatusMode", s.status_mode.as_name());
    }
    if s.alert_enabled != before.alert_enabled {
        objc::defaults_set_string("XMonAlert", if s.alert_enabled { "1" } else { "0" });
    }
    s
}

pub fn set_show_battery(v: bool) -> Settings {
    update(|s| s.show_battery = v)
}

pub fn set_show_storage(v: bool) -> Settings {
    update(|s| s.show_storage = v)
}

pub fn set_lang(lang: Lang) -> Settings {
    update(|s| s.lang = lang)
}

pub fn set_status_mode(mode: StatusMode) -> Settings {
    update(|s| s.status_mode = mode)
}

pub fn set_alert_enabled(v: bool) -> Settings {
    update(|s| s.alert_enabled = v)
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
        assert_eq!(s.lang, Lang::En);
        assert_eq!(s.status_mode, StatusMode::Rotate);
        assert!(!s.alert_enabled);
    }

    #[test]
    fn persisted_values_override_defaults() {
        let s = parse(&[
            ("XMonShowBattery", "0"),
            ("XMonShowStorage", "0"),
            ("XMonLang", "zh"),
            ("XMonStatusMode", "cpu"),
            ("XMonAlert", "1"),
        ]);
        assert!(!s.show_battery);
        assert!(!s.show_storage);
        assert_eq!(s.lang, Lang::Zh);
        assert_eq!(s.status_mode, StatusMode::Cpu);
        assert!(s.alert_enabled);
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let s = parse(&[
            ("XMonShowBattery", "yes"),
            ("XMonShowStorage", "1"),
            ("XMonLang", "fr"),
            ("XMonStatusMode", "bogus"),
            ("XMonAlert", "maybe"),
        ]);
        assert!(s.show_battery);
        assert!(s.show_storage);
        assert_eq!(s.lang, Lang::En);
        assert_eq!(s.status_mode, StatusMode::Rotate);
        assert!(!s.alert_enabled);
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
}
