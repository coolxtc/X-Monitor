// 应用元信息：bundle 本地化显示名与图标（Foundation/AppKit 纯 FFI，按路径缓存）。

use crate::config::IconStyle;
use crate::i18n::Lang;
use crate::objc::{self, call0, call1, class, sel, AutoreleasePool, Id};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

// 缓存按 bundle_path 单层键索引，语言/色调作为内部槽位：命中查询直接用 &str，免去每次构造组合键的分配
struct NameSlots {
    zh: Option<String>,
    en: Option<String>,
}

impl NameSlots {
    fn get(&self, lang: Lang) -> Option<&String> {
        match lang {
            Lang::Zh => self.zh.as_ref(),
            Lang::En => self.en.as_ref(),
        }
    }

    fn set(&mut self, lang: Lang, name: String) {
        match lang {
            Lang::Zh => self.zh = Some(name),
            Lang::En => self.en = Some(name),
        }
    }
}

struct IconSlots {
    color: Option<usize>,
    mono: Option<usize>,
}

impl IconSlots {
    fn get(&self, style: IconStyle) -> Option<usize> {
        match style {
            IconStyle::Color => self.color,
            IconStyle::Mono => self.mono,
        }
    }

    fn set(&mut self, style: IconStyle, ptr: usize) {
        match style {
            IconStyle::Color => self.color = Some(ptr),
            IconStyle::Mono => self.mono = Some(ptr),
        }
    }
}

static NAME_CACHE: OnceLock<Mutex<HashMap<String, NameSlots>>> = OnceLock::new();
static ICON_CACHE: OnceLock<Mutex<HashMap<String, IconSlots>>> = OnceLock::new();

// 主线程每轮最多同步解析的冷名称/冷图标数，避免冷启动或切换语言/色调时在主线程连续读盘
const MAX_SYNC_COLD: usize = 6;
static COLD_NAME_BUDGET: AtomicUsize = AtomicUsize::new(usize::MAX);
static COLD_ICON_BUDGET: AtomicUsize = AtomicUsize::new(usize::MAX);

// 后台预热队列：冷项由单线程逐个补齐，主线程预算不足时先返回占位
type WarmKey = (String, Lang, IconStyle, bool);
static WARM_QUEUE: OnceLock<Mutex<Vec<WarmKey>>> = OnceLock::new();
static WARMING: AtomicBool = AtomicBool::new(false);

pub fn begin_frame() {
    COLD_NAME_BUDGET.store(MAX_SYNC_COLD, Ordering::Relaxed);
    COLD_ICON_BUDGET.store(MAX_SYNC_COLD, Ordering::Relaxed);
}

fn take_budget(budget: &AtomicUsize) -> bool {
    budget
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            Some(n.saturating_sub(1))
        })
        .is_ok_and(|n| n > 0)
}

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

// 一次 NSDictionary 加载同时取 CFBundleDisplayName / CFBundleName（OpenStep 与 XML 格式均支持）；
// 不存在的文件先按路径过滤，避免每个冷 lproj 走一次无谓的 ObjC 加载失败路径
fn plist_names(path: &str) -> (Option<String>, Option<String>) {
    if !std::path::Path::new(path).is_file() {
        return (None, None);
    }
    let _pool = AutoreleasePool::new();
    let dict = call1(
        class("NSDictionary"),
        sel("dictionaryWithContentsOfFile:"),
        objc::str_to_ns(path),
    );
    if dict.is_null() {
        return (None, None);
    }
    let get = |key: &str| {
        let val = call1(dict, sel("objectForKey:"), objc::str_to_ns(key));
        objc::ns_to_string(val).filter(|s| !s.is_empty())
    };
    (get("CFBundleDisplayName"), get("CFBundleName"))
}

fn localized_name(bundle_path: &str, lang: Lang) -> Option<String> {
    let lprojs = match lang {
        Lang::Zh => ZH_LPROJS,
        Lang::En => EN_LPROJS,
    };
    // 中文模式优先取含汉字的名称；纯英文候选暂存兜底，避免被 zh-Hant 里的英文覆盖
    let mut first = None;
    for lproj in lprojs {
        let path = format!("{bundle_path}/Contents/Resources/{lproj}.lproj/InfoPlist.strings");
        let (display, name) = plist_names(&path);
        if let Some(name) = display.or(name) {
            if lang == Lang::En || has_cjk(&name) {
                return Some(name);
            }
            if first.is_none() {
                first = Some(name);
            }
        }
    }
    let info = format!("{bundle_path}/Contents/Info.plist");
    let (display, name) = plist_names(&info);
    if let Some(name) = display.or(name) {
        if lang == Lang::En || has_cjk(&name) {
            return Some(name);
        }
        if first.is_none() {
            first = Some(name);
        }
    }
    first
}

fn cached_display_name(bundle_path: &str, lang: Lang) -> Option<String> {
    if bundle_path.is_empty() {
        return None;
    }
    NAME_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(bundle_path)
        .and_then(|slots| slots.get(lang))
        .cloned()
}

fn cached_icon(bundle_path: &str, style: IconStyle) -> Option<usize> {
    if bundle_path.is_empty() {
        return None;
    }
    ICON_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(bundle_path)
        .and_then(|slots| slots.get(style))
}

// 中文模式优先返回 InfoPlist.strings 的本地化名；无本地化时回退英文名/bundle 名
// 命中缓存直接返回；未命中且本轮同步预算已耗尽时先回退，由后台预热补齐
pub fn display_name(bundle_path: &str, lang: Lang, fallback: &str) -> String {
    if let Some(name) = cached_display_name(bundle_path, lang) {
        return name;
    }
    if !take_budget(&COLD_NAME_BUDGET) {
        return fallback.to_string();
    }
    display_name_uncapped(bundle_path, lang, fallback)
}

fn display_name_uncapped(bundle_path: &str, lang: Lang, fallback: &str) -> String {
    if bundle_path.is_empty() {
        return fallback.to_string();
    }
    let cache = NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(name) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(bundle_path)
        .and_then(|slots| slots.get(lang))
    {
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
        .entry(bundle_path.to_string())
        .or_insert_with(|| NameSlots { zh: None, en: None })
        .set(lang, name.clone());
    name
}

// 返回缓存的 16x16 NSImage（彩色或黑白，由缓存长期持有，调用方不要 release）
// 冷项同样受同步预算约束，避免一次展开菜单触发十几次图标读取与位图处理
pub fn icon_for_bundle(bundle_path: &str, style: IconStyle) -> Option<Id> {
    if let Some(p) = cached_icon(bundle_path, style) {
        return Some(p as Id);
    }
    if !take_budget(&COLD_ICON_BUDGET) {
        return None;
    }
    icon_for_bundle_uncapped(bundle_path, style)
}

fn icon_for_bundle_uncapped(bundle_path: &str, style: IconStyle) -> Option<Id> {
    if bundle_path.is_empty() {
        return None;
    }
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(p) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(bundle_path)
        .and_then(|slots| slots.get(style))
    {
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
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let slots = guard
        .entry(bundle_path.to_string())
        .or_insert_with(|| IconSlots {
            color: None,
            mono: None,
        });
    if let Some(existing) = slots.get(style) {
        // 后台预热与主线程并发解析同一 bundle：释放本次新建的 +1 图像，避免覆盖泄漏
        drop(guard);
        objc::release(image);
        return Some(existing as Id);
    }
    slots.set(style, image as usize);
    drop(guard);
    Some(image)
}

// 后台逐项预热名称与图标缓存；重复调用合入同一队列，单线程避免并发 AppKit 访问
pub fn schedule_warm(bundles: &[String], lang: Lang, style: IconStyle, with_icons: bool) {
    if bundles.is_empty() {
        return;
    }
    let queue = WARM_QUEUE.get_or_init(|| Mutex::new(Vec::new()));
    let mut added = false;
    {
        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
        for b in bundles {
            if b.is_empty() {
                continue;
            }
            let need_name = cached_display_name(b, lang).is_none();
            let need_icon = with_icons && cached_icon(b, style).is_none();
            if need_name || need_icon {
                q.push((b.clone(), lang, style, with_icons));
                added = true;
            }
        }
    }
    // 队列全命中时不 spawn：避免每次菜单展开都创建并回收一个空转线程
    if added && !WARMING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(warm_worker);
    }
}

fn warm_worker() {
    let queue = WARM_QUEUE.get_or_init(|| Mutex::new(Vec::new()));
    loop {
        let batch: Vec<WarmKey> = {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            q.drain(..).collect()
        };
        if batch.is_empty() {
            break;
        }
        for (bundle, lang, style, with_icons) in batch {
            let _pool = AutoreleasePool::new();
            let _ = display_name_uncapped(&bundle, lang, &bundle_stem(&bundle));
            if with_icons {
                let _ = icon_for_bundle_uncapped(&bundle, style);
            }
        }
    }
    WARMING.store(false, Ordering::Release);
    // 兜底覆盖「清空队列」与「释放 WARMING」之间的新入队
    if !queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
        && !WARMING.swap(true, Ordering::AcqRel)
    {
        std::thread::spawn(warm_worker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_budget_limits_sync_work() {
        let budget = AtomicUsize::new(2);
        assert!(take_budget(&budget));
        assert!(take_budget(&budget));
        assert!(!take_budget(&budget));
        assert_eq!(budget.load(Ordering::Relaxed), 0);
    }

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
