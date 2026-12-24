// 极薄 C shim：运行时 dlopen UserNotifications.framework，用显式签名的函数指针
// 调用 objc_msgSend（禁止变参调用：Apple Silicon 变参 ABI 会崩），投递本地通知。
// 保持项目「零 Objective-C 源码」：编译方式与 netstat_shim.c 相同（clang -fblocks -O2 -c）。
//
// 安全约束：拿类/调 currentNotificationCenter 之前必须先判 [[NSBundle mainBundle]
// bundleIdentifier] 非 nil。cargo run 裸二进制、cargo test 等非 .app bundle 环境下
// bundleIdentifier 为 nil，此时三个导出函数一律返回不可用（-1 / 0），绝不触发 ObjC 异常。
//
// 导出 C ABI：
//   int xm_notify_available(void);                   可用 1 / 不可用 0
//   int xm_notify_request_auth(void);                已发起或此前已发起 0 / 不可用 -1
//   int xm_notify_send(const char *tag,
//                      const char *title,
//                      const char *body);            已提交 0 / 不可用或参数非法 -1

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

// ObjC 对象与 SEL 统一按 void* 传递；ARC 运行时函数显式 extern 声明（在 libobjc 中）
typedef void *XmId;
typedef void *XmSel;
typedef void *XmClass;

extern void *objc_autoreleasePoolPush(void);
extern void objc_autoreleasePoolPop(void *pool);
extern void objc_release(void *obj);

// 完成回调 block 类型
typedef void (^XmAuthBlock)(bool granted, XmId error);
typedef void (^XmSendBlock)(XmId error);

// 方法签名对应的调用类型（全部定参，禁止变参）
typedef XmId (*XmMsg0)(XmId, XmSel);
typedef XmId (*XmMsgId)(XmId, XmSel, XmId);
typedef void (*XmMsgIdVoid)(XmId, XmSel, XmId);
typedef XmId (*XmMsgStr)(XmId, XmSel, const char *);
typedef XmId (*XmMsgIdIdId)(XmId, XmSel, XmId, XmId, XmId);
typedef void (*XmMsgAuth)(XmId, XmSel, unsigned long, XmAuthBlock);
typedef void (*XmMsgSend)(XmId, XmSel, XmId, XmSendBlock);
typedef long (*XmMsgLong)(XmId, XmSel);
typedef void (*XmMsgULong)(XmId, XmSel, unsigned long);

static pthread_once_t g_once = PTHREAD_ONCE_INIT;
static bool g_ready;
static XmClass g_center_cls; // UNUserNotificationCenter
static XmClass g_content_cls; // UNMutableNotificationContent
static XmClass g_request_cls; // UNNotificationRequest
static XmClass g_string_cls; // NSString
static _Atomic int g_auth_state = -1; // -1 未知、0 明确拒绝、1 已授权

static XmSel xm_sel(const char *name) {
    return (XmSel)sel_registerName(name);
}

// 纯 C 追加日志：[epoch秒] <msg>\n；路径超长或写入失败直接放弃，不影响投递主流程。
// 每行 <1KB 且单次 write + O_APPEND，保证跨线程追加不交错；超过 5MB 时截断重写。
static void log_notify(const char *msg) {
    if (!msg) return;
    const char *home = getenv("HOME");
    if (!home || !*home) return;

    char dir[1024];
    char path[1024];
    int dir_len = snprintf(dir, sizeof(dir), "%s/Library/Logs/X-Monitor", home);
    if (dir_len < 0 || (size_t)dir_len >= sizeof(dir)) return;
    int path_len = snprintf(path, sizeof(path), "%s/notify.log", dir);
    if (path_len < 0 || (size_t)path_len >= sizeof(path)) return;
    if (mkdir(dir, 0755) != 0 && errno != EEXIST) return;

    char buf[1024];
    int len = snprintf(buf, sizeof(buf), "[%lld] %s\n", (long long)time(NULL), msg);
    if (len < 0 || (size_t)len >= sizeof(buf)) return;

    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    struct stat st;
    if (fstat(fd, &st) == 0 && st.st_size > 5 * 1024 * 1024) {
        close(fd);
        fd = open(path, O_WRONLY | O_CREAT | O_APPEND | O_TRUNC, 0644);
        if (fd < 0) return;
    }
    ssize_t written = write(fd, buf, (size_t)len);
    (void)written;
    close(fd);
}

// 懒加载只做一次：判 bundleIdentifier -> dlopen 框架 -> 取类，任一步失败即不可用
static void load_once(void) {
    // 1. 先判 bundleIdentifier 非 nil（非 .app bundle 直接失败，后续不碰 UN 框架）
    XmClass bundle_cls = (XmClass)objc_getClass("NSBundle");
    if (!bundle_cls) return;
    void *pool = objc_autoreleasePoolPush();
    XmId bundle = ((XmMsg0)objc_msgSend)((XmId)bundle_cls, xm_sel("mainBundle"));
    if (!bundle) {
        objc_autoreleasePoolPop(pool);
        return;
    }
    XmId bundle_id = ((XmMsg0)objc_msgSend)(bundle, xm_sel("bundleIdentifier"));
    if (!bundle_id) {
        objc_autoreleasePoolPop(pool);
        return;
    }
    objc_autoreleasePoolPop(pool);

    // 2. 运行时加载 UserNotifications 框架（系统自带，无需链接）
    void *handle = dlopen(
        "/System/Library/Frameworks/UserNotifications.framework/UserNotifications",
        RTLD_LAZY | RTLD_LOCAL);
    if (!handle) return;

    // 3. 取所需类，全部存在才算可用
    XmClass center_cls = (XmClass)objc_getClass("UNUserNotificationCenter");
    XmClass content_cls = (XmClass)objc_getClass("UNMutableNotificationContent");
    XmClass request_cls = (XmClass)objc_getClass("UNNotificationRequest");
    XmClass string_cls = (XmClass)objc_getClass("NSString");
    if (!center_cls || !content_cls || !request_cls || !string_cls) return;

    g_center_cls = center_cls;
    g_content_cls = content_cls;
    g_request_cls = request_cls;
    g_string_cls = string_cls;
    g_ready = true;
}

// 当前环境通知是否可用：bundled .app 且框架/类可加载
int xm_notify_available(void) {
    pthread_once(&g_once, load_once);
    return g_ready ? 1 : 0;
}

// 幂等请求通知授权：只真正调用一次；6 = UNAuthorizationOptionAlert(4) | Sound(2)
// completion block 只做原子写与纯 C 日志，不捕获任何外层栈变量或 autorelease 对象
int xm_notify_request_auth(void) {
    if (!xm_notify_available()) return -1;
    // 用原子标志保证并发调用也只真正发起一次
    static _Atomic int requested;
    int expected = 0;
    if (!atomic_compare_exchange_strong(&requested, &expected, 1)) {
        return 0; // 此前已发起
    }

    void *pool = objc_autoreleasePoolPush();
    XmId center = ((XmMsg0)objc_msgSend)((XmId)g_center_cls,
                                         xm_sel("currentNotificationCenter"));
    if (!center) {
        atomic_store(&requested, 0); // 未发起成功，允许下次重试
        objc_autoreleasePoolPop(pool);
        return -1;
    }
    ((XmMsgAuth)objc_msgSend)(
        center, xm_sel("requestAuthorizationWithOptions:completionHandler:"),
        (unsigned long)6, ^(bool granted, XmId error) {
            atomic_store(&g_auth_state, (granted && !error) ? 1 : 0);
            long code = error ? ((XmMsgLong)objc_msgSend)(error, xm_sel("code")) : 0;
            char line[128];
            snprintf(line, sizeof(line), "auth granted=%d error_code=%ld",
                     granted ? 1 : 0, code);
            log_notify(line);
        });
    objc_autoreleasePoolPop(pool);
    return 0;
}

// 投递本地通知：已提交 0 / 不可用或参数非法 -1
// 不预检授权状态：用户在系统设置里补授权后无需重启即可恢复投递，系统拒收由异步 error 日志记录。
// tag 仅用于同步提交日志；completion block 绝不捕获调用方字符串指针
int xm_notify_send(const char *tag, const char *title, const char *body) {
    if (!xm_notify_available() || !tag || !title || !body) return -1;

    void *pool = objc_autoreleasePoolPush();
    XmMsg0 msg_alloc = (XmMsg0)objc_msgSend;
    XmMsg0 msg_init = (XmMsg0)objc_msgSend;
    XmMsgIdVoid msg_set = (XmMsgIdVoid)objc_msgSend;

    // content = [[UNMutableNotificationContent alloc] init]（+1 持有）
    XmId content = msg_alloc((XmId)g_content_cls, xm_sel("alloc"));
    content = msg_init(content, xm_sel("init"));
    if (!content) {
        objc_autoreleasePoolPop(pool);
        return -1;
    }

    // title / body 转 NSString（stringWithUTF8String: 返回 +0 自动释放对象）
    XmId ns_title = ((XmMsgStr)objc_msgSend)((XmId)g_string_cls,
                                             xm_sel("stringWithUTF8String:"), title);
    XmId ns_body = ((XmMsgStr)objc_msgSend)((XmId)g_string_cls,
                                            xm_sel("stringWithUTF8String:"), body);
    // identifier 每次由 NSUUID 生成（NSString 在当前 pool 生命周期内有效，request 内部会 retain/copy）
    XmClass uuid_cls = (XmClass)objc_getClass("NSUUID");
    XmId ns_ident = NULL;
    if (uuid_cls) {
        XmId uuid = ((XmMsg0)objc_msgSend)((XmId)uuid_cls, xm_sel("UUID"));
        if (uuid) ns_ident = ((XmMsg0)objc_msgSend)(uuid, xm_sel("UUIDString"));
    }
    if (!ns_title || !ns_body || !ns_ident) {
        objc_release(content);
        objc_autoreleasePoolPop(pool);
        return -1;
    }
    msg_set(content, xm_sel("setTitle:"), ns_title);
    msg_set(content, xm_sel("setBody:"), ns_body);

    // sound：默认提示音（不支持时跳过，不影响投递）
    XmClass sound_cls = (XmClass)objc_getClass("UNNotificationSound");
    if (sound_cls) {
        XmId sound = ((XmMsg0)objc_msgSend)((XmId)sound_cls, xm_sel("defaultSound"));
        if (sound) msg_set(content, xm_sel("setSound:"), sound);
    }
    // interruptionLevel = 2（TimeSensitive）；不加 .critical、不设 badge
    XmSel set_level = xm_sel("setInterruptionLevel:");
    if (class_respondsToSelector(object_getClass(content), set_level)) {
        ((XmMsgULong)objc_msgSend)(content, set_level, (unsigned long)2);
    }

    // request = [UNNotificationRequest requestWithIdentifier:content:trigger:NULL]
    XmId request = ((XmMsgIdIdId)objc_msgSend)(
        (XmId)g_request_cls, xm_sel("requestWithIdentifier:content:trigger:"),
        ns_ident, content, NULL);
    objc_release(content); // request 已 retain content，释放我们的 +1 引用
    if (!request) {
        objc_autoreleasePoolPop(pool);
        return -1;
    }

    XmId center = ((XmMsg0)objc_msgSend)((XmId)g_center_cls,
                                         xm_sel("currentNotificationCenter"));
    if (!center) {
        objc_autoreleasePoolPop(pool);
        return -1;
    }
    static _Atomic long last_err_ts; // 异常错误日志 60s 节流，防刷屏
    ((XmMsgSend)objc_msgSend)(
        center, xm_sel("addNotificationRequest:withCompletionHandler:"), request,
        ^(XmId error) {
            if (error) {
                long code = ((XmMsgLong)objc_msgSend)(error, xm_sel("code"));
                long now = (long)time(NULL);
                long prev = atomic_load(&last_err_ts);
                if ((now < prev || now - prev >= 60) &&
                    atomic_compare_exchange_strong(&last_err_ts, &prev, now)) {
                    char line[128];
                    snprintf(line, sizeof(line), "send async err code=%ld", code);
                    log_notify(line);
                }
            } else {
                log_notify("send async ok");
            }
        });
    char line[256];
    snprintf(line, sizeof(line), "send submit tag=%s auth=%d",
             tag, atomic_load(&g_auth_state));
    log_notify(line);
    objc_autoreleasePoolPop(pool);
    return 0;
}
