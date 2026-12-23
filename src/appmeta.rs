// 应用元信息：bundle 本地化显示名与图标（Foundation/AppKit 纯 FFI，按路径缓存）。

use crate::config::{self, IconStyle};
use crate::i18n::Lang;
use crate::objc::{self, call0, call1, class, sel, AutoreleasePool, Id};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

// 按中文/英文优先级查找 InfoPlist.strings 所在的 lproj 目录
const ZH_LPROJS: &[&str] = &[
    "zh-Hans",
    "zh-Hans-CN",
    "zh_CN",
    "zh-CN",
    "Base",
    "zh-Hant",
    "zh_TW",
    "zh",
];
const EN_LPROJS: &[&str] = &["en", "Base", "en_US"];

// 中文模式下优先取含汉字的显示名，避免某些应用把英文填在 zh-Hant.lproj 里
fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

static NAME_CACHE: OnceLock<Mutex<HashMap<(String, &'static str), String>>> = OnceLock::new();
static ICON_CACHE: OnceLock<Mutex<HashMap<(String, &'static str), usize>>> = OnceLock::new();

// 从 .app bundle 路径提取默认应用名；非 bundle 返回空
pub fn bundle_stem(bundle_path: &str) -> String {
    let Some(name) = bundle_path.rsplit('/').next() else {
        return String::new();
    };
    let Some(stem) = name.strip_suffix(".app") else {
        return String::new();
    };
    let base = stem.find(" Helper").map(|idx| &stem[..idx]).unwrap_or(stem);
    base.to_string()
}

// 判断 bundle 是否为 Helper 子 app（如 Google Chrome Helper (Renderer).app）
pub fn is_helper_bundle(bundle_path: &str) -> bool {
    let Some(name) = bundle_path.rsplit('/').next() else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".app") else {
        return false;
    };
    stem.contains(" Helper")
}

// 用 NSDictionary 读 plist / .strings（OpenStep 与 XML 格式均支持）
fn plist_string(path: &str, key: &str) -> Option<String> {
    let _pool = AutoreleasePool::new();
    let dict = call1(
        class("NSDictionary"),
        sel("dictionaryWithContentsOfFile:"),
        objc::str_to_ns(path),
    );
    if dict.is_null() {
        return None;
    }
    let val = call1(dict, sel("objectForKey:"), objc::str_to_ns(key));
    objc::ns_to_string(val).filter(|s| !s.is_empty())
}

fn lproj_name(bundle_path: &str, lproj: &str) -> Option<String> {
    let path = format!("{bundle_path}/Contents/Resources/{lproj}.lproj/InfoPlist.strings");
    plist_string(&path, "CFBundleDisplayName").or_else(|| plist_string(&path, "CFBundleName"))
}

fn localized_name(bundle_path: &str, lang: Lang) -> Option<String> {
    let lprojs = match lang {
        Lang::Zh => ZH_LPROJS,
        Lang::En => EN_LPROJS,
    };
    // 中文模式优先取含汉字的名称；纯英文候选暂存兜底，避免被 zh-Hant 里的英文覆盖
    let mut first = None;
    for lproj in lprojs {
        if let Some(name) = lproj_name(bundle_path, lproj) {
            if lang == Lang::En || has_cjk(&name) {
                return Some(name);
            }
            if first.is_none() {
                first = Some(name);
            }
        }
    }
    let info = format!("{bundle_path}/Contents/Info.plist");
    if let Some(name) =
        plist_string(&info, "CFBundleDisplayName").or_else(|| plist_string(&info, "CFBundleName"))
    {
        if lang == Lang::En || has_cjk(&name) {
            return Some(name);
        }
        if first.is_none() {
            first = Some(name);
        }
    }
    first
}

// 中文模式优先返回 InfoPlist.strings 的本地化名；无本地化时回退英文名/bundle 名
pub fn display_name(bundle_path: &str, lang: Lang, fallback: &str) -> String {
    if bundle_path.is_empty() {
        return fallback.to_string();
    }
    let key = (bundle_path.to_string(), lang.as_name());
    let cache = NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(name) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return name.clone();
    }
    let name = localized_name(bundle_path, lang).unwrap_or_else(|| bundle_stem(bundle_path));
    let name = if name.is_empty() {
        fallback.to_string()
    } else {
        name
    };
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, name.clone());
    name
}

// 返回缓存的 16x16 NSImage（彩色或黑白，由缓存长期持有，调用方不要 release）
pub fn icon_for_bundle(bundle_path: &str, style: IconStyle) -> Option<Id> {
    if bundle_path.is_empty() {
        return None;
    }
    let key = (bundle_path.to_string(), style.as_name());
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&p) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(p as Id);
    }
    let _pool = AutoreleasePool::new();
    let ws = call0(class("NSWorkspace"), sel("sharedWorkspace"));
    if ws.is_null() {
        return None;
    }
    let image = call1(ws, sel("iconForFile:"), objc::str_to_ns(bundle_path));
    if image.is_null() {
        return None;
    }
    // 统一裁掉图标自带投影并套圆角；黑白模式顺带去饱和（shim 返回 +1，不动原图）
    let image = objc::prepare_icon(
        image,
        crate::layout::APP_ICON_SIZE,
        style == IconStyle::Mono,
    )?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, image as usize);
    Some(image)
}

// 有效的图标缓存键：关闭图标或空路径时为空字符串，驱动菜单在开关切换时重绘
pub fn icon_key(bundle_path: &str, cfg: &config::Settings) -> String {
    if !cfg.show_app_icons || bundle_path.is_empty() {
        String::new()
    } else {
        format!("{}\t{}", bundle_path, cfg.icon_style.as_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_stem_strips_app_and_helper() {
        assert_eq!(bundle_stem("/Applications/WeType.app"), "WeType");
        assert_eq!(
            bundle_stem("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework"),
            ""
        );
        assert_eq!(bundle_stem("/Applications/Foo Helper.app"), "Foo");
        assert_eq!(bundle_stem("/usr/bin/env"), "");
    }

    #[test]
    fn display_name_reads_localized_lproj() {
        let root = std::env::temp_dir().join(format!("xmon-lproj-test-{}", std::process::id()));
        let lproj = root.join("Contents/Resources/zh-Hans.lproj");
        std::fs::create_dir_all(&lproj).unwrap();
        std::fs::write(
            lproj.join("InfoPlist.strings"),
            "{\n  CFBundleDisplayName = \"测试输入法\";\n  CFBundleName = \"TestApp\";\n}\n",
        )
        .unwrap();
        let en = root.join("Contents/Resources/en.lproj");
        std::fs::create_dir_all(&en).unwrap();
        std::fs::write(
            en.join("InfoPlist.strings"),
            "{\n  CFBundleDisplayName = \"TestApp\";\n}\n",
        )
        .unwrap();
        let bundle = root.to_string_lossy().to_string();
        assert_eq!(display_name(&bundle, Lang::Zh, "TestApp"), "测试输入法");
        assert_eq!(display_name(&bundle, Lang::En, "TestApp"), "TestApp");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn display_name_prefers_cjk_base_over_english_zh_hant() {
        let root = std::env::temp_dir().join(format!("xmon-base-zh-test-{}", std::process::id()));
        for (lproj, name) in [("Base", "企业微信"), ("zh-Hant", "WeCom"), ("en", "WeCom")] {
            let dir = root
                .join("Contents/Resources")
                .join(format!("{lproj}.lproj"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("InfoPlist.strings"),
                format!("{{\n  CFBundleDisplayName = \"{name}\";\n}}\n"),
            )
            .unwrap();
        }
        let bundle = root.to_string_lossy().to_string();
        assert_eq!(display_name(&bundle, Lang::Zh, "WeCom"), "企业微信");
        assert_eq!(display_name(&bundle, Lang::En, "WeCom"), "WeCom");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wetype_localized_name_when_installed() {
        let p = "/Library/Input Methods/WeType.app";
        if std::path::Path::new(p).exists() {
            assert_eq!(display_name(p, Lang::Zh, "WeType"), "微信输入法");
        }
    }

    #[test]
    fn wecom_localized_name_when_installed() {
        let p = "/Applications/企业微信.app";
        if std::path::Path::new(p).exists() {
            assert_eq!(display_name(p, Lang::Zh, "WeCom"), "企业微信");
            assert_eq!(display_name(p, Lang::En, "WeCom"), "WeCom");
        }
    }

    #[test]
    fn display_name_falls_back_for_non_bundle() {
        assert_eq!(display_name("", Lang::Zh, "Safari"), "Safari");
        assert_eq!(display_name("/usr/sbin/syslogd", Lang::Zh, "系统"), "系统");
    }

    #[test]
    fn is_helper_bundle_detects_helper_app() {
        assert!(is_helper_bundle(
            "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper (Renderer).app"
        ));
        assert!(!is_helper_bundle("/Applications/Google Chrome.app"));
        assert!(!is_helper_bundle("/usr/sbin/syslogd"));
        assert!(!is_helper_bundle(""));
    }
}
