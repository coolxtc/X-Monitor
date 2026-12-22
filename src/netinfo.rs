// per-process 网络实时速率：通过 netstat_shim.c 订阅私有 NetworkStatistics.framework
// 的 TCP/UDP source 计数（与 nettop / 活动监视器同源），后台线程每秒取一次
// 按 pid 汇总的累计字节并差分出 B/s。避开 `nettop -L 0` 连续模式的自旋 bug，
// 常驻开销接近 0，速率为 1 秒级刷新。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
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
    fn xm_netstat_snapshot(out: *mut NetEntry, max: i32) -> i32;
}

static CACHE: OnceLock<Mutex<Arc<NetRates>>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();

pub fn read() -> Arc<NetRates> {
    let cache = CACHE.get_or_init(|| {
        start_refresher();
        Mutex::new(Arc::new(NetRates::new()))
    });
    cache.lock().unwrap().clone()
}

fn start_refresher() {
    STARTED.get_or_init(|| {
        std::thread::spawn(|| {
            unsafe { xm_netstat_start() };
            // 等 source 回调完成初始建表后取基线
            std::thread::sleep(Duration::from_millis(200));
            let mut prev = snapshot();
            let mut prev_at = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let cur = snapshot();
                let now = Instant::now();
                publish(compute_rates(&prev, prev_at, &cur, now));
                prev = cur;
                prev_at = now;
            }
        });
    });
}

fn snapshot() -> NetBytes {
    let mut buf = [NetEntry { pid: 0, rx: 0, tx: 0 }; MAX_ENTRIES];
    let n = unsafe { xm_netstat_snapshot(buf.as_mut_ptr(), MAX_ENTRIES as i32) };
    let n = n.clamp(0, MAX_ENTRIES as i32) as usize;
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
fn compute_rates(
    prev: &NetBytes,
    prev_at: Instant,
    cur: &NetBytes,
    now: Instant,
) -> NetRates {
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
        assert!(compute_rates(&prev, t0, &cur, t0 + std::time::Duration::from_millis(50)).is_empty());
    }
}
