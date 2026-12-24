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
#include <string.h>

typedef struct __NStatManager *NStatManagerRef;
typedef struct __NStatSource *NStatSourceRef;

typedef void (^XmAddedBlock)(NStatSourceRef source);
typedef void (^XmDictBlock)(CFDictionaryRef dict);
typedef void (^XmRemovedBlock)(NStatSourceRef source);
typedef void (^XmVoidBlock)(void);

static NStatManagerRef (*p_manager_create)(CFAllocatorRef, dispatch_queue_t, XmAddedBlock);
static void (*p_manager_destroy)(NStatManagerRef);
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
static bool g_started; // 启动中或已启动；失败时回滚为 false（但调用方不会重试）
static bool g_active; // 仅菜单展开时驱动 source 更新，避免常驻唤醒
static bool g_timer_resumed;
static dispatch_source_t g_timer;

static void *load_fn(void *handle, const char *name) {
    return dlsym(handle, name);
}

// 启动失败：回滚 g_started 并只打印一次原因。
// Rust 侧（netinfo.rs:77）只在 refresher 线程首次运行时调用一次 start，失败后不会再重试，
// 因此启动失败意味着网络速率在本进程生命周期内持续为空，此处回滚仅维持状态一致性。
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

// 启动失败路径的资源清理：先销毁 manager（其回调在 g_queue 上），再清空全局句柄并释放 queue。
// NStatManagerDestroy 是私有框架的配对释放 API；若该符号缺失则不臆造 CFRelease，仅回收其余资源。
static void cleanup_failed_start(NStatManagerRef manager) {
    if (manager && p_manager_destroy) {
        p_manager_destroy(manager);
    }
    pthread_mutex_lock(&g_lock);
    XmSource *dead = g_sources;
    g_sources = NULL;
    g_timer = NULL;
    g_timer_resumed = false;
    dispatch_queue_t queue = g_queue;
    g_queue = NULL;
    pthread_mutex_unlock(&g_lock);
    while (dead) {
        XmSource *next = dead->next;
        free(dead);
        dead = next;
    }
    if (queue) {
        dispatch_release(queue);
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

// 启动订阅（只生效一次）；任何一步失败都清理已创建资源、回滚 g_started 并打印一次原因，快照为空
void xm_netstat_start(void) {
    pthread_mutex_lock(&g_lock);
    if (g_started) {
        pthread_mutex_unlock(&g_lock);
        return;
    }
    g_started = true; // 先占位防止并发重复初始化，失败时由 start_failed 回滚（调用方不会重试）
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
    p_manager_destroy = (void (*)(NStatManagerRef))load_fn(handle, "NStatManagerDestroy");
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
        cleanup_failed_start(NULL);
        start_failed("NStatManagerCreate failed");
        return;
    }
    p_manager_add_all_tcp(manager);
    p_manager_add_all_udp(manager);

    // 每秒触发一次全量 source 更新（counts 回调随数据变化到达）；
    // 菜单关闭时 suspend 该 timer，避免常驻唤醒
    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, g_queue);
    if (!timer) {
        cleanup_failed_start(manager);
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

// 当前所有活跃 source 按 pid 汇总后的累计字节；返回条目数。
// 锁内仅线性拷贝各 source 的 (pid, rx, tx) 快照，锁外以开放寻址哈希按 pid 聚合，
// 消除锁内 O(S²) 线性扫描；保持「先到先得、max 上限」的返回条目语义不变。
#define XM_SNAPSHOT_STACK 512
int xm_netstat_snapshot(XmNetEntry *out, int max) {
    if (!out || max <= 0) return 0;
    XmNetEntry stack_buf[XM_SNAPSHOT_STACK];
    XmNetEntry *buf = stack_buf;
    size_t cap = XM_SNAPSHOT_STACK;
    size_t count = 0;
    pthread_mutex_lock(&g_lock);
    for (XmSource *s = g_sources; s; s = s->next) {
        if (s->pid <= 0 || (s->rx == 0 && s->tx == 0)) continue;
        if (count == cap) {
            size_t next_cap = cap * 2;
            XmNetEntry *grown = (XmNetEntry *)malloc(next_cap * sizeof(XmNetEntry));
            if (!grown) break;
            memcpy(grown, buf, count * sizeof(XmNetEntry));
            if (buf != stack_buf) free(buf);
            buf = grown;
            cap = next_cap;
        }
        buf[count].pid = s->pid;
        buf[count].rx = s->rx;
        buf[count].tx = s->tx;
        count++;
    }
    pthread_mutex_unlock(&g_lock);

    size_t table_cap = 16;
    while (table_cap < count * 2 + 1) table_cap <<= 1;
    int32_t *keys = (int32_t *)calloc(table_cap, sizeof(int32_t));
    int32_t *slots = (int32_t *)malloc(table_cap * sizeof(int32_t));
    int n = 0;
    if (keys && slots) {
        size_t mask = table_cap - 1;
        for (size_t i = 0; i < count; i++) {
            int32_t pid = buf[i].pid;
            size_t h = (size_t)((uint32_t)pid * 2654435761u) & mask;
            while (keys[h] != 0 && keys[h] != pid) h = (h + 1) & mask;
            if (keys[h] == pid) {
                out[slots[h]].rx += buf[i].rx;
                out[slots[h]].tx += buf[i].tx;
            } else if (n < max) {
                keys[h] = pid;
                slots[h] = n;
                out[n].pid = pid;
                out[n].rx = buf[i].rx;
                out[n].tx = buf[i].tx;
                n++;
            }
        }
    }
    free(keys);
    free(slots);
    if (buf != stack_buf) free(buf);
    return n;
}
