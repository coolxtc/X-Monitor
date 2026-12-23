// 极薄 C shim：dlopen 私有 NetworkStatistics.framework，用 blocks 订阅系统级
// TCP/UDP source 的累计收发字节（与 nettop / 活动监视器同源），按 pid 汇总。
// 对外只暴露 C ABI，Rust 侧定时取快照并差分出实时速率。
// 注：nettop -L 0 连续模式存在自旋 bug（常驻吃满 1 核），所以直接用框架本体。

#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct __NStatManager *NStatManagerRef;
typedef struct __NStatSource *NStatSourceRef;

typedef void (^XmAddedBlock)(NStatSourceRef source);
typedef void (^XmDictBlock)(CFDictionaryRef dict);
typedef void (^XmRemovedBlock)(NStatSourceRef source);
typedef void (^XmVoidBlock)(void);

static NStatManagerRef (*p_manager_create)(CFAllocatorRef, dispatch_queue_t, XmAddedBlock);
static void (*p_manager_add_all_tcp)(NStatManagerRef);
static void (*p_manager_add_all_udp)(NStatManagerRef);
static void (*p_manager_query_all_updates)(NStatManagerRef, XmVoidBlock);
static void (*p_source_query_description)(NStatSourceRef);
static void (*p_source_set_description_block)(NStatSourceRef, XmDictBlock);
static void (*p_source_set_counts_block)(NStatSourceRef, XmDictBlock);
static void (*p_source_set_removed_block)(NStatSourceRef, XmRemovedBlock);

static CFStringRef g_key_pid;
static CFStringRef g_key_rx_bytes;
static CFStringRef g_key_tx_bytes;

typedef struct XmSource {
    void *ref;
    int32_t pid;
    uint64_t rx;
    uint64_t tx;
    struct XmSource *next;
} XmSource;

typedef struct {
    int32_t pid;
    uint64_t rx;
    uint64_t tx;
} XmNetEntry;

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static XmSource *g_sources;
static dispatch_queue_t g_queue;
static bool g_started; // 启动中或已启动；失败时回滚为 false 允许重试
static bool g_active; // 仅菜单展开时驱动 source 更新，避免常驻唤醒
static bool g_timer_resumed;
static dispatch_source_t g_timer;

static void *load_fn(void *handle, const char *name) {
    return dlsym(handle, name);
}

// 启动失败：回滚 g_started 允许后续重试，失败原因只打印一次
static void start_failed(const char *reason) {
    pthread_mutex_lock(&g_lock);
    g_started = false;
    pthread_mutex_unlock(&g_lock);
    static bool reported;
    if (!reported) {
        reported = true;
        fprintf(stderr, "[x-monitor] netstat shim unavailable (%s)\n", reason);
    }
}

static CFStringRef load_cfstring_symbol(void *handle, const char *name) {
    CFStringRef *slot = (CFStringRef *)dlsym(handle, name);
    return slot ? *slot : NULL;
}

static uint64_t dict_u64(CFDictionaryRef dict, CFStringRef key, bool *ok) {
    *ok = false;
    if (!dict || !key) return 0;
    CFTypeRef value = CFDictionaryGetValue(dict, key);
    if (!value || CFGetTypeID(value) != CFNumberGetTypeID()) return 0;
    int64_t n = 0;
    if (!CFNumberGetValue((CFNumberRef)value, kCFNumberSInt64Type, &n)) return 0;
    *ok = true;
    return n < 0 ? 0 : (uint64_t)n;
}

static int32_t dict_pid(CFDictionaryRef dict, CFStringRef key) {
    if (!dict || !key) return 0;
    CFTypeRef value = CFDictionaryGetValue(dict, key);
    if (!value || CFGetTypeID(value) != CFNumberGetTypeID()) return 0;
    int32_t n = 0;
    if (!CFNumberGetValue((CFNumberRef)value, kCFNumberSInt32Type, &n)) return 0;
    return n;
}

static XmSource *find_locked(void *ref) {
    for (XmSource *s = g_sources; s; s = s->next) {
        if (s->ref == ref) return s;
    }
    return NULL;
}

static XmSource *get_or_add_locked(void *ref) {
    XmSource *s = find_locked(ref);
    if (s) return s;
    s = (XmSource *)calloc(1, sizeof(XmSource));
    if (!s) return NULL;
    s->ref = ref;
    s->next = g_sources;
    g_sources = s;
    return s;
}

static void on_source_added(NStatSourceRef source) {
    pthread_mutex_lock(&g_lock);
    get_or_add_locked((void *)source);
    pthread_mutex_unlock(&g_lock);

    p_source_set_description_block(source, ^(CFDictionaryRef dict) {
        int32_t pid = dict_pid(dict, g_key_pid);
        pthread_mutex_lock(&g_lock);
        XmSource *s = find_locked((void *)source);
        if (s && pid > 0) s->pid = pid;
        pthread_mutex_unlock(&g_lock);
    });
    p_source_set_counts_block(source, ^(CFDictionaryRef dict) {
        bool ok_rx = false, ok_tx = false;
        uint64_t rx = dict_u64(dict, g_key_rx_bytes, &ok_rx);
        uint64_t tx = dict_u64(dict, g_key_tx_bytes, &ok_tx);
        pthread_mutex_lock(&g_lock);
        XmSource *s = find_locked((void *)source);
        if (s) {
            if (ok_rx) s->rx = rx;
            if (ok_tx) s->tx = tx;
        }
        pthread_mutex_unlock(&g_lock);
    });
    p_source_set_removed_block(source, ^(NStatSourceRef removed) {
        pthread_mutex_lock(&g_lock);
        XmSource **link = &g_sources;
        while (*link) {
            if ((*link)->ref == (void *)removed) {
                XmSource *dead = *link;
                *link = dead->next;
                free(dead);
                break;
            }
            link = &(*link)->next;
        }
        pthread_mutex_unlock(&g_lock);
    });
    p_source_query_description(source);
}

// 启动订阅（只生效一次）；任何一步失败都回滚 g_started 并打印一次原因，快照为空
void xm_netstat_start(void) {
    pthread_mutex_lock(&g_lock);
    if (g_started) {
        pthread_mutex_unlock(&g_lock);
        return;
    }
    g_started = true; // 先占位防止并发重复初始化，失败时由 start_failed 回滚
    pthread_mutex_unlock(&g_lock);

    void *handle = dlopen(
        "/System/Library/PrivateFrameworks/NetworkStatistics.framework/Versions/A/NetworkStatistics",
        RTLD_LAZY | RTLD_LOCAL);
    if (!handle) {
        handle = dlopen(
            "/System/Library/PrivateFrameworks/NetworkStatistics.framework/NetworkStatistics",
            RTLD_LAZY | RTLD_LOCAL);
    }
    if (!handle) {
        start_failed("dlopen NetworkStatistics failed");
        return;
    }

    g_key_pid = load_cfstring_symbol(handle, "kNStatSrcKeyPID");
    g_key_rx_bytes = load_cfstring_symbol(handle, "kNStatSrcKeyRxBytes");
    g_key_tx_bytes = load_cfstring_symbol(handle, "kNStatSrcKeyTxBytes");
    p_manager_create = (NStatManagerRef (*)(CFAllocatorRef, dispatch_queue_t, XmAddedBlock))
        load_fn(handle, "NStatManagerCreate");
    p_manager_add_all_tcp = (void (*)(NStatManagerRef))load_fn(handle, "NStatManagerAddAllTCP");
    p_manager_add_all_udp = (void (*)(NStatManagerRef))load_fn(handle, "NStatManagerAddAllUDP");
    p_manager_query_all_updates = (void (*)(NStatManagerRef, XmVoidBlock))
        load_fn(handle, "NStatManagerQueryAllSourcesUpdate");
    p_source_query_description = (void (*)(NStatSourceRef))
        load_fn(handle, "NStatSourceQueryDescription");
    p_source_set_description_block = (void (*)(NStatSourceRef, XmDictBlock))
        load_fn(handle, "NStatSourceSetDescriptionBlock");
    p_source_set_counts_block = (void (*)(NStatSourceRef, XmDictBlock))
        load_fn(handle, "NStatSourceSetCountsBlock");
    p_source_set_removed_block = (void (*)(NStatSourceRef, XmRemovedBlock))
        load_fn(handle, "NStatSourceSetRemovedBlock");

    if (!g_key_pid || !g_key_rx_bytes || !g_key_tx_bytes || !p_manager_create ||
        !p_manager_add_all_tcp || !p_manager_add_all_udp || !p_manager_query_all_updates ||
        !p_source_query_description || !p_source_set_description_block ||
        !p_source_set_counts_block || !p_source_set_removed_block) {
        start_failed("missing required symbols");
        return;
    }

    g_queue = dispatch_queue_create("com.echo.x-monitor.netstat", DISPATCH_QUEUE_SERIAL);
    if (!g_queue) {
        start_failed("dispatch_queue_create failed");
        return;
    }
    NStatManagerRef manager = p_manager_create(kCFAllocatorDefault, g_queue, ^(NStatSourceRef source) {
        on_source_added(source);
    });
    if (!manager) {
        start_failed("NStatManagerCreate failed");
        return;
    }
    p_manager_add_all_tcp(manager);
    p_manager_add_all_udp(manager);

    // 每秒触发一次全量 source 更新（counts 回调随数据变化到达）；
    // 菜单关闭时 suspend 该 timer，避免常驻唤醒
    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, g_queue);
    if (!timer) {
        start_failed("dispatch_source_create failed");
        return;
    }
    dispatch_source_set_timer(timer, dispatch_time(DISPATCH_TIME_NOW, 0),
                              1ull * NSEC_PER_SEC, 100ull * NSEC_PER_MSEC);
    dispatch_source_set_event_handler(timer, ^{
        bool active;
        pthread_mutex_lock(&g_lock);
        active = g_active;
        pthread_mutex_unlock(&g_lock);
        if (active) {
            p_manager_query_all_updates(manager, ^{
            });
        }
    });
    pthread_mutex_lock(&g_lock);
    g_timer = timer;
    if (g_active) {
        dispatch_resume(timer);
        g_timer_resumed = true;
    }
    pthread_mutex_unlock(&g_lock);
}

// 菜单展开/收起时启停 source 更新；manager 与 timer 只创建一次，避免反复初始化私有框架
void xm_netstat_set_active(bool active) {
    pthread_mutex_lock(&g_lock);
    g_active = active;
    if (g_started && g_timer) {
        if (active && !g_timer_resumed) {
            dispatch_resume(g_timer);
            g_timer_resumed = true;
        } else if (!active && g_timer_resumed) {
            dispatch_suspend(g_timer);
            g_timer_resumed = false;
        }
    }
    pthread_mutex_unlock(&g_lock);
}

// 当前所有活跃 source 按 pid 汇总后的累计字节；返回条目数
int xm_netstat_snapshot(XmNetEntry *out, int max) {
    if (!out || max <= 0) return 0;
    int n = 0;
    pthread_mutex_lock(&g_lock);
    for (XmSource *s = g_sources; s; s = s->next) {
        if (s->pid <= 0 || (s->rx == 0 && s->tx == 0)) continue;
        int idx = -1;
        for (int i = 0; i < n; i++) {
            if (out[i].pid == s->pid) {
                idx = i;
                break;
            }
        }
        if (idx < 0) {
            if (n >= max) continue;
            idx = n++;
            out[idx].pid = s->pid;
            out[idx].rx = 0;
            out[idx].tx = 0;
        }
        out[idx].rx += s->rx;
        out[idx].tx += s->tx;
    }
    pthread_mutex_unlock(&g_lock);
    return n;
}
