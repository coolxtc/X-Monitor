// 应用元信息：bundle 本地化显示名与图标（Foundation/AppKit 纯 FFI，按路径缓存）。

use crate::config::IconStyle;
use crate::i18n::Lang;
use crate::objc::{self, call0, call1, class, sel, AutoreleasePool, Id};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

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

    // 释放缓存持有的 +1 NSImage（彩色/黑白两个槽位）
    fn release(&self) {
        if let Some(p) = self.color {
            objc::release(p as Id);
        }
        if let Some(p) = self.mono {
            objc::release(p as Id);
        }
    }
}

// 名称与图标共用一条按 bundle 路径索引的记录，便于统一 LRU 淘汰与 mtime 失效
struct BundleEntry {
    names: NameSlots,
    icons: IconSlots,
    mtime: Option<SystemTime>,
    last_checked: Instant,
    last_used: Instant,
}

// 缓存容量上限（bundle 路径数）与按条目 mtime 校验节流：
// 只在访问已缓存条目时 stat，绝不做每帧全量扫描
const MAX_CACHE_BUNDLES: usize = 512;
const MTIME_CHECK_INTERVAL: Duration = Duration::from_secs(60);
static CACHE: OnceLock<Mutex<HashMap<String, BundleEntry>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, BundleEntry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

// 取 Info.plist 与 bundle 目录中较新的修改时间作为条目指纹
fn bundle_mtime(bundle_path: &str) -> Option<SystemTime> {
    let dir = std::path::Path::new(bundle_path);
    let info = std::fs::metadata(dir.join("Contents/Info.plist"))
        .ok()
        .and_then(|m| m.modified().ok());
    let dir = std::fs::metadata(dir).ok().and_then(|m| m.modified().ok());
    match (info, dir) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn new_entry(bundle_path: &str, now: Instant) -> BundleEntry {
    BundleEntry {
        names: NameSlots { zh: None, en: None },
        icons: IconSlots {
            color: None,
            mono: None,
        },
        mtime: bundle_mtime(bundle_path),
        last_checked: now,
        last_used: now,
    }
}

// 插入新条目；超出容量时淘汰最久未使用的条目并释放其持有的 +1 NSImage
fn insert_entry<'a>(
    entries: &'a mut HashMap<String, BundleEntry>,
    bundle_path: &str,
    now: Instant,
) -> &'a mut BundleEntry {
    if !entries.contains_key(bundle_path) {
        while entries.len() >= MAX_CACHE_BUNDLES {
            let Some(lru) = entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(old) = entries.remove(&lru) {
                old.icons.release();
            }
        }
    }
    let entry = entries
        .entry(bundle_path.to_string())
        .or_insert_with(|| new_entry(bundle_path, now));
    entry.last_used = now;
    entry
}

// 按条目节流校验 mtime：返回 true 表示 bundle 已变化，需清除该路径的名称/图标缓存
fn refresh_if_stale(bundle_path: &str, entry: &mut BundleEntry, now: Instant) -> bool {
    if now.saturating_duration_since(entry.last_checked) < MTIME_CHECK_INTERVAL {
        return false;
    }
    entry.last_checked = now;
    let current = bundle_mtime(bundle_path);
    if current == entry.mtime {
        return false;
    }
    entry.mtime = current;
    true
}

fn check_entry_freshness(
    entries: &mut HashMap<String, BundleEntry>,
    bundle_path: &str,
    now: Instant,
) {
    let stale = entries
        .get_mut(bundle_path)
        .is_some_and(|e| refresh_if_stale(bundle_path, e, now));
    let removed = if stale {
        entries.remove(bundle_path)
    } else {
        None
    };
    if let Some(old) = removed {
        old.icons.release();
    }
}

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
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    check_entry_freshness(&mut guard, bundle_path, now);
    let entry = guard.get_mut(bundle_path)?;
    entry.last_used = now;
    entry.names.get(lang).cloned()
}

fn cached_icon(bundle_path: &str, style: IconStyle) -> Option<usize> {
    if bundle_path.is_empty() {
        return None;
    }
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    check_entry_freshness(&mut guard, bundle_path, now);
    let entry = guard.get_mut(bundle_path)?;
    entry.last_used = now;
    entry.icons.get(style)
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
    let now = Instant::now();
    {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        check_entry_freshness(&mut guard, bundle_path, now);
        if let Some(name) = guard.get_mut(bundle_path).and_then(|e| {
            e.last_used = now;
            e.names.get(lang)
        }) {
            return name.clone();
        }
    }
    let name = localized_name(bundle_path, lang).unwrap_or_else(|| bundle_stem(bundle_path));
    let name = if name.is_empty() {
        fallback.to_string()
    } else {
        name
    };
    insert_entry(
        &mut cache().lock().unwrap_or_else(|e| e.into_inner()),
        bundle_path,
        Instant::now(),
    )
    .names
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
    let now = Instant::now();
    {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        check_entry_freshness(&mut guard, bundle_path, now);
        if let Some(p) = guard.get_mut(bundle_path).and_then(|e| {
            e.last_used = now;
            e.icons.get(style)
        }) {
            return Some(p as Id);
        }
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
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = insert_entry(&mut guard, bundle_path, Instant::now());
    if let Some(existing) = entry.icons.get(style) {
        // 后台预热与主线程并发解析同一 bundle：释放本次新建的 +1 图像，避免覆盖泄漏
        drop(guard);
        objc::release(image);
        return Some(existing as Id);
    }
    entry.icons.set(style, image as usize);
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

    #[test]
    fn cache_evicts_lru_at_capacity() {
        let mut entries = HashMap::new();
        let start = Instant::now();
        // 逐条递增 last_used 使淘汰顺序确定；测试条目不持有 NSImage，不触碰 AppKit
        for i in 0..MAX_CACHE_BUNDLES + 8 {
            let path = format!("/Applications/App{i}.app");
            let entry = insert_entry(&mut entries, &path, start + Duration::from_millis(i as u64));
            entry.names.set(Lang::En, format!("App{i}"));
        }
        assert_eq!(entries.len(), MAX_CACHE_BUNDLES);
        assert!(!entries.contains_key("/Applications/App0.app"));
        assert!(entries.contains_key("/Applications/App8.app"));
        assert!(entries.contains_key(&format!("/Applications/App{}.app", MAX_CACHE_BUNDLES + 7)));

        // 命中刷新 LRU 时间后，再插入新条目应淘汰当前最旧的条目
        let keep = "/Applications/App8.app";
        let now = start + Duration::from_secs(2);
        insert_entry(&mut entries, keep, now);
        insert_entry(
            &mut entries,
            "/Applications/Newer.app",
            now + Duration::from_secs(1),
        );
        assert_eq!(entries.len(), MAX_CACHE_BUNDLES);
        assert!(entries.contains_key(keep));
        assert!(!entries.contains_key("/Applications/App9.app"));
    }

    #[test]
    fn cache_invalidates_entry_when_bundle_mtime_changes() {
        let root = std::env::temp_dir().join(format!("xmon-mtime-test-{}", std::process::id()));
        let info = root.join("Contents/Info.plist");
        std::fs::create_dir_all(info.parent().unwrap()).unwrap();
        std::fs::write(&info, "old").unwrap();
        let bundle = root.to_string_lossy().to_string();

        let mut entries = HashMap::new();
        let t0 = Instant::now();
        let entry = insert_entry(&mut entries, &bundle, t0);
        entry.names.set(Lang::En, "旧名称".to_string());
        let old_mtime = entry.mtime;
        assert!(old_mtime.is_some());

        // 节流窗口内即使 mtime 变化也不做失效
        let newer = std::fs::metadata(&info).unwrap().modified().unwrap() + Duration::from_secs(10);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&info)
            .unwrap()
            .set_modified(newer)
            .unwrap();
        check_entry_freshness(&mut entries, &bundle, t0 + Duration::from_secs(10));
        assert_eq!(
            entries[&bundle].names.get(Lang::En).map(String::as_str),
            Some("旧名称")
        );

        // 超出节流间隔后检测到变化，清除该路径的名称/图标条目
        let t1 = t0 + MTIME_CHECK_INTERVAL + Duration::from_secs(1);
        check_entry_freshness(&mut entries, &bundle, t1);
        assert!(!entries.contains_key(&bundle));

        // 重建后记录新 mtime，60s 内不再重复 stat
        let entry = insert_entry(&mut entries, &bundle, t1);
        entry.names.set(Lang::En, "新名称".to_string());
        assert_ne!(entry.mtime, old_mtime);
        check_entry_freshness(&mut entries, &bundle, t1 + Duration::from_secs(5));
        assert_eq!(
            entries[&bundle].names.get(Lang::En).map(String::as_str),
            Some("新名称")
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
