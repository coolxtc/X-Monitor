// 用户配置：显示电池/存储看板、界面语言；持久化到 NSUserDefaults。
// 兼容外部修改：`defaults write com.echo.x-monitor XMonLang en` 后重启生效。

use crate::i18n::Lang;
use crate::objc;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    pub show_battery: bool,
    pub show_storage: bool,
    pub lang: Lang,
}

static SETTINGS: OnceLock<Mutex<Settings>> = OnceLock::new();

fn parse_bool(raw: Option<&str>, default: bool) -> bool {
    match raw {
        Some("0") => false,
        Some("1") => true,
        _ => default,
    }
}

// 纯解析：缺省值 = 显示全部看板 + 跟随系统首选语言
fn parse_settings(
    get: &dyn Fn(&str) -> Option<String>,
    system_lang: Lang,
) -> Settings {
    Settings {
        show_battery: parse_bool(get("XMonShowBattery").as_deref(), true),
        show_storage: parse_bool(get("XMonShowStorage").as_deref(), true),
        lang: get("XMonLang")
            .and_then(|s| Lang::from_name(&s))
            .unwrap_or(system_lang),
    }
}

fn load() -> Settings {
    let system_lang = Lang::from_preferred(objc::preferred_language().as_deref());
    parse_settings(&|key| objc::defaults_string(key), system_lang)
}

pub fn settings() -> Settings {
    *SETTINGS
        .get_or_init(|| Mutex::new(load()))
        .lock()
        .unwrap()
}

fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    let cell = SETTINGS.get_or_init(|| Mutex::new(load()));
    let mut guard = cell.lock().unwrap();
    f(&mut guard);
    let s = *guard;
    drop(guard);
    objc::defaults_set_string("XMonShowBattery", if s.show_battery { "1" } else { "0" });
    objc::defaults_set_string("XMonShowStorage", if s.show_storage { "1" } else { "0" });
    objc::defaults_set_string("XMonLang", s.lang.as_name());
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn parse(map: &[(&str, &str)], system: Lang) -> Settings {
        let m: HashMap<&str, &str> = map.iter().copied().collect();
        parse_settings(&|k| m.get(k).map(|v| v.to_string()), system)
    }

    #[test]
    fn defaults_show_all_panels_and_follow_system_language() {
        let s = parse(&[], Lang::Zh);
        assert!(s.show_battery);
        assert!(s.show_storage);
        assert_eq!(s.lang, Lang::Zh);
        let s_en = parse(&[], Lang::En);
        assert_eq!(s_en.lang, Lang::En);
    }

    #[test]
    fn persisted_values_override_defaults() {
        let s = parse(
            &[
                ("XMonShowBattery", "0"),
                ("XMonShowStorage", "0"),
                ("XMonLang", "en"),
            ],
            Lang::Zh,
        );
        assert!(!s.show_battery);
        assert!(!s.show_storage);
        assert_eq!(s.lang, Lang::En);
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let s = parse(
            &[
                ("XMonShowBattery", "yes"),
                ("XMonShowStorage", "1"),
                ("XMonLang", "fr"),
            ],
            Lang::En,
        );
        assert!(s.show_battery);
        assert!(s.show_storage);
        assert_eq!(s.lang, Lang::En);
    }
}
