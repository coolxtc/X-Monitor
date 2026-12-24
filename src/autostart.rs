// 开机自启：macOS 13+ 的 SMAppService.mainApp（登录项由系统管理，免手写 LaunchAgent）。
// 通过 dlopen 加载 ServiceManagement 框架，旧系统或非 bundle 运行环境自动降级为不可用。

use crate::objc::{self, call0, call_i64_msg, class, sel, Id};
use std::sync::{Mutex, OnceLock};

// SMAppServiceStatus
const STATUS_ENABLED: i64 = 1;
const STATUS_NOT_FOUND: i64 = 3;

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
static STATUS_CACHE: OnceLock<Mutex<Option<bool>>> = OnceLock::new();
static REFRESH_IN_FLIGHT: OnceLock<Mutex<bool>> = OnceLock::new();
// 串行化后台 SMAppService XPC，避免探测与切换并发时旧状态覆盖新状态
static XPC_SERIAL: Mutex<()> = Mutex::new(());

fn status_cache() -> &'static Mutex<Option<bool>> {
    STATUS_CACHE.get_or_init(|| Mutex::new(None))
}

fn refresh_in_flight() -> &'static Mutex<bool> {
    REFRESH_IN_FLIGHT.get_or_init(|| Mutex::new(false))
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

// 后台异步探测登录项状态；同一次刷新在途时合并请求，结果写回缓存
pub fn refresh_async() {
    {
        let mut in_flight = refresh_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *in_flight {
            return;
        }
        *in_flight = true;
    }
    std::thread::spawn(|| {
        let _pool = objc::AutoreleasePool::new();
        let _serial = XPC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = raw_is_enabled();
        *status_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(enabled);
        *refresh_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = false;
    });
}

// 当前应用能否使用 SMAppService（纯 OnceLock 探测，不触发同步 XPC）
pub fn available() -> bool {
    framework_loaded()
}

// 主线程热路径：只读缓存，未命中时触发后台刷新（展开设置菜单时由 sync_settings 显式刷新）
pub fn is_enabled() -> bool {
    let cached = *status_cache().lock().unwrap_or_else(|e| e.into_inner());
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
        *status_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(actual);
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
}
