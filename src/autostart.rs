// 开机自启：macOS 13+ 的 SMAppService.mainApp（登录项由系统管理，免手写 LaunchAgent）。
// 通过 dlopen 加载 ServiceManagement 框架，旧系统或非 bundle 运行环境自动降级为不可用。

use crate::objc::{self, call0, call_i64_msg, class, sel, Id};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// SMAppServiceStatus
const STATUS_ENABLED: i64 = 1;
const STATUS_NOT_FOUND: i64 = 3;

// 后台 XPC 探测结果的有效期，避免频繁展开菜单持续触发慢 XPC
const REFRESH_TTL: Duration = Duration::from_secs(8);

// 非 .app bundle 进程（cargo run / selftest）调用 SMAppService.mainApp 会抛 ObjC 异常，
// 先按可执行文件路径判断，非 bundle 直接视为不可用
fn in_app_bundle() -> bool {
    static IN_APP: OnceLock<bool> = OnceLock::new();
    *IN_APP.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(|s| s.contains(".app/Contents/MacOS/")))
            .unwrap_or(false)
    })
}

// 框架加载与 SMAppService 类探测只做一次
fn framework_loaded() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        if !in_app_bundle() {
            return false;
        }
        // ServiceManagement 从 macOS 13 起提供
        objc::dlopen_framework(
            "/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement",
        );
        !class("SMAppService").is_null()
    })
}

fn main_app_service() -> Id {
    if !framework_loaded() {
        return std::ptr::null_mut();
    }
    let cls = class("SMAppService");
    call0(cls, sel("mainAppService"))
}

fn enabled_from_status(status: i64) -> bool {
    status == STATUS_ENABLED
}

// SMAppService.status 是同步 XPC（到 smd），在菜单 tracking 期间调用会阻塞主线程数秒，
// 表现为光标转圈。主线程只读缓存，实际探测放到后台线程。
// 状态值与上次刷新完成时刻放在同一把锁下，保证写回原子一致。
struct StatusCache {
    enabled: Option<bool>,
    refreshed_at: Option<Instant>,
}

static STATUS_CACHE: OnceLock<Mutex<StatusCache>> = OnceLock::new();
static REFRESH_IN_FLIGHT: OnceLock<Mutex<bool>> = OnceLock::new();
// 串行化后台 SMAppService XPC，避免探测与切换并发时旧状态覆盖新状态
static XPC_SERIAL: Mutex<()> = Mutex::new(());

fn status_cache() -> &'static Mutex<StatusCache> {
    STATUS_CACHE.get_or_init(|| {
        Mutex::new(StatusCache {
            enabled: None,
            refreshed_at: None,
        })
    })
}

fn refresh_in_flight() -> &'static Mutex<bool> {
    REFRESH_IN_FLIGHT.get_or_init(|| Mutex::new(false))
}

// 纯判定：已有缓存且距上次刷新完成未满 TTL 时跳过刷新；首次无缓存必须刷新
fn should_skip_refresh(
    cached: Option<bool>,
    refreshed_at: Option<Instant>,
    now: Instant,
    ttl: Duration,
) -> bool {
    match (cached, refreshed_at) {
        (Some(_), Some(at)) => now.duration_since(at) < ttl,
        _ => false,
    }
}

// 写回缓存并标记刷新完成时刻；调用方在 XPC_SERIAL 保护下调用
fn update_cache(enabled: bool) {
    let mut cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.enabled = Some(enabled);
    cache.refreshed_at = Some(Instant::now());
}

fn raw_status() -> i64 {
    let svc = main_app_service();
    if svc.is_null() {
        return STATUS_NOT_FOUND;
    }
    call_i64_msg(svc, sel("status"))
}

fn raw_is_enabled() -> bool {
    enabled_from_status(raw_status())
}

// in_flight 的 RAII 守卫：后台线程在 ObjC/XPC 中 panic 时也能释放占位，避免永久短路刷新
struct InFlightGuard;

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        *refresh_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = false;
    }
}

// 后台异步探测登录项状态；TTL 内已有缓存或在途刷新时合并请求，结果写回缓存
pub fn refresh_async() {
    {
        let cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
        if should_skip_refresh(
            cache.enabled,
            cache.refreshed_at,
            Instant::now(),
            REFRESH_TTL,
        ) {
            return;
        }
    }
    {
        let mut in_flight = refresh_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *in_flight {
            return;
        }
        *in_flight = true;
    }
    let guard = InFlightGuard;
    std::thread::spawn(move || {
        let _guard = guard;
        let _pool = objc::AutoreleasePool::new();
        let _serial = XPC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = raw_is_enabled();
        update_cache(enabled);
    });
}

// 当前应用能否使用 SMAppService（纯 OnceLock 探测，不触发同步 XPC）
pub fn available() -> bool {
    framework_loaded()
}

// 主线程热路径：只读缓存，未命中时触发后台刷新（展开设置菜单时由 sync_settings 显式刷新）
pub fn is_enabled() -> bool {
    let cached = status_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled;
    if cached.is_none() {
        refresh_async();
    }
    cached.unwrap_or(false)
}

// 以系统实际状态为准：调用成功且实际状态等于目标才算成功
fn toggle_succeeded(ok: bool, actual: bool, on: bool) -> bool {
    ok && actual == on
}

// 后台切换登录项并复核状态，写回缓存后回调；主线程不等待 XPC。
// 注意：SMAppService 要求 .app bundle 有有效签名（build.sh 默认做 ad-hoc 签名）。
pub fn set_enabled(on: bool, done: impl FnOnce(bool) + Send + 'static) {
    std::thread::spawn(move || {
        let _pool = objc::AutoreleasePool::new();
        let _serial = XPC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let svc = main_app_service();
        let ok = if svc.is_null() {
            false
        } else {
            let selector = if on {
                "registerAndReturnError:"
            } else {
                "unregisterAndReturnError:"
            };
            let mut err: Id = std::ptr::null_mut();
            type F = unsafe extern "C" fn(Id, objc::Sel, *mut Id) -> i8;
            let f: F = unsafe { std::mem::transmute(objc::objc_msgSend as *const ()) };
            (unsafe { f(svc, sel(selector), &mut err) }) != 0
        };
        let actual = raw_is_enabled();
        // 切换后直接写回缓存并刷新时间戳，不受 TTL 阻塞
        update_cache(actual);
        done(toggle_succeeded(ok, actual, on));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping() {
        assert!(enabled_from_status(1));
        assert!(!enabled_from_status(0));
        assert!(!enabled_from_status(2)); // 等待用户批准视为未启用
        assert!(!enabled_from_status(3));
    }

    #[test]
    fn toggle_result_requires_actual_state() {
        assert!(toggle_succeeded(true, true, true));
        assert!(toggle_succeeded(true, false, false));
        assert!(!toggle_succeeded(true, false, true));
        assert!(!toggle_succeeded(false, true, true));
    }

    #[test]
    fn ttl_skips_refresh_only_when_cache_is_fresh() {
        let now = Instant::now();
        // 首次无缓存或缺少刷新时刻必须立即刷新
        assert!(!should_skip_refresh(None, Some(now), now, REFRESH_TTL));
        assert!(!should_skip_refresh(Some(false), None, now, REFRESH_TTL));
        // TTL 内已有缓存时跳过重复 XPC
        assert!(should_skip_refresh(
            Some(true),
            Some(now),
            now + Duration::from_secs(7),
            REFRESH_TTL
        ));
        // 到达或超过 TTL 后允许重新探测
        assert!(!should_skip_refresh(
            Some(true),
            Some(now),
            now + Duration::from_secs(8),
            REFRESH_TTL
        ));
        assert!(!should_skip_refresh(
            Some(false),
            Some(now),
            now + Duration::from_secs(20),
            REFRESH_TTL
        ));
    }

    #[test]
    fn in_flight_guard_releases_on_unwind() {
        {
            let mut in_flight = refresh_in_flight()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *in_flight = true;
        }
        let _ = std::panic::catch_unwind(|| {
            let _guard = InFlightGuard;
            panic!("simulated ObjC panic");
        });
        assert!(!*refresh_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner()));
    }
}
