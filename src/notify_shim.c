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
//   int xm_notify_send(const char *title,
//                      const char *body);            已提交 0 / 不可用 -1

#include <dlfcn.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>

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
typedef void (*XmMsg0Void)(XmId, XmSel);
typedef XmId (*XmMsgId)(XmId, XmSel, XmId);
typedef void (*XmMsgIdVoid)(XmId, XmSel, XmId);
typedef XmId (*XmMsgStr)(XmId, XmSel, const char *);
typedef XmId (*XmMsgIdIdId)(XmId, XmSel, XmId, XmId, XmId);
typedef void (*XmMsgAuth)(XmId, XmSel, unsigned long, XmAuthBlock);
typedef void (*XmMsgSend)(XmId, XmSel, XmId, XmSendBlock);

static pthread_once_t g_once = PTHREAD_ONCE_INIT;
static bool g_ready;
static XmClass g_center_cls; // UNUserNotificationCenter
static XmClass g_content_cls; // UNMutableNotificationContent
static XmClass g_request_cls; // UNNotificationRequest
static XmClass g_string_cls; // NSString

static XmSel xm_sel(const char *name) {
    return (XmSel)sel_registerName(name);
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

// 幂等请求通知授权：只真正调用一次；4 = UNAuthorizationOptionAlert（不带 badge/sound）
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
        (unsigned long)4, ^(bool granted, XmId error) {
            (void)granted;
            if (error) {
                static _Atomic int reported;
                int exp = 0;
                if (atomic_compare_exchange_strong(&reported, &exp, 1)) {
                    fprintf(stderr,
                            "[x-monitor] notify auth failed (check notification permission)\n");
                }
            }
        });
    objc_autoreleasePoolPop(pool);
    return 0;
}

// 投递本地通知：可用且已提交返回 0，不可用返回 -1
int xm_notify_send(const char *title, const char *body) {
    if (!xm_notify_available() || !title || !body) return -1;

    void *pool = objc_autoreleasePoolPush();
    XmMsgStr str_with_utf8 = (XmMsgStr)objc_msgSend;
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
    XmId ns_title = str_with_utf8((XmId)g_string_cls, xm_sel("stringWithUTF8String:"), title);
    XmId ns_body = str_with_utf8((XmId)g_string_cls, xm_sel("stringWithUTF8String:"), body);
    XmId ns_ident = str_with_utf8((XmId)g_string_cls, xm_sel("stringWithUTF8String:"), "xmon-alert");
    if (!ns_title || !ns_body || !ns_ident) {
        objc_release(content);
        objc_autoreleasePoolPop(pool);
        return -1;
    }
    msg_set(content, xm_sel("setTitle:"), ns_title);
    msg_set(content, xm_sel("setBody:"), ns_body);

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
    ((XmMsgSend)objc_msgSend)(
        center, xm_sel("addNotificationRequest:withCompletionHandler:"), request,
        ^(XmId error) {
            if (error) {
                // 投递失败只在 stderr 打一行诊断（只打一次），不弹任何 UI
                static _Atomic int reported;
                int exp = 0;
                if (atomic_compare_exchange_strong(&reported, &exp, 1)) {
                    fprintf(stderr, "[x-monitor] notify send rejected by system\n");
                }
            }
        });
    objc_autoreleasePoolPop(pool);
    return 0;
}
