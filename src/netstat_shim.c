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

// 按 source 指针分桶的锁内哈希表：桶数组 + 链地址法，复用 XmSource.next 作桶内链，
// 使 find/insert/remove 均摊 O(1)，避免每秒全量回调触发 O(S²) 线性扫描。
#define XM_SOURCE_INIT_BUCKETS 64
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static XmSource **g_sources;   // 桶数组，每个桶是一条 XmSource 单链
static size_t g_sources_cap;   // 桶数量（2 的幂）
static size_t g_sources_count; // 活跃 source 数
static dispatch_queue_t g_queue;
// 以下三个字段只在其所属 g_queue 上创建/销毁/恢复/暂停（静态零初始化后不再跨线程裸写），
// 保证 NStatManager 回调、定时查询与销毁严格串行，无需额外锁
static NStatManagerRef g_manager;
static bool g_timer_resumed;
static dispatch_source_t g_timer;
static bool g_started; // 启动中或已启动；失败时回滚为 false（但调用方不会重试）
static bool g_active;  // 由 g_lock 保护：仅菜单展开时为 true

static void *load_fn(void *handle, const char *name) {
    return dlsym(handle, name);
}

// 启动失败：释放 dlopen 句柄并清空已解析符号，回滚 g_started 并只打印一次原因。
// Rust 侧（netinfo.rs:77）只在 refresher 线程首次运行时调用一次 start，失败后不会再重试，
// 因此启动失败意味着网络速率在本进程生命周期内持续为空，此处回滚仅维持状态一致性。
// 所有失败分支均在 g_queue 发布之前，清空符号不会与队列回调并发。
static void start_failed(void *handle, const char *reason) {
    if (handle) {
        dlclose(handle);
        g_key_pid = NULL;
        g_key_rx_bytes = NULL;
        g_key_tx_bytes = NULL;
        p_manager_create = NULL;
        p_manager_destroy = NULL;
        p_manager_add_all_tcp = NULL;
        p_manager_add_all_udp = NULL;
        p_manager_query_all_updates = NULL;
        p_source_query_description = NULL;
        p_source_set_description_block = NULL;
        p_source_set_counts_block = NULL;
        p_source_set_removed_block = NULL;
    }
    pthread_mutex_lock(&g_lock);
    g_started = false;
    pthread_mutex_unlock(&g_lock);
    static bool reported;
    if (!reported) {
        reported = true;
        fprintf(stderr, "[x-monitor] netstat shim unavailable (%s)\n", reason);
    }
}

// 释放全部本地 source 节点；调用方须已持有 g_lock。
// 销毁 manager 后清空：销毁前已排入 g_queue 的迟到回调因 find_locked 查不到节点而直接忽略。
static void clear_sources_locked(void) {
    for (size_t b = 0; b < g_sources_cap; b++) {
        XmSource *s = g_sources[b];
        while (s) {
            XmSource *next = s->next;
            free(s);
            s = next;
        }
        g_sources[b] = NULL;
    }
    g_sources_count = 0;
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

// 指针哈希：丢弃对齐低位后用 64 位混合打散，取桶数组低位掩码
static size_t ref_bucket(void *ref, size_t mask) {
    uint64_t h = (uint64_t)(uintptr_t)ref >> 3;
    h ^= h >> 30;
    h *= 0xbf58476d1ce4e5b9ull;
    h ^= h >> 27;
    h *= 0x94d049bb133111ebull;
    h ^= h >> 31;
    return (size_t)h & mask;
}

// 首次分配桶数组，负载因子达 3/4 时 2 倍扩容并重哈希；失败时保持原表可用
static bool ensure_buckets_locked(void) {
    size_t cap = g_sources_cap ? g_sources_cap : XM_SOURCE_INIT_BUCKETS;
    if (g_sources) {
        if (g_sources_count * 4 < cap * 3) return true;
        if (cap > SIZE_MAX / 2) return false;
    }
    size_t next_cap = g_sources ? cap * 2 : cap;
    XmSource **next = (XmSource **)calloc(next_cap, sizeof(XmSource *));
    if (!next) return false;
    if (g_sources) {
        size_t mask = next_cap - 1;
        for (size_t i = 0; i < cap; i++) {
            XmSource *s = g_sources[i];
            while (s) {
                XmSource *next_node = s->next;
                size_t b = ref_bucket(s->ref, mask);
                s->next = next[b];
                next[b] = s;
                s = next_node;
            }
        }
    }
    free(g_sources);
    g_sources = next;
    g_sources_cap = next_cap;
    return true;
}

static XmSource *find_locked(void *ref) {
    if (!g_sources) return NULL;
    size_t b = ref_bucket(ref, g_sources_cap - 1);
    for (XmSource *s = g_sources[b]; s; s = s->next) {
        if (s->ref == ref) return s;
    }
    return NULL;
}

static XmSource *get_or_add_locked(void *ref) {
    XmSource *s = find_locked(ref);
    if (s) return s;
    if (!ensure_buckets_locked()) return NULL;
    s = (XmSource *)calloc(1, sizeof(XmSource));
    if (!s) return NULL;
    s->ref = ref;
    size_t b = ref_bucket(ref, g_sources_cap - 1);
    s->next = g_sources[b];
    g_sources[b] = s;
    g_sources_count++;
    return s;
}

// 按 ref 摘除节点并释放；对应 removed block 的原链表删除语义
static void remove_locked(void *ref) {
    if (!g_sources) return;
    size_t b = ref_bucket(ref, g_sources_cap - 1);
    XmSource **link = &g_sources[b];
    while (*link) {
        if ((*link)->ref == ref) {
            XmSource *dead = *link;
            *link = dead->next;
            free(dead);
            g_sources_count--;
            return;
        }
        link = &(*link)->next;
    }
}

static void on_source_added(NStatSourceRef source) {
    pthread_mutex_lock(&g_lock);
    if (!g_active) {
        pthread_mutex_unlock(&g_lock);
        return;
    }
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
        remove_locked((void *)removed);
        pthread_mutex_unlock(&g_lock);
    });
    p_source_query_description(source);
}

static void activate_on_queue(void);
static void deactivate_on_queue(void);

// 初始化符号与 g_queue（整个进程只执行一次）；manager 订阅本身随菜单展开/收起按需创建与销毁，
// 若启动完成时菜单已展开则立即补激活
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
        start_failed(NULL, "dlopen NetworkStatistics failed");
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
        !p_manager_destroy || !p_manager_add_all_tcp || !p_manager_add_all_udp ||
        !p_manager_query_all_updates || !p_source_query_description ||
        !p_source_set_description_block || !p_source_set_counts_block ||
        !p_source_set_removed_block) {
        start_failed(handle, "missing required symbols");
        return;
    }

    // 先把 queue 句柄发布到 g_lock 内，再交由下方/后续 set_active 的 dispatch_sync 驱动激活；
    // 菜单若已在启动期间展开，这里立即补一次激活（activate_on_queue 幂等）
    dispatch_queue_t queue = dispatch_queue_create("com.echo.x-monitor.netstat", DISPATCH_QUEUE_SERIAL);
    if (!queue) {
        start_failed(handle, "dispatch_queue_create failed");
        return;
    }
    pthread_mutex_lock(&g_lock);
    g_queue = queue;
    pthread_mutex_unlock(&g_lock);
    dispatch_sync(queue, ^{
        activate_on_queue();
    });
}

// 仅在 g_queue 上执行：按需创建 timer 与 manager 并恢复订阅
static void activate_on_queue(void) {
    pthread_mutex_lock(&g_lock);
    bool active = g_active;
    pthread_mutex_unlock(&g_lock);
    if (!active || !p_manager_create) return;

    if (!g_manager) {
        NStatManagerRef m = p_manager_create(kCFAllocatorDefault, g_queue, ^(NStatSourceRef source) {
            on_source_added(source);
        });
        if (!m) {
            // 运行期创建失败不释放 g_queue、不回滚 g_started：本轮速率为空，下次展开菜单重试
            static bool reported_create_fail;
            if (!reported_create_fail) {
                reported_create_fail = true;
                fprintf(stderr, "[x-monitor] NStatManagerCreate failed on activate\n");
            }
            return;
        }
        g_manager = m;
        p_manager_add_all_tcp(m);
        p_manager_add_all_udp(m);
    }

    // 每秒触发一次全量 source 更新（counts 回调随数据变化到达）；
    // 菜单关闭时 suspend 该 timer 并销毁 manager，杜绝后台常驻唤醒
    if (!g_timer) {
        g_timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, g_queue);
        if (g_timer) {
            dispatch_source_set_timer(g_timer, dispatch_time(DISPATCH_TIME_NOW, 0),
                                      1ull * NSEC_PER_SEC, 100ull * NSEC_PER_MSEC);
            dispatch_source_set_event_handler(g_timer, ^{
                NStatManagerRef cur = g_manager; // 同在 g_queue 串行访问，无并发销毁
                if (cur) {
                    p_manager_query_all_updates(cur, ^{
                    });
                }
            });
        }
    }
    if (g_timer && !g_timer_resumed) {
        dispatch_resume(g_timer);
        g_timer_resumed = true;
    }
}

// 仅在 g_queue 上执行：挂起 timer、销毁 manager（断开内核 nstat 订阅）并清空本地 source 表
static void deactivate_on_queue(void) {
    if (g_timer && g_timer_resumed) {
        dispatch_suspend(g_timer);
        g_timer_resumed = false;
    }
    if (g_manager) {
        NStatManagerRef m = g_manager;
        g_manager = NULL;
        p_manager_destroy(m);
    }
    pthread_mutex_lock(&g_lock);
    clear_sources_locked();
    pthread_mutex_unlock(&g_lock);
}

// 菜单展开/收起时启停采集：展开时在 g_queue 上重建 manager 恢复订阅，收起时彻底销毁 manager，
// 避免 NetworkStatistics 在后台继续推送新 socket 的 description/counts 并触发 queryDescription 网络请求。
// 用 dispatch_sync 串到 g_queue：返回时 manager 与本地 source 表均已销毁完毕，与回调零并发。
void xm_netstat_set_active(bool active) {
    pthread_mutex_lock(&g_lock);
    g_active = active;
    dispatch_queue_t queue = g_queue;
    pthread_mutex_unlock(&g_lock);
    if (!queue) return; // shim 尚未完成初始化：g_active 已记录，start 收尾时会按 g_active 补激活
    dispatch_sync(queue, ^{
        if (active) {
            activate_on_queue();
        } else {
            deactivate_on_queue();
        }
    });
}

// 当前所有活跃 source 按 pid 汇总后的累计字节；返回条目数。
// 锁内仅遍历哈希表各桶拷贝 (pid, rx, tx) 快照，锁外以开放寻址哈希按 pid 聚合，
// 消除锁内 O(S²) 线性扫描；保持「先到先得、max 上限」的返回条目语义不变。
#define XM_SNAPSHOT_STACK 512
int xm_netstat_snapshot(XmNetEntry *out, int max) {
    if (!out || max <= 0) return 0;
    XmNetEntry stack_buf[XM_SNAPSHOT_STACK];
    XmNetEntry *buf = stack_buf;
    size_t cap = XM_SNAPSHOT_STACK;
    size_t count = 0;
    bool truncated = false;
    pthread_mutex_lock(&g_lock);
    for (size_t b = 0; b < g_sources_cap && !truncated; b++) {
        for (XmSource *s = g_sources[b]; s; s = s->next) {
            if (s->pid <= 0 || (s->rx == 0 && s->tx == 0)) continue;
            if (count == cap) {
                size_t next_cap = cap * 2;
                XmNetEntry *grown = (XmNetEntry *)malloc(next_cap * sizeof(XmNetEntry));
                if (!grown) {
                    truncated = true;
                    break;
                }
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
