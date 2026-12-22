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

// 呼吸周期（秒，亮→灭→亮算一轮）。遵循 RunCat 的思路：速度（频率）线性于整机 CPU
// 使用率，而不是周期线性（周期线性会让日常区间变化被摊平，重载区段再叠加分段拐点）。
// RunCat 是帧率动画：帧间隔 = 0.2 / clamp(usage/5, 1, 20)。这里换成呼吸：
//   period = 1 / (f_slow + (f_fast - f_slow) * usage/100)
//   0%   → 3.0s（很慢的呼吸）
//   10%  → 2.35s
//   40%  → 1.43s
//   100% → 0.8s
// 全程单公式、导数连续，没有 35% 这类分段拐点。
pub const BREATH_PERIOD_SLOW: f64 = 3.0;
pub const BREATH_PERIOD_FULL: f64 = 0.8;
// ● 最暗时的透明度（呼吸谷底）：不完全消失，保留一点存在感
pub const BREATH_MIN_ALPHA: f64 = 0.15;

pub fn breath_period(usage: f64) -> f64 {
    let u = (usage / 100.0).clamp(0.0, 1.0);
    let f_slow = 1.0 / BREATH_PERIOD_SLOW;
    let f_fast = 1.0 / BREATH_PERIOD_FULL;
    1.0 / (f_slow + (f_fast - f_slow) * u)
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
        near(breath_period(3.0), 3.0 / (1.0 + 2.75 * 0.03));
        // 频率线性：50% 恰好是 3.0/0.8 两端频率的中点
        near(breath_period(50.0), 2.0 / (1.0 / 3.0 + 1.0 / 0.8));
        near(breath_period(10.0), 1.0 / (1.0 / 3.0 + (1.0 / 0.8 - 1.0 / 3.0) * 0.1));
        assert!((breath_period(20.0) - 1.9355).abs() < 0.01);
        assert!((breath_period(40.0) - 1.4286).abs() < 0.01);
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
        // 速度（频率）线性于负载：等间隔 usage 的频率增量恒定，无分段拐点
        let freq = |u: f64| 1.0 / breath_period(u);
        let step = freq(5.0) - freq(0.0);
        for u in (5..100).step_by(5) {
            let cur = freq((u + 5) as f64) - freq(u as f64);
            assert!((cur - step).abs() < 1e-9, "frequency step at {}: {} vs {}", u, cur, step);
        }
        // 二阶差分（斜率变化量）在 30% 附近平滑，分段方案会在这里突变十倍
        let slope_a = breath_period(31.0) - breath_period(30.0);
        let slope_b = breath_period(32.0) - breath_period(31.0);
        assert!(slope_a < 0.0 && (slope_b / slope_a - 1.0).abs() < 0.15);
    }

    #[test]
    fn host_cpu_returns_valid_range() {
        let mut hc = HostCpu::new();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let u = hc.usage();
        assert!((0.0..=99.9).contains(&u), "usage 越界: {}", u);
    }
}
