// 电池状态：ioreg AppleSmartBattery，30 秒缓存（每 30s 一次 ~15ms 子进程）
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Default, Clone, Copy)]
pub struct BatteryInfo {
    pub percent: u32,          // 当前电量百分比
    pub source: &'static str,  // 电源：电池 / 电源适配器
    pub max_capacity: u32,     // 最大容量百分比 (CurrentCapacity/DesignCapacity)
    pub cycles: u32,           // 循环次数
    pub temp_c: f64,           // 温度 Celsius
    pub valid: bool,
}

struct Cache {
    info: BatteryInfo,
    at: Instant,
}
static CACHE: OnceLock<std::sync::Mutex<Cache>> = OnceLock::new();

pub fn read() -> BatteryInfo {
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Cache {
        info: BatteryInfo::default(),
        at: Instant::now() - std::time::Duration::from_secs(60),
    }));
    let mut c = cache.lock().unwrap();
    if c.at.elapsed() < std::time::Duration::from_secs(30) {
        return c.info;
    }
    let info = read_fresh();
    c.info = info;
    c.at = Instant::now();
    info
}

fn read_fresh() -> BatteryInfo {
    let out = match std::process::Command::new("/usr/sbin/ioreg")
        .args(["-r", "-c", "AppleSmartBattery"])
        .output()
    {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => return BatteryInfo::default(),
    };
    let get = |key: &str| -> Option<u64> {
        let needle = format!("\"{}\" = ", key);
        let rest = out.find(&needle).map(|i| &out[i + needle.len()..])?;
        let s = rest.trim_start();
        let end = s.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(s.len());
        s[..end].parse().ok()
    };
    let current = get("CurrentCapacity").unwrap_or(0);
    let max = get("MaxCapacity").unwrap_or(0);
    let design = get("DesignCapacity").unwrap_or(0);
    let percent = if max > 0 { (current * 100 / max) as u32 } else { 0 };
    let max_capacity = if design > 0 { (max * 100 / design) as u32 } else { 100 };
    let cycles = get("CycleCount").unwrap_or(0) as u32;
    // Temperature 单位是 1/100 °C
    let temp = get("Temperature").unwrap_or(0) as f64 / 100.0;
    let external = out.contains("\"ExternalConnected\" = Yes");
    let source = if external { "电源适配器" } else { "电池" };
    BatteryInfo {
        percent,
        source,
        max_capacity,
        cycles,
        temp_c: temp,
        valid: max > 0,
    }
}

impl BatteryInfo {
    pub fn render_lines(&self) -> Vec<String> {
        if !self.valid {
            return vec!["电池: 不可用".to_string()];
        }
        // 三栏布局（与内存看板同 tabStops）：左=电池/最大容量，中=电源/循环次数，右=温度
        vec![
            format!("电池: {}%\t电源: {}", self.percent, self.source),
            format!("最大容量: {}%\t循环次数: {}\t温度: {:.1}°C",
                self.max_capacity, self.cycles, self.temp_c),
        ]
    }
}
