// 系统通知：经由 notify_shim.c（dlopen UserNotifications.framework + 显式签名
// objc_msgSend）投递本地通知；保持项目零 Objective-C 源码、零 crate 依赖。
// 非 .app bundle 环境（cargo run 裸二进制 / cargo test）下 shim 判定不可用，
// 所有接口安全降级为 false / no-op，不会触发任何系统弹窗。

use std::ffi::CString;
use std::os::raw::c_char;

extern "C" {
    fn xm_notify_available() -> i32;
    fn xm_notify_request_auth() -> i32;
    fn xm_notify_send(tag: *const c_char, title: *const c_char, body: *const c_char) -> i32;
}

// 当前环境通知是否可用：bundled .app 且框架可加载
pub fn available() -> bool {
    // SAFETY: 纯查询，shim 内部对非 bundle 环境安全降级
    unsafe { xm_notify_available() == 1 }
}

// 幂等请求通知授权；可用并已发起（或此前已发起）返回 true
pub fn request_auth() -> bool {
    // SAFETY: shim 内部保证只真正调用一次，且不可用时直接返回 -1
    unsafe { xm_notify_request_auth() == 0 }
}

// 投递本地通知；可用且已提交返回 true，字符串含 NUL 或不可用返回 false
pub fn send(tag: &str, title: &str, body: &str) -> bool {
    let Some((tag, title, body)) = c_strings(tag, title, body) else {
        return false;
    };
    // SAFETY: 三个 CString 在调用期间存活，指针有效且以 NUL 结尾
    unsafe { xm_notify_send(tag.as_ptr(), title.as_ptr(), body.as_ptr()) == 0 }
}

// 转成 C 字符串（含 NUL 字节的 str 无法传给 C，直接失败）
fn c_strings(tag: &str, title: &str, body: &str) -> Option<(CString, CString, CString)> {
    let tag = CString::new(tag).ok()?;
    let title = CString::new(title).ok()?;
    let body = CString::new(body).ok()?;
    Some((tag, title, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_unicode_strings_convert() {
        let (t, h, b) =
            c_strings("app_cpu", "CPU 高负载", "连续 3 分钟超过 90%").expect("应能转换");
        assert_eq!(t.to_str().unwrap(), "app_cpu");
        assert_eq!(h.to_str().unwrap(), "CPU 高负载");
        assert_eq!(b.to_str().unwrap(), "连续 3 分钟超过 90%");
    }

    #[test]
    fn empty_strings_convert() {
        let (t, h, b) = c_strings("", "", "").expect("空串合法");
        assert_eq!(t.as_bytes_with_nul(), b"\0");
        assert_eq!(h.as_bytes_with_nul(), b"\0");
        assert_eq!(b.as_bytes_with_nul(), b"\0");
    }

    #[test]
    fn interior_nul_is_rejected() {
        assert!(c_strings("a\0b", "title", "body").is_none());
        assert!(c_strings("tag", "a\0b", "body").is_none());
        assert!(c_strings("tag", "title", "a\0b").is_none());
        assert!(c_strings("\0", "\0", "\0").is_none());
    }
}
