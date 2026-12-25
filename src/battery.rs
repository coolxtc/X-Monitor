// 电池状态：ioreg AppleSmartBattery。
// 仅菜单展开时由后台线程读取并每 30 秒刷新，主线程只读缓存；收起面板后后台线程阻塞等待，不 fork ioreg。
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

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
        let changed = match (active, ctrl.active) {
            (false, false) => false,
            (false, true) => {
                ctrl.active = false;
                true
            }
            (true, false) => {
                ctrl.active = true;
                ctrl.generation = ctrl.generation.wrapping_add(1);
                ctrl.no_battery = false;
                true
            }
            // 已处于激活态：只有上次探测无电池时才重新激活一次；
            // 无关设置变更重复调用不再递增 generation/fork ioreg
            (true, true) => {
                if ctrl.no_battery {
                    ctrl.no_battery = false;
                    ctrl.generation = ctrl.generation.wrapping_add(1);
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            cv.notify_all();
        }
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
        match read_fresh() {
            Some(info) => {
                *cache().lock().unwrap() = info;
                if !info.valid {
                    // 解析完成但无电池：仅当本轮激活仍有效时标记，避免吞掉期间的新激活请求；
                    // 随后回到 Condvar 等待下次激活/展开，避免台式机空转 fork
                    let mut ctrl = lock.lock().unwrap();
                    if ctrl.active && ctrl.generation == generation {
                        ctrl.no_battery = true;
                    }
                    continue;
                }
            }
            // ioreg 执行失败是瞬时错误，不能当作无电池永久停刷；短退避后重试
            None => {
                *cache().lock().unwrap() = BatteryInfo::default();
                wait_backoff(lock, cv, generation, RETRY_BACKOFF);
                continue;
            }
        }
        loop {
            let (ctrl, _) = cv
                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(30), |c| {
                    !c.should_wait() && c.generation == generation
                })
                .unwrap();
            let stop = ctrl.should_wait() || ctrl.generation != generation;
            // 必须显式释放 guard：fork ioreg 期间持锁会阻塞主线程的 set_active
            drop(ctrl);
            if stop {
                break;
            }
            match read_fresh() {
                Some(info) => {
                    *cache().lock().unwrap() = info;
                    if !info.valid {
                        let mut ctrl = lock.lock().unwrap();
                        if ctrl.active && ctrl.generation == generation {
                            ctrl.no_battery = true;
                        }
                        break;
                    }
                }
                None => {
                    *cache().lock().unwrap() = BatteryInfo::default();
                    if wait_backoff(lock, cv, generation, RETRY_BACKOFF) {
                        break;
                    }
                }
            }
        }
    }
}

// 短退避等待，期间若激活状态/代号改变则立即返回 true（需回到外层重新同步）；
// 超时且状态未变返回 false（可重试）
fn wait_backoff(
    lock: &'static Mutex<Control>,
    cv: &'static Condvar,
    generation: u64,
    backoff: Duration,
) -> bool {
    let (ctrl, _) = cv
        .wait_timeout_while(lock.lock().unwrap(), backoff, |c| {
            !c.should_wait() && c.generation == generation
        })
        .unwrap();
    ctrl.should_wait() || ctrl.generation != generation
}

const IOREG_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_BACKOFF: Duration = Duration::from_secs(5);

// None = ioreg 执行失败（spawn/超时/读 stdout），Some(valid=false) = 正常执行但无电池
fn read_fresh() -> Option<BatteryInfo> {
    let mut child = match Command::new("/usr/sbin/ioreg")
        .args(["-r", "-c", "AppleSmartBattery"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return None,
    };
    let deadline = Instant::now() + IOREG_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        if stdout.read_to_string(&mut out).is_err() {
            return None;
        }
    }
    Some(parse_ioreg(&out))
}

fn field_u64(block: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{}\" = ", key);
    let rest = block.find(&needle).map(|i| &block[i + needle.len()..])?;
    let s = rest.trim_start();
    let end = s.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok()
}

// 按 `+-o AppleSmartBattery` 切分 ioreg 对象块，避免多电池实例时跨对象混拼字段；
// 无对象头（单测夹具）时返回空列表，由调用方把整段视作单块
fn battery_blocks(out: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut pos = 0usize;
    let mut start: Option<usize> = None;
    for part in out.split_inclusive('\n') {
        let trimmed = part.trim_start();
        if let Some(header) = trimmed.strip_prefix("+-o ") {
            if let Some(s) = start.take() {
                blocks.push(&out[s..pos]);
            }
            let is_battery = header
                .trim_start()
                .strip_prefix("AppleSmartBattery")
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace));
            if is_battery {
                start = Some(pos);
            }
        }
        pos += part.len();
    }
    if let Some(s) = start {
        blocks.push(&out[s..]);
    }
    blocks
}

// 块选择优先级：有有效字段 > BatteryInstalled = Yes > 字段更完整
fn battery_block_score(block: &str) -> (bool, bool, usize) {
    const NUMERIC_KEYS: [&str; 6] = [
        "CurrentCapacity",
        "MaxCapacity",
        "DesignCapacity",
        "AppleRawMaxCapacity",
        "CycleCount",
        "Temperature",
    ];
    let mut fields = NUMERIC_KEYS
        .iter()
        .filter(|k| field_u64(block, k).is_some())
        .count();
    if block.contains("\"ExternalConnected\" = ") {
        fields += 1;
    }
    (
        fields > 0,
        block.contains("\"BatteryInstalled\" = Yes"),
        fields,
    )
}

// 从 ioreg 文本解析电池字段（单独拆出便于单测）
fn parse_ioreg(out: &str) -> BatteryInfo {
    let blocks = battery_blocks(out);
    if blocks.is_empty() {
        return parse_battery_block(out);
    }
    blocks
        .into_iter()
        .max_by_key(|block| battery_block_score(block))
        .map(parse_battery_block)
        .unwrap_or_default()
}

fn parse_battery_block(out: &str) -> BatteryInfo {
    let current = field_u64(out, "CurrentCapacity").unwrap_or(0);
    let max = field_u64(out, "MaxCapacity").unwrap_or(0);
    let design = field_u64(out, "DesignCapacity").unwrap_or(0);
    let percent = current
        .saturating_mul(100)
        .checked_div(max)
        .unwrap_or(0)
        .min(100) as u32;
    // Apple Silicon 上 MaxCapacity 已是 0–100 的百分比（DesignCapacity 仍是 mAh），
    // 需改用 AppleRawMaxCapacity / DesignCapacity 计算最大容量；x86 沿用原公式
    let raw = field_u64(out, "AppleRawMaxCapacity").unwrap_or(0);
    let max_capacity = (if max <= 100 && raw > 0 && design > 0 {
        raw.saturating_mul(100) / design
    } else {
        max.saturating_mul(100).checked_div(design).unwrap_or(100)
    })
    .min(100) as u32;
    let cycles = field_u64(out, "CycleCount")
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    // Temperature 单位是 1/100 °C；外部输出夹到 0..=200°C，避免异常值直接进菜单
    let temp = field_u64(out, "Temperature").unwrap_or(0).min(20_000) as f64 / 100.0;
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

    #[test]
    fn parse_ioreg_picks_installed_battery_block_without_mixing() {
        let out = "\
+-o AppleSmartBattery  <class AppleSmartBattery, id 0x1>
  | {
  |   \"BatteryInstalled\" = No
  |   \"MaxCapacity\" = 0
  |   \"CurrentCapacity\" = 0
  |   \"DesignCapacity\" = 5000
  |   \"CycleCount\" = 999
  |   \"Temperature\" = 2000
  |   \"ExternalConnected\" = Yes
  | }
+-o AppleSmartBattery  <class AppleSmartBattery, id 0x2>
  | {
  |   \"BatteryInstalled\" = Yes
  |   \"MaxCapacity\" = 2810
  |   \"CurrentCapacity\" = 1405
  |   \"DesignCapacity\" = 5088
  |   \"CycleCount\" = 780
  |   \"Temperature\" = 3100
  |   \"ExternalConnected\" = No
  | }
";
        let info = parse_ioreg(out);
        assert!(info.valid);
        assert_eq!(info.percent, 50);
        assert_eq!(info.cycles, 780);
        assert_eq!(info.temp_c, 31.0);
        assert!(!info.external);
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
          \"CycleCount\" = 9999999999
          \"Temperature\" = 999999
";
        let info = parse_ioreg(sample);
        assert_eq!(info.percent, 100);
        assert_eq!(info.max_capacity, 100);
        assert_eq!(info.cycles, u32::MAX);
        assert_eq!(info.temp_c, 200.0);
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
