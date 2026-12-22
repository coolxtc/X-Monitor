// 整机 CPU 使用率：口径参考 RunCat，基于 host_statistics(HOST_CPU_LOAD_INFO) 两次差分。
// 只读 host 统计，仅在采样主线程调用。

const HOST_CPU_LOAD_INFO: i32 = 3;
const HOST_CPU_LOAD_INFO_COUNT: u32 = 4; // user, system, idle, nice

#[link(name = "System")]
extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics(
        host_priv: u32,
        flavor: i32,
        host_info_out: *mut i32,
        host_info_out_cnt: *mut u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
struct HostCpuLoad {
    ticks: [u32; 4],
}

fn host_load() -> Option<HostCpuLoad> {
    let mut load = HostCpuLoad::default();
    let mut count = HOST_CPU_LOAD_INFO_COUNT;
    let kr = unsafe {
        host_statistics(
            mach_host_self(),
            HOST_CPU_LOAD_INFO,
            load.ticks.as_mut_ptr() as *mut i32,
            &mut count,
        )
    };
    if kr == 0 {
        Some(load)
    } else {
        None
    }
}

pub struct HostCpu {
    prev: HostCpuLoad,
}

impl HostCpu {
    pub fn new() -> Self {
        Self {
            prev: host_load().unwrap_or_default(),
        }
    }

    // 0.0..=99.9 的整机 CPU 使用率（0.1 精度），与 RunCat 相同口径
    pub fn usage(&mut self) -> f64 {
        let Some(cur) = host_load() else {
            return 0.0;
        };
        let usage = usage_from_ticks(self.prev.ticks, cur.ticks);
        self.prev = cur;
        usage
    }
}

// usage = (user + system) / (user + system + idle + nice)，nice 只进分母（同 RunCat）
pub fn usage_from_ticks(prev: [u32; 4], cur: [u32; 4]) -> f64 {
    let diff = |i: usize| cur[i].wrapping_sub(prev[i]) as f64;
    let user = diff(0);
    let system = diff(1);
    let idle = diff(2);
    let nice = diff(3);
    let total = user + system + idle + nice;
    if total <= 0.0 {
        return 0.0;
    }
    let value = 100.0 * (user + system) / total;
    (value.clamp(0.0, 99.9) * 10.0).round() / 10.0
}

// 呼吸周期（秒，亮→灭→亮算一轮）。整机 CPU 使用率在多核机器上日常只有 10%~40%，
// 若 5%~100% 线性映射，日常区间周期几乎不变、快慢难以分辨。改为在常用区间拉满：
//   ≤3%  → 3.0s（很慢的呼吸）
//   3%~35% → 线性加快到 1.0s（日常负载都能明显分辨）
//   35%~100% → 继续加快到 0.8s（重载急促）
pub const BREATH_PERIOD_SLOW: f64 = 3.0;
pub const BREATH_PERIOD_FAST: f64 = 1.0;
pub const BREATH_PERIOD_FULL: f64 = 0.8;
const BREATH_LIGHT_USAGE: f64 = 3.0;
const BREATH_MID_USAGE: f64 = 35.0;
// ● 最暗时的透明度（呼吸谷底）：不完全消失，保留一点存在感
pub const BREATH_MIN_ALPHA: f64 = 0.15;

pub fn breath_period(usage: f64) -> f64 {
    if usage <= BREATH_LIGHT_USAGE {
        return BREATH_PERIOD_SLOW;
    }
    if usage <= BREATH_MID_USAGE {
        let t = (usage - BREATH_LIGHT_USAGE) / (BREATH_MID_USAGE - BREATH_LIGHT_USAGE);
        return BREATH_PERIOD_SLOW - (BREATH_PERIOD_SLOW - BREATH_PERIOD_FAST) * t;
    }
    let t = ((usage - BREATH_MID_USAGE) / (100.0 - BREATH_MID_USAGE)).clamp(0.0, 1.0);
    BREATH_PERIOD_FAST - (BREATH_PERIOD_FAST - BREATH_PERIOD_FULL) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_ignores_nice_in_numerator_and_counts_it_in_total() {
        // user 10 + sys 10 + idle 70 + nice 10 = 100 → 20%
        assert_eq!(usage_from_ticks([0; 4], [10, 10, 70, 10]), 20.0);
        // nice 只进分母：全部 nice → 0%
        assert_eq!(usage_from_ticks([0; 4], [0, 0, 0, 50]), 0.0);
        // 满负载封顶 99.9
        assert_eq!(usage_from_ticks([0; 4], [100, 0, 0, 0]), 99.9);
        // 无 tick 变化 → 0
        assert_eq!(usage_from_ticks([5, 5, 5, 5], [5, 5, 5, 5]), 0.0);
    }

    #[test]
    fn usage_rounds_to_one_decimal_and_handles_wrap() {
        // 1/3 → 33.3%
        assert_eq!(usage_from_ticks([0; 4], [1, 0, 2, 0]), 33.3);
        // u32 回绕：prev=MAX-9, cur=10 → 差 20
        let prev = [u32::MAX - 9, 0, 0, 0];
        assert_eq!(usage_from_ticks(prev, [10, 0, 0, 0]), 99.9);
    }

    #[test]
    fn breath_period_shortens_with_load() {
        let near = |got: f64, want: f64| assert!((got - want).abs() < 1e-9, "got {}, want {}", got, want);
        near(breath_period(0.0), 3.0);
        near(breath_period(3.0), 3.0);
        // 日常区间拉满：20% → 约 2.02s，30% → 约 1.28s，35% → 1.0s
        near(breath_period(3.0 + 32.0 * 0.5), 2.0);
        assert!((breath_period(20.0) - 1.94).abs() < 0.05);
        assert!((breath_period(30.0) - 1.31).abs() < 0.05);
        near(breath_period(35.0), 1.0);
        // 重载继续加快到 0.8s
        near(breath_period(100.0), 0.8);
        // 超出范围夹紧
        near(breath_period(-10.0), 3.0);
        near(breath_period(250.0), 0.8);
        // 单调不增
        let mut last = breath_period(0.0);
        for i in 1..=100 {
            let cur = breath_period(i as f64);
            assert!(cur <= last);
            last = cur;
        }
    }

    #[test]
    fn host_cpu_returns_valid_range() {
        let mut hc = HostCpu::new();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let u = hc.usage();
        assert!((0.0..=99.9).contains(&u), "usage 越界: {}", u);
    }
}
