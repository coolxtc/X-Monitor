// per-app 网络流量：nettop -P -L 1 输出 CSV，解析 process.pid → 累计 bytes_in/out。
// 用 15 秒缓存降频（nettop 是子进程，~20ms），双采样算速率在 sampler 里做。

use std::collections::HashMap;
use std::process::Command;
use std::sync::{OnceLock, Mutex};
use std::time::Instant;

pub type NetBytes = HashMap<i32, (u64, u64)>; // pid → (bytes_in, bytes_out)

static CACHE: OnceLock<Mutex<(NetBytes, Instant)>> = OnceLock::new();

pub fn read() -> NetBytes {
    let cache = CACHE.get_or_init(|| {
        Mutex::new((HashMap::new(), Instant::now() - std::time::Duration::from_secs(16)))
    });
    {
        let c = cache.lock().unwrap();
        if c.1.elapsed() < std::time::Duration::from_secs(15) {
            return c.0.clone();
        }
    }
    let value = read_fresh();
    if let Ok(mut c) = cache.lock() {
        *c = (value.clone(), Instant::now());
    }
    value
}

fn read_fresh() -> NetBytes {
    let out = Command::new("/usr/bin/nettop")
        .args(["-P", "-t", "wifi", "-L", "1"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    let mut result = NetBytes::new();
    for line in out.lines().skip(1) {
        let cols: Vec<&str> = line.split(',').collect();
        if cols.len() < 6 {
            continue;
        }
        // 格式: time,process.pid,interface,state,bytes_in,bytes_out,...
        let name_pid = cols[1];
        let pid = match name_pid.rsplit('.').next().and_then(|s| s.parse::<i32>().ok()) {
            Some(p) => p,
            None => continue,
        };
        let bytes_in = cols[4].parse::<u64>().unwrap_or(0);
        let bytes_out = cols[5].parse::<u64>().unwrap_or(0);
        result.insert(pid, (bytes_in, bytes_out));
    }
    result
}
