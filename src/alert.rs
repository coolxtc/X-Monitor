// 高负载通知状态机（纯逻辑，无系统依赖，便于单测）。
// 规则：CPU 与内存各自维护「连续超限计数」与「上次通知时间」；
// 连续 cfg.streak 个采样点超限且该类型冷却已过才通知，CPU 带迟滞（默认 80~90 之间保持计数）。
// 每轮采样最多返回一个通知类型（CPU 优先），内存满足状态保留到下一轮再触发。

use std::time::{Duration, Instant};

pub const CPU_THRESHOLD: f64 = 90.0; // 进入高负载阈值（%）
pub const CPU_EXIT_THRESHOLD: f64 = 80.0; // 低于该值清零连续计数（迟滞下限）
pub const MEM_ALERT_STATE: u64 = 2; // 内核压力档位 >=2（警告/紧张）触发
pub const STREAK: u32 = 3; // 连续 3 个采样点超限才通知
pub const COOLDOWN: Duration = Duration::from_secs(30 * 60); // 同类通知冷却 30 分钟

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Cpu,
    Memory,
}

// 可配置的高负载通知参数（默认值与现有常量一致）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlertConfig {
    pub cpu_threshold: f64,
    pub cpu_exit_threshold: f64,
    pub streak: u32,
    pub cooldown: Duration,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            cpu_threshold: CPU_THRESHOLD,
            cpu_exit_threshold: CPU_EXIT_THRESHOLD,
            streak: STREAK,
            cooldown: COOLDOWN,
        }
    }
}

// 单个告警通道的连续计数与冷却状态
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    count: u32,
    last: Option<Instant>,
}

impl Channel {
    // 冷却已过：从未通知过，或距上次通知已满 cooldown
    fn ready(&self, now: Instant, cooldown: Duration) -> bool {
        match self.last {
            Some(t) => now.saturating_duration_since(t) >= cooldown,
            None => true,
        }
    }

    // 连续计数只增到 streak（饱和），长时间高负载也不会溢出
    fn bump(&mut self, streak: u32) {
        if self.count < streak {
            self.count += 1;
        }
    }

    fn clear(&mut self) {
        self.count = 0;
    }

    // 触发通知：计数清零并记录本次通知时间（作为冷却起点）
    fn fire(&mut self, now: Instant) {
        self.count = 0;
        self.last = Some(now);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AlertState {
    cpu: Channel,
    mem: Channel,
}

impl AlertState {
    pub fn new() -> Self {
        Self::default()
    }

    // 清空所有计数与冷却时间（关闭通知时调用）
    pub fn reset(&mut self) {
        self.cpu = Channel::default();
        self.mem = Channel::default();
    }

    // 默认配置的测试兼容包装（生产统一走 observe_with）
    #[cfg(test)]
    pub fn observe(
        &mut self,
        sys_cpu: f64,
        mem_pressure_state: u64,
        now: Instant,
    ) -> Option<AlertKind> {
        self.observe_with(sys_cpu, mem_pressure_state, now, AlertConfig::default())
    }

    // 使用自定义阈值/连续次数/冷却的采样判定；默认配置与 observe 完全一致
    pub fn observe_with(
        &mut self,
        sys_cpu: f64,
        mem_pressure_state: u64,
        now: Instant,
        cfg: AlertConfig,
    ) -> Option<AlertKind> {
        // 1. 先更新两条通道的连续计数：>= 触发阈值 +1；低于退出阈值清零；
        //    CPU 处于 [cpu_exit_threshold, cpu_threshold) 时保持当前计数（迟滞）
        let cpu = &mut self.cpu;
        if sys_cpu >= cfg.cpu_threshold {
            cpu.bump(cfg.streak);
        } else if sys_cpu < cfg.cpu_exit_threshold {
            cpu.clear();
        }
        let mem = &mut self.mem;
        if mem_pressure_state >= MEM_ALERT_STATE {
            mem.bump(cfg.streak);
        } else {
            mem.clear();
        }

        // 2. 判定：只有真正返回时才清零计数并记录时间，
        //    被 CPU 抢先的内存通道保留满计数到下一轮
        if cpu.count >= cfg.streak && cpu.ready(now, cfg.cooldown) {
            cpu.fire(now);
            return Some(AlertKind::Cpu);
        }
        if mem.count >= cfg.streak && mem.ready(now, cfg.cooldown) {
            mem.fire(now);
            return Some(AlertKind::Memory);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_triggers_on_third_consecutive_point() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        // 连续 2 次不触发，第 3 次触发
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(95.0, 0, at(2)), Some(AlertKind::Cpu));
    }

    #[test]
    fn thresholds_are_inclusive_at_top_and_exclusive_at_bottom() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        // 恰好 90.0 算超限
        let mut st = AlertState::new();
        assert_eq!(st.observe(CPU_THRESHOLD, 0, at(0)), None);
        assert_eq!(st.observe(CPU_THRESHOLD, 0, at(1)), None);
        assert_eq!(st.observe(CPU_THRESHOLD, 0, at(2)), Some(AlertKind::Cpu));

        // 恰好 80.0 不清零（仍保持计数），79.99 才清零
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(80.0, 0, at(2)), None);
        assert_eq!(st.observe(95.0, 0, at(3)), Some(AlertKind::Cpu));

        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(79.99, 0, at(2)), None);
        assert_eq!(st.observe(95.0, 0, at(3)), None);
        assert_eq!(st.observe(95.0, 0, at(4)), None);
        assert_eq!(st.observe(95.0, 0, at(5)), Some(AlertKind::Cpu));
    }

    #[test]
    fn cooldown_blocks_then_allows_again() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(95.0, 0, at(2)), Some(AlertKind::Cpu));

        // 冷却期内再次连续 3 次超限：不触发，计数饱和停在 STREAK
        let inside = 2 + 29 * 60;
        assert_eq!(st.observe(95.0, 0, at(inside)), None);
        assert_eq!(st.observe(95.0, 0, at(inside + 1)), None);
        assert_eq!(st.observe(95.0, 0, at(inside + 2)), None);

        // 恰好满 30 分钟：计数已满，直接触发并重新开始冷却
        assert_eq!(st.observe(95.0, 0, at(2 + 30 * 60)), Some(AlertKind::Cpu));
        // 新冷却期内（再过 29 分钟）不应触发
        assert_eq!(st.observe(95.0, 0, at(2 + 60 * 60 - 60)), None);
    }

    #[test]
    fn cpu_hysteresis_keeps_streak_between_thresholds() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(92.0, 0, at(1)), None);
        // 85 处于 [80, 90)：不清零也不自增，计数保持 2
        assert_eq!(st.observe(85.0, 0, at(2)), None);
        assert_eq!(st.observe(85.0, 0, at(3)), None);
        assert_eq!(st.observe(95.0, 0, at(4)), Some(AlertKind::Cpu));
    }

    #[test]
    fn cpu_below_exit_threshold_resets_streak() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(79.0, 0, at(2)), None); // 低于 80：清零
        assert_eq!(st.observe(95.0, 0, at(3)), None); // 重新从 1 开始计数
        assert_eq!(st.observe(95.0, 0, at(4)), None);
        assert_eq!(st.observe(95.0, 0, at(5)), Some(AlertKind::Cpu));
    }

    #[test]
    fn memory_warning_and_critical_trigger() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        // 警告档位 2 连续 3 次触发
        let mut st = AlertState::new();
        assert_eq!(st.observe(10.0, 1, at(0)), None);
        assert_eq!(st.observe(10.0, 2, at(1)), None);
        assert_eq!(st.observe(10.0, 2, at(2)), None);
        assert_eq!(st.observe(10.0, 2, at(3)), Some(AlertKind::Memory));

        // 紧张档位 3 连续 3 次触发
        let mut st = AlertState::new();
        assert_eq!(st.observe(10.0, 3, at(0)), None);
        assert_eq!(st.observe(10.0, 3, at(1)), None);
        assert_eq!(st.observe(10.0, 3, at(2)), Some(AlertKind::Memory));
    }

    #[test]
    fn memory_normal_resets_streak() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(10.0, 3, at(0)), None);
        assert_eq!(st.observe(10.0, 3, at(1)), None);
        assert_eq!(st.observe(10.0, 1, at(2)), None); // 恢复正常：清零
        assert_eq!(st.observe(10.0, 0, at(3)), None); // 更低档位同样清零
        assert_eq!(st.observe(10.0, 2, at(4)), None);
        assert_eq!(st.observe(10.0, 2, at(5)), None);
        assert_eq!(st.observe(10.0, 2, at(6)), Some(AlertKind::Memory));
    }

    #[test]
    fn cpu_wins_when_both_ready_same_round() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 3, at(0)), None);
        assert_eq!(st.observe(95.0, 3, at(1)), None);
        // 两者同轮达到 STREAK：先返回 CPU
        assert_eq!(st.observe(95.0, 3, at(2)), Some(AlertKind::Cpu));
        // 内存满足状态保留，下一轮触发
        assert_eq!(st.observe(95.0, 3, at(3)), Some(AlertKind::Memory));
        // 两者都进了冷却：不再触发
        assert_eq!(st.observe(95.0, 3, at(4)), None);
    }

    #[test]
    fn cooldowns_are_independent_per_kind() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(95.0, 0, at(2)), Some(AlertKind::Cpu));
        // CPU 刚通知 1 秒后：内存冷却从未开始，连续 3 次超限仍可正常触发
        assert_eq!(st.observe(10.0, 3, at(3)), None);
        assert_eq!(st.observe(10.0, 3, at(4)), None);
        assert_eq!(st.observe(10.0, 3, at(5)), Some(AlertKind::Memory));
    }

    #[test]
    fn reset_clears_counts_and_cooldown() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(st.observe(95.0, 0, at(0)), None);
        assert_eq!(st.observe(95.0, 0, at(1)), None);
        assert_eq!(st.observe(95.0, 0, at(2)), Some(AlertKind::Cpu));

        st.reset();
        // 冷却被清除：紧接着重新从 0 计数，3 次后即可再次触发
        assert_eq!(st.observe(95.0, 0, at(3)), None);
        assert_eq!(st.observe(95.0, 0, at(4)), None);
        assert_eq!(st.observe(95.0, 0, at(5)), Some(AlertKind::Cpu));

        // 中途计数（未达 STREAK）同样被 reset 清掉
        st.reset();
        assert_eq!(st.observe(10.0, 3, at(6)), None);
        assert_eq!(st.observe(10.0, 3, at(7)), None);
        st.reset();
        assert_eq!(st.observe(10.0, 3, at(8)), None);
        assert_eq!(st.observe(10.0, 3, at(9)), None);
        assert_eq!(st.observe(10.0, 3, at(10)), Some(AlertKind::Memory));
    }

    #[test]
    fn default_starts_from_clean_state() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut a = AlertState::new();
        let mut b = AlertState::default();
        for i in 0..3 {
            assert_eq!(
                a.observe(95.0, 3, at(i)),
                b.observe(95.0, 3, at(i)),
                "new 与 default 行为应一致"
            );
        }
    }

    #[test]
    fn default_config_matches_existing_constants() {
        let cfg = AlertConfig::default();
        assert_eq!(cfg.cpu_threshold, CPU_THRESHOLD);
        assert_eq!(cfg.cpu_exit_threshold, CPU_EXIT_THRESHOLD);
        assert_eq!(cfg.streak, STREAK);
        assert_eq!(cfg.cooldown, COOLDOWN);
    }

    #[test]
    fn custom_cpu_threshold_and_hysteresis() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let cfg = AlertConfig {
            cpu_threshold: 70.0,
            cpu_exit_threshold: 60.0,
            ..AlertConfig::default()
        };
        let mut st = AlertState::new();
        assert_eq!(st.observe_with(75.0, 0, at(0), cfg), None);
        // 65 处于 [60, 70)：保持计数 1
        assert_eq!(st.observe_with(65.0, 0, at(1), cfg), None);
        // 低于 60：清零
        assert_eq!(st.observe_with(59.9, 0, at(2), cfg), None);
        assert_eq!(st.observe_with(70.0, 0, at(3), cfg), None); // 恰好 70 算超限
        assert_eq!(st.observe_with(75.0, 0, at(4), cfg), None);
        assert_eq!(st.observe_with(60.0, 0, at(5), cfg), None); // 恰好 60 保持计数
        assert_eq!(st.observe_with(75.0, 0, at(6), cfg), Some(AlertKind::Cpu));
    }

    #[test]
    fn custom_streak_one_and_five() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let one = AlertConfig {
            streak: 1,
            ..AlertConfig::default()
        };
        let mut st = AlertState::new();
        assert_eq!(st.observe_with(95.0, 0, at(0), one), Some(AlertKind::Cpu));
        assert_eq!(
            st.observe_with(10.0, 2, at(1), one),
            Some(AlertKind::Memory)
        );

        let five = AlertConfig {
            streak: 5,
            ..AlertConfig::default()
        };
        let mut st = AlertState::new();
        for i in 0..4 {
            assert_eq!(st.observe_with(95.0, 3, at(i), five), None);
        }
        assert_eq!(st.observe_with(95.0, 3, at(4), five), Some(AlertKind::Cpu));
        assert_eq!(
            st.observe_with(10.0, 3, at(5), five),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn custom_cooldown() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let cfg = AlertConfig {
            streak: 1,
            cooldown: Duration::from_secs(10),
            ..AlertConfig::default()
        };
        let mut st = AlertState::new();
        assert_eq!(st.observe_with(95.0, 0, at(0), cfg), Some(AlertKind::Cpu));
        assert_eq!(st.observe_with(95.0, 0, at(9), cfg), None);
        assert_eq!(st.observe_with(95.0, 0, at(10), cfg), Some(AlertKind::Cpu));
        // 内存通道独立冷却
        assert_eq!(
            st.observe_with(10.0, 2, at(11), cfg),
            Some(AlertKind::Memory)
        );
        assert_eq!(st.observe_with(10.0, 2, at(20), cfg), None);
        assert_eq!(
            st.observe_with(10.0, 2, at(21), cfg),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn observe_matches_observe_with_default() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut a = AlertState::new();
        let mut b = AlertState::new();
        let samples = [
            (95.0, 3),
            (85.0, 3),
            (95.0, 1),
            (95.0, 3),
            (95.0, 3),
            (10.0, 3),
            (10.0, 3),
            (10.0, 3),
            (95.0, 3),
            (95.0, 3),
            (95.0, 3),
            (95.0, 3),
        ];
        for (i, &(cpu, mem)) in samples.iter().enumerate() {
            let t = if i < 8 {
                at(i as u64)
            } else {
                at(2 + 30 * 60 + (i as u64 - 8))
            };
            assert_eq!(
                a.observe(cpu, mem, t),
                b.observe_with(cpu, mem, t, AlertConfig::default()),
                "默认配置下两种入口行为应一致（第 {} 轮）",
                i
            );
        }
    }
}
