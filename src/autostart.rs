// 开机自启：macOS 13+ 的 SMAppService.mainApp（登录项由系统管理，免手写 LaunchAgent）。
// 通过 dlopen 加载 ServiceManagement 框架，旧系统或非 bundle 运行环境自动降级为不可用。

use crate::objc::{self, call0, call_i64_msg, class, sel, Id};
use std::ffi::c_void;
use std::sync::OnceLock;

extern "C" {
    fn dlopen(path: *const std::ffi::c_char, flags: i32) -> *mut c_void;
}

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
        // RTLD_LAZY = 1；ServiceManagement 从 macOS 13 起提供
        let path = c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement";
        unsafe { dlopen(path.as_ptr(), 1) };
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

// 当前应用是否被系统识别（非 bundle 或框架不可用时为 false）
pub fn available() -> bool {
    let svc = main_app_service();
    if svc.is_null() {
        return false;
    }
    call_i64_msg(svc, sel("status")) != STATUS_NOT_FOUND
}

pub fn is_enabled() -> bool {
    let svc = main_app_service();
    if svc.is_null() {
        return false;
    }
    enabled_from_status(call_i64_msg(svc, sel("status")))
}

// 尝试切换登录项状态，返回切换后系统实际状态是否与目标一致。
// 注意：SMAppService 要求 .app bundle 有有效签名（build.sh 默认做 ad-hoc 签名）。
pub fn set_enabled(on: bool) -> bool {
    let svc = main_app_service();
    if svc.is_null() {
        return false;
    }
    let selector = if on {
        "registerAndReturnError:"
    } else {
        "unregisterAndReturnError:"
    };
    let mut err: Id = std::ptr::null_mut();
    type F = unsafe extern "C" fn(Id, objc::Sel, *mut Id) -> i8;
    let f: F = unsafe { std::mem::transmute(objc::objc_msgSend as *const ()) };
    unsafe { f(svc, sel(selector), &mut err) };
    is_enabled() == on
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
}
