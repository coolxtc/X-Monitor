// per-process 网络实时速率：通过 netstat_shim.c 订阅私有 NetworkStatistics.framework
// 的 TCP/UDP source 计数（与 nettop / 活动监视器同源），按 pid 汇总的累计字节差分出 B/s。
// 仅菜单展开时激活刷新线程与 C shim 的 source 查询，关闭面板即停，避免常驻唤醒。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub type NetRates = HashMap<i32, (f64, f64)>; // pid → (in B/s, out B/s)
type NetBytes = HashMap<i32, (u64, u64)>; // pid → (bytes_in, bytes_out)

const MAX_ENTRIES: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
struct NetEntry {
    pid: i32,
    rx: u64,
    tx: u64,
}

extern "C" {
    fn xm_netstat_start();
    fn xm_netstat_set_active(active: bool);
    fn xm_netstat_snapshot(out: *mut NetEntry, max: i32) -> i32;
}

static CACHE: OnceLock<Mutex<Arc<NetRates>>> = OnceLock::new();
static ACTIVE: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();
static REFRESHER_STARTED: OnceLock<()> = OnceLock::new();
static EPOCH: AtomicU64 = AtomicU64::new(0);

fn active_signal() -> &'static (Mutex<bool>, Condvar) {
    ACTIVE.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

fn is_active() -> bool {
    *active_signal().0.lock().unwrap()
}

pub fn read() -> Arc<NetRates> {
    // 未激活时返回空表，不启动刷新线程
    let cache = CACHE.get_or_init(|| Mutex::new(Arc::new(NetRates::new())));
    cache.lock().unwrap().clone()
}

// 菜单展开/收起时启停采集；epoch 递增使旧基线失效，避免跨关闭期算错速率
pub fn set_active(active: bool) {
    let (lock, cv) = active_signal();
    *lock.lock().unwrap() = active;
    cv.notify_all();
    if active {
        EPOCH.fetch_add(1, Ordering::Relaxed);
    } else {
        publish(NetRates::new());
    }
    unsafe { xm_netstat_set_active(active) };
    if active {
        REFRESHER_STARTED.get_or_init(|| {
            std::thread::spawn(refresher_loop);
        });
    }
}

fn refresher_loop() {
    unsafe { xm_netstat_start() };
    let (lock, cv) = active_signal();
    // 栈缓冲只分配一次，复用于每轮快照
    let mut buf = [NetEntry {
        pid: 0,
        rx: 0,
        tx: 0,
    }; MAX_ENTRIES];
    loop {
        {
            let mut active = lock.lock().unwrap();
            while !*active {
                active = cv.wait(active).unwrap();
            }
        }
        let epoch = EPOCH.load(Ordering::Relaxed);
        // 等 subscription 的初始 source 回调完成再取基线
        std::thread::sleep(Duration::from_millis(200));
        let mut prev = snapshot(&mut buf);
        let mut prev_at = Instant::now();
        while is_active() && EPOCH.load(Ordering::Relaxed) == epoch {
            std::thread::sleep(Duration::from_secs(1));
            if !is_active() || EPOCH.load(Ordering::Relaxed) != epoch {
                break;
            }
            let cur = snapshot(&mut buf);
            let now = Instant::now();
            publish(compute_rates(&prev, prev_at, &cur, now));
            prev = cur;
            prev_at = now;
        }
    }
}

fn snapshot(buf: &mut [NetEntry]) -> NetBytes {
    let n = unsafe { xm_netstat_snapshot(buf.as_mut_ptr(), buf.len() as i32) };
    let n = n.clamp(0, buf.len() as i32) as usize;
    buf[..n].iter().map(|e| (e.pid, (e.rx, e.tx))).collect()
}

fn publish(rates: NetRates) {
    if let Some(c) = CACHE.get() {
        if let Ok(mut guard) = c.lock() {
            *guard = Arc::new(rates);
        }
    }
}

// 用相邻两次快照的真实时间间隔算每个 pid 的速率；无基线、计数器回退或窗口过小则跳过
fn compute_rates(prev: &NetBytes, prev_at: Instant, cur: &NetBytes, now: Instant) -> NetRates {
    let dt = now.duration_since(prev_at).as_secs_f64();
    if dt <= 0.1 {
        return NetRates::new();
    }
    cur.iter()
        .filter_map(|(&pid, &(cur_in, cur_out))| {
            let &(prev_in, prev_out) = prev.get(&pid)?;
            if cur_in < prev_in || cur_out < prev_out {
                return None;
            }
            let in_rate = (cur_in - prev_in) as f64 / dt;
            let out_rate = (cur_out - prev_out) as f64 / dt;
            if in_rate == 0.0 && out_rate == 0.0 {
                None
            } else {
                Some((pid, (in_rate, out_rate)))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_rates_uses_actual_interval() {
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(1);
        let prev: NetBytes = [(1, (100, 200)), (2, (50, 50)), (3, (10, 10)), (5, (0, 0))]
            .into_iter()
            .collect();
        let cur: NetBytes = [
            (1, (1100, 2200)),
            (2, (40, 60)),
            (3, (10, 10)),
            (4, (999, 999)),
            (5, (30, 40)),
        ]
        .into_iter()
        .collect();
        let rates = compute_rates(&prev, t0, &cur, t1);
        assert_eq!(rates.get(&1), Some(&(1000.0, 2000.0)));
        assert_eq!(rates.get(&5), Some(&(30.0, 40.0)));
        assert_eq!(rates.get(&2), None); // 计数器回退（如 flow 关闭）
        assert_eq!(rates.get(&3), None); // 无增量
        assert_eq!(rates.get(&4), None); // 新 pid 无基线
        assert_eq!(rates.len(), 2);
    }

    #[test]
    fn compute_rates_ignores_tiny_interval() {
        let t0 = Instant::now();
        let prev: NetBytes = [(1, (0, 0))].into_iter().collect();
        let cur: NetBytes = [(1, (100, 100))].into_iter().collect();
        assert!(
            compute_rates(&prev, t0, &cur, t0 + std::time::Duration::from_millis(50)).is_empty()
        );
    }
}
