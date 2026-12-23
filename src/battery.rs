// 电池状态：ioreg AppleSmartBattery。
// 仅菜单展开时由后台线程读取并每 30 秒刷新，主线程只读缓存；收起面板后后台线程阻塞等待，不 fork ioreg。
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default, Clone, Copy)]
pub struct BatteryInfo {
    pub percent: u32,      // 当前电量百分比
    pub external: bool,    // 是否外接电源（文案由 i18n 决定）
    pub max_capacity: u32, // 最大容量百分比 (CurrentCapacity/DesignCapacity)
    pub cycles: u32,       // 循环次数
    pub temp_c: f64,       // 温度 Celsius
    pub valid: bool,
}

#[derive(Default)]
struct Control {
    active: bool,
    generation: u64,  // 每次 set_active(true) 递增，唤醒后台线程立即刷新一次
    no_battery: bool, // 探测无电池：回到 Condvar 等待下次激活/展开，避免空转
}

impl Control {
    fn should_wait(&self) -> bool {
        !self.active || self.no_battery
    }
}

static CACHE: OnceLock<Mutex<BatteryInfo>> = OnceLock::new();
static ACTIVE: OnceLock<(Mutex<Control>, Condvar)> = OnceLock::new();
static REFRESHER_STARTED: OnceLock<()> = OnceLock::new();

fn active_signal() -> &'static (Mutex<Control>, Condvar) {
    ACTIVE.get_or_init(|| (Mutex::new(Control::default()), Condvar::new()))
}

fn cache() -> &'static Mutex<BatteryInfo> {
    CACHE.get_or_init(|| Mutex::new(BatteryInfo::default()))
}

pub fn read() -> BatteryInfo {
    *cache().lock().unwrap()
}

// 菜单展开/收起或设置切换时调用：只更新激活状态并唤醒后台线程立即刷新，主线程不 fork ioreg；
// 首次激活时启动后台线程（沿用项目既有的缓存 + 后台线程模式）
pub fn set_active(active: bool) {
    let (lock, cv) = active_signal();
    {
        let mut ctrl = lock.lock().unwrap();
        ctrl.active = active;
        if active {
            ctrl.generation = ctrl.generation.wrapping_add(1);
            ctrl.no_battery = false;
        }
        cv.notify_all();
    }
    if active {
        REFRESHER_STARTED.get_or_init(|| {
            std::thread::spawn(refresher_loop);
        });
    }
}

fn refresher_loop() {
    let (lock, cv) = active_signal();
    loop {
        let generation = {
            let mut ctrl = lock.lock().unwrap();
            while ctrl.should_wait() {
                ctrl = cv.wait(ctrl).unwrap();
            }
            ctrl.generation
        };
        let info = read_fresh();
        *cache().lock().unwrap() = info;
        if !info.valid {
            // 无电池：标记并回到 Condvar 等待下次激活/展开，避免台式机空转 fork
            let mut ctrl = lock.lock().unwrap();
            ctrl.no_battery = true;
            continue;
        }
        loop {
            let (ctrl, _) = cv
                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(30), |c| {
                    !c.should_wait() && c.generation == generation
                })
                .unwrap();
            if ctrl.should_wait() || ctrl.generation != generation {
                break;
            }
            let info = read_fresh();
            *cache().lock().unwrap() = info;
            if !info.valid {
                let mut ctrl = lock.lock().unwrap();
                ctrl.no_battery = true;
                break;
            }
        }
    }
}

fn read_fresh() -> BatteryInfo {
    let out = match std::process::Command::new("/usr/sbin/ioreg")
        .args(["-r", "-c", "AppleSmartBattery"])
        .output()
    {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => return BatteryInfo::default(),
    };
    parse_ioreg(&out)
}

// 从 ioreg 文本解析电池字段（单独拆出便于单测）
fn parse_ioreg(out: &str) -> BatteryInfo {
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
    let percent = current
        .saturating_mul(100)
        .checked_div(max)
        .unwrap_or(0)
        .min(100) as u32;
    // Apple Silicon 上 MaxCapacity 已是 0–100 的百分比（DesignCapacity 仍是 mAh），
    // 需改用 AppleRawMaxCapacity / DesignCapacity 计算最大容量；x86 沿用原公式
    let raw = get("AppleRawMaxCapacity").unwrap_or(0);
    let max_capacity = (if max <= 100 && raw > 0 && design > 0 {
        raw.saturating_mul(100) / design
    } else {
        max.saturating_mul(100).checked_div(design).unwrap_or(100)
    })
    .min(100) as u32;
    let cycles = get("CycleCount").unwrap_or(0) as u32;
    // Temperature 单位是 1/100 °C
    let temp = get("Temperature").unwrap_or(0) as f64 / 100.0;
    let external = out.contains("\"ExternalConnected\" = Yes");
    BatteryInfo {
        percent,
        external,
        max_capacity,
        cycles,
        temp_c: temp,
        valid: max > 0,
    }
}

impl BatteryInfo {
    // 固定输出 2 行（无效时输出占位行），保证菜单项数量恒定
    pub fn render_lines(&self, lang: crate::i18n::Lang) -> Vec<String> {
        use crate::i18n::{tr, Msg};
        if !self.valid {
            return vec![
                format!(
                    "{}: {}",
                    tr(lang, Msg::Battery),
                    tr(lang, Msg::NotAvailable)
                ),
                format!(
                    "{}: -\t{}: -\t{}: -",
                    tr(lang, Msg::MaxCapacity),
                    tr(lang, Msg::CycleCount),
                    tr(lang, Msg::Temperature)
                ),
            ];
        }
        let source = if self.external {
            tr(lang, Msg::PowerAdapter)
        } else {
            tr(lang, Msg::Battery)
        };
        // 三栏布局（与内存看板同 tabStops）：左=电池/最大容量，中=电源/循环次数，右=温度
        vec![
            format!(
                "{}: {}%\t{}: {}",
                tr(lang, Msg::Battery),
                self.percent,
                tr(lang, Msg::PowerSource),
                source
            ),
            format!(
                "{}: {}%\t{}: {}\t{}: {:.1}°C",
                tr(lang, Msg::MaxCapacity),
                self.max_capacity,
                tr(lang, Msg::CycleCount),
                self.cycles,
                tr(lang, Msg::Temperature),
                self.temp_c
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IOREG_SAMPLE: &str = "\
      \"MaxCapacity\" = 2810
      \"CurrentCapacity\" = 2810
      \"DesignCapacity\" = 5088
      \"CycleCount\" = 780
      \"Temperature\" = 3100
      \"ExternalConnected\" = Yes
";

    #[test]
    fn parse_ioreg_reads_fields() {
        let info = parse_ioreg(IOREG_SAMPLE);
        assert!(info.valid);
        assert_eq!(info.percent, 100);
        assert_eq!(info.max_capacity, 55); // 2810 * 100 / 5088
        assert_eq!(info.cycles, 780);
        assert_eq!(info.temp_c, 31.0);
        assert!(info.external);
    }

    // Apple Silicon 形态：MaxCapacity/CurrentCapacity 是百分比，DesignCapacity 是 mAh
    const IOREG_APPLE_SILICON_SAMPLE: &str = "\
      \"MaxCapacity\" = 100
      \"CurrentCapacity\" = 87
      \"AppleRawMaxCapacity\" = 4380
      \"DesignCapacity\" = 4380
      \"CycleCount\" = 12
      \"Temperature\" = 3050
";

    #[test]
    fn parse_ioreg_apple_silicon_max_capacity_uses_raw_capacity() {
        let info = parse_ioreg(IOREG_APPLE_SILICON_SAMPLE);
        assert!(info.valid);
        assert_eq!(info.percent, 87); // 百分比口径：current * 100 / max
        assert_eq!(info.max_capacity, 100); // AppleRawMaxCapacity * 100 / DesignCapacity
        assert_eq!(info.cycles, 12);
        assert_eq!(info.temp_c, 30.5);

        // 容量衰减时按 raw / design 计算（3900 / 4380 ≈ 89%）
        let aged = IOREG_APPLE_SILICON_SAMPLE.replace(
            "\"AppleRawMaxCapacity\" = 4380",
            "\"AppleRawMaxCapacity\" = 3900",
        );
        assert_eq!(parse_ioreg(&aged).max_capacity, 89);
    }

    #[test]
    fn parse_ioreg_clamps_abnormal_percentages() {
        let sample = "\
          \"MaxCapacity\" = 100
          \"CurrentCapacity\" = 500
          \"AppleRawMaxCapacity\" = 99999
          \"DesignCapacity\" = 1000
";
        let info = parse_ioreg(sample);
        assert_eq!(info.percent, 100);
        assert_eq!(info.max_capacity, 100);
    }

    #[test]
    fn parse_ioreg_on_battery_is_invalid_without_keys() {
        let info = parse_ioreg("no battery keys here");
        assert!(!info.valid);
        assert_eq!(info.percent, 0);
    }

    #[test]
    fn control_waits_until_reactivated_after_no_battery() {
        let mut ctrl = Control {
            active: true,
            generation: 1,
            no_battery: false,
        };
        assert!(!ctrl.should_wait());
        ctrl.no_battery = true;
        assert!(ctrl.should_wait());
        // 重新激活（菜单再次展开）才清除 no_battery，回到等待永不触发空转
        ctrl.active = false;
        ctrl.active = true;
        ctrl.generation += 1;
        ctrl.no_battery = false;
        assert!(!ctrl.should_wait());
    }

    #[test]
    fn read_when_inactive_is_default_without_forking_ioreg() {
        assert!(!read().valid);
    }

    #[test]
    fn invalid_battery_still_renders_two_lines() {
        use crate::i18n::Lang;
        let info = BatteryInfo::default();
        assert!(!info.valid);
        assert_eq!(info.render_lines(Lang::Zh).len(), 2);
        assert!(info.render_lines(Lang::En)[0].starts_with("Battery: N/A"));
    }

    #[test]
    fn valid_battery_renders_two_lines() {
        use crate::i18n::Lang;
        let info = BatteryInfo {
            percent: 88,
            external: false,
            max_capacity: 90,
            cycles: 12,
            temp_c: 30.5,
            valid: true,
        };
        let lines = info.render_lines(Lang::Zh);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("电池: 88%"));
        assert!(lines[0].contains("电源: 电池"));
        assert!(lines[1].contains("循环次数: 12"));
        let en = info.render_lines(Lang::En);
        assert!(en[0].starts_with("Battery: 88%"));
        assert!(en[0].contains("Power Source: Battery"));
        assert!(en[1].contains("Cycle Count: 12"));
    }
}
