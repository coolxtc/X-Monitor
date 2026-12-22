// per-app 网络流量：nettop 输出 CSV，解析 process.pid → 累计 bytes_in/out 与速率。
// 首次同步读取，此后后台线程每 15 秒刷新缓存（nettop 是子进程，不阻塞主线程）。
// 速率在刷新线程内按两次快照的真实间隔计算，避免采样周期（5s）与刷新周期（15s）错配导致数值放大。

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub type NetBytes = HashMap<i32, (u64, u64)>; // pid → (bytes_in, bytes_out)

const REFRESH_INTERVAL: Duration = Duration::from_secs(15);

// 累计值 + 最近一次刷新窗口内的平均速率（B/s）
#[derive(Default)]
pub struct NetSnapshot {
    pub bytes: NetBytes,
    pub rates: HashMap<i32, (f64, f64)>,
}

static CACHE: OnceLock<Mutex<Arc<NetSnapshot>>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();

pub fn read() -> Arc<NetSnapshot> {
    let cache = CACHE.get_or_init(|| {
        let initial_bytes = read_fresh();
        start_refresher(initial_bytes.clone());
        let first = Arc::new(NetSnapshot {
            bytes: initial_bytes,
            rates: HashMap::new(),
        });
        Mutex::new(first)
    });
    cache.lock().unwrap().clone()
}

fn start_refresher(initial: NetBytes) {
    STARTED.get_or_init(move || {
        std::thread::spawn(move || {
            let mut prev = (initial, Instant::now());
            loop {
                std::thread::sleep(REFRESH_INTERVAL);
                let now = Instant::now();
                let bytes = read_fresh();
                let rates = compute_rates(&prev.0, prev.1, &bytes, now);
                prev = (bytes.clone(), now);
                let snap = Arc::new(NetSnapshot { bytes, rates });
                if let Some(c) = CACHE.get() {
                    if let Ok(mut c) = c.lock() {
                        *c = snap;
                    }
                }
            }
        });
    });
}

// 用两次 nettop 快照的真实时间间隔算每个 pid 的平均速率；无基线、计数器回退或窗口过小则跳过
fn compute_rates(
    prev: &NetBytes,
    prev_at: Instant,
    cur: &NetBytes,
    now: Instant,
) -> HashMap<i32, (f64, f64)> {
    let dt = now.duration_since(prev_at).as_secs_f64();
    if dt <= 0.1 {
        return HashMap::new();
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

fn read_fresh() -> NetBytes {
    let out = Command::new("/usr/bin/nettop")
        .args(["-P", "-L", "1"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    parse_nettop(&out)
}

// 格式: time,process.pid,interface,state,bytes_in,bytes_out,...
// 同一 pid 可能有多条记录（多接口/多状态），累加而非覆盖
fn parse_nettop(out: &str) -> NetBytes {
    let mut result = NetBytes::new();
    for line in out.lines().skip(1) {
        let cols: Vec<&str> = line.split(',').collect();
        if cols.len() < 6 {
            continue;
        }
        let pid = match cols[1].rsplit('.').next().and_then(|s| s.parse::<i32>().ok()) {
            Some(p) => p,
            None => continue,
        };
        let bytes_in = cols[4].parse::<u64>().unwrap_or(0);
        let bytes_out = cols[5].parse::<u64>().unwrap_or(0);
        result
            .entry(pid)
            .and_modify(|e| {
                e.0 = e.0.saturating_add(bytes_in);
                e.1 = e.1.saturating_add(bytes_out);
            })
            .or_insert((bytes_in, bytes_out));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "time,,interface,state,bytes_in,bytes_out,rx_dupe\n\
12:45:05.000000,remoted.130,,,120745,163625,0\n\
12:45:05.000000,remoted.130,en0,0,1000,2000,0\n\
12:45:05.000000,Unknown,,,1,2,0\n\
bad-line,too-short\n";

    #[test]
    fn parse_nettop_aggregates_interfaces_per_pid() {
        let net = parse_nettop(SAMPLE);
        // 同一 pid 多接口累加；非法 pid / 缺列行忽略
        assert_eq!(net.get(&130), Some(&(121745, 165625)));
        assert_eq!(net.len(), 1);
    }

    #[test]
    fn compute_rates_uses_actual_interval() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(10);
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
        assert_eq!(rates.get(&1), Some(&(100.0, 200.0)));
        assert_eq!(rates.get(&5), Some(&(3.0, 4.0)));
        assert_eq!(rates.get(&2), None); // 计数器回退
        assert_eq!(rates.get(&3), None); // 无增量
        assert_eq!(rates.get(&4), None); // 新 pid 无基线
        assert_eq!(rates.len(), 2);
    }

    #[test]
    fn compute_rates_ignores_tiny_interval() {
        let t0 = Instant::now();
        let prev: NetBytes = [(1, (0, 0))].into_iter().collect();
        let cur: NetBytes = [(1, (100, 100))].into_iter().collect();
        assert!(compute_rates(&prev, t0, &cur, t0 + Duration::from_millis(50)).is_empty());
    }
}
