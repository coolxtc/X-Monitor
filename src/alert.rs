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

    // 改配时只清零 CPU 连续计数，保留 last 冷却起点，避免改配绕过冷却。
    // CPU 在 [cpu_exit_threshold, cpu_threshold) 迟滞区不清零，若降低 streak
    // 或 cpu_threshold，旧饱和计数可不经过新 streak 次确认立即触发。
    // 内存通道无迟滞（pressure < MEM_ALERT_STATE 同轮 clear），无需清零。
    pub fn on_config_changed(&mut self, old: AlertConfig, new: AlertConfig) {
        if old.streak != new.streak || old.cpu_threshold != new.cpu_threshold {
            self.cpu.clear();
        }
    }

    // 使用自定义阈值/连续次数/冷却的采样判定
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
        // 低于当前阈值时，旧饱和计数不得触发矛盾告警
        if sys_cpu >= cfg.cpu_threshold && cpu.count >= cfg.streak && cpu.ready(now, cfg.cooldown) {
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
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
    }

    #[test]
    fn thresholds_are_inclusive_at_top_and_exclusive_at_bottom() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        // 恰好 90.0 算超限
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(CPU_THRESHOLD, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(CPU_THRESHOLD, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(CPU_THRESHOLD, 0, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );

        // 恰好 80.0 不清零（仍保持计数），79.99 才清零
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(80.0, 0, at(2), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(3), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );

        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(79.99, 0, at(2), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(3), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(4), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(5), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
    }

    #[test]
    fn cooldown_blocks_then_allows_again() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );

        // 冷却期内再次连续 3 次超限：不触发，计数饱和停在 STREAK
        let inside = 2 + 29 * 60;
        assert_eq!(
            st.observe_with(95.0, 0, at(inside), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(inside + 1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(inside + 2), AlertConfig::default()),
            None
        );

        // 恰好满 30 分钟：计数已满，直接触发并重新开始冷却
        assert_eq!(
            st.observe_with(95.0, 0, at(2 + 30 * 60), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
        // 新冷却期内（再过 29 分钟）不应触发
        assert_eq!(
            st.observe_with(95.0, 0, at(2 + 60 * 60 - 60), AlertConfig::default()),
            None
        );
    }

    #[test]
    fn cpu_hysteresis_keeps_streak_between_thresholds() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(92.0, 0, at(1), AlertConfig::default()),
            None
        );
        // 85 处于 [80, 90)：不清零也不自增，计数保持 2
        assert_eq!(
            st.observe_with(85.0, 0, at(2), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(85.0, 0, at(3), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(4), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
    }

    #[test]
    fn cpu_below_exit_threshold_resets_streak() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(79.0, 0, at(2), AlertConfig::default()),
            None
        ); // 低于 80：清零
        assert_eq!(
            st.observe_with(95.0, 0, at(3), AlertConfig::default()),
            None
        ); // 重新从 1 开始计数
        assert_eq!(
            st.observe_with(95.0, 0, at(4), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(5), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
    }

    #[test]
    fn memory_warning_and_critical_trigger() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        // 警告档位 2 连续 3 次触发
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(10.0, 1, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 2, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 2, at(2), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 2, at(3), AlertConfig::default()),
            Some(AlertKind::Memory)
        );

        // 紧张档位 3 连续 3 次触发
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(10.0, 3, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(2), AlertConfig::default()),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn memory_normal_resets_streak() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(10.0, 3, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 1, at(2), AlertConfig::default()),
            None
        ); // 恢复正常：清零
        assert_eq!(
            st.observe_with(10.0, 0, at(3), AlertConfig::default()),
            None
        ); // 更低档位同样清零
        assert_eq!(
            st.observe_with(10.0, 2, at(4), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 2, at(5), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 2, at(6), AlertConfig::default()),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn cpu_wins_when_both_ready_same_round() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 3, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 3, at(1), AlertConfig::default()),
            None
        );
        // 两者同轮达到 STREAK：先返回 CPU
        assert_eq!(
            st.observe_with(95.0, 3, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
        // 内存满足状态保留，下一轮触发
        assert_eq!(
            st.observe_with(95.0, 3, at(3), AlertConfig::default()),
            Some(AlertKind::Memory)
        );
        // 两者都进了冷却：不再触发
        assert_eq!(
            st.observe_with(95.0, 3, at(4), AlertConfig::default()),
            None
        );
    }

    #[test]
    fn cooldowns_are_independent_per_kind() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );
        // CPU 刚通知 1 秒后：内存冷却从未开始，连续 3 次超限仍可正常触发
        assert_eq!(
            st.observe_with(10.0, 3, at(3), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(4), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(5), AlertConfig::default()),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn reset_clears_counts_and_cooldown() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut st = AlertState::new();
        assert_eq!(
            st.observe_with(95.0, 0, at(0), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(1), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(2), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );

        st.reset();
        // 冷却被清除：紧接着重新从 0 计数，3 次后即可再次触发
        assert_eq!(
            st.observe_with(95.0, 0, at(3), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(4), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(95.0, 0, at(5), AlertConfig::default()),
            Some(AlertKind::Cpu)
        );

        // 中途计数（未达 STREAK）同样被 reset 清掉
        st.reset();
        assert_eq!(
            st.observe_with(10.0, 3, at(6), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(7), AlertConfig::default()),
            None
        );
        st.reset();
        assert_eq!(
            st.observe_with(10.0, 3, at(8), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(9), AlertConfig::default()),
            None
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(10), AlertConfig::default()),
            Some(AlertKind::Memory)
        );
    }

    #[test]
    fn default_starts_from_clean_state() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let mut a = AlertState::new();
        let mut b = AlertState::default();
        for i in 0..3 {
            assert_eq!(
                a.observe_with(95.0, 3, at(i), AlertConfig::default()),
                b.observe_with(95.0, 3, at(i), AlertConfig::default()),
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
    fn lowering_threshold_and_streak_does_not_fire_on_stale_saturated_count() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let old = AlertConfig {
            streak: 10,
            ..AlertConfig::default()
        };
        let new = AlertConfig {
            cpu_threshold: 70.0,
            cpu_exit_threshold: 60.0,
            streak: 3,
            ..AlertConfig::default()
        };
        let mut st = AlertState::new();
        // 按旧配置累积 9 次 95%，计数饱和在 9
        for i in 0..9 {
            assert_eq!(st.observe_with(95.0, 0, at(i), old), None);
        }
        // 改配后输入 65% 低于新阈值 70%：即便处于迟滞区间也不得触发旧计数告警
        assert_eq!(st.observe_with(65.0, 0, at(9), new), None);
        assert_eq!(st.observe_with(65.0, 0, at(10), new), None);
        // 低于新退出阈值 60% 才清零旧计数，随后按新规则重新计数
        assert_eq!(st.observe_with(59.0, 0, at(11), new), None);
        assert_eq!(st.observe_with(70.0, 0, at(12), new), None);
        assert_eq!(st.observe_with(70.0, 0, at(13), new), None);
        assert_eq!(st.observe_with(70.0, 0, at(14), new), Some(AlertKind::Cpu));
    }

    #[test]
    fn config_change_clears_stale_cpu_count_in_hysteresis() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        // 场景一：降低 streak，旧计数不得让下一帧立即触发
        let old = AlertConfig {
            streak: 5,
            ..AlertConfig::default()
        };
        let new = AlertConfig { streak: 2, ..old };
        let mut st = AlertState::new();
        for i in 0..4 {
            assert_eq!(st.observe_with(95.0, 0, at(i), old), None);
        }
        // 85 处于迟滞区，计数保持 4
        assert_eq!(st.observe_with(85.0, 0, at(4), old), None);
        st.on_config_changed(old, new);
        // 需重新满足新 streak=2 次才触发
        assert_eq!(st.observe_with(95.0, 0, at(5), new), None);
        assert_eq!(st.observe_with(95.0, 0, at(6), new), Some(AlertKind::Cpu));

        // 场景二：降低 cpu_threshold，迟滞区残留计数不得立即触发
        let old = AlertConfig::default();
        let new = AlertConfig {
            cpu_threshold: 70.0,
            cpu_exit_threshold: 60.0,
            ..old
        };
        let mut st = AlertState::new();
        assert_eq!(st.observe_with(95.0, 0, at(0), old), None);
        assert_eq!(st.observe_with(95.0, 0, at(1), old), None);
        assert_eq!(st.observe_with(85.0, 0, at(2), old), None); // 迟滞保持计数 2
        st.on_config_changed(old, new);
        assert_eq!(st.observe_with(85.0, 0, at(3), new), None);
        assert_eq!(st.observe_with(85.0, 0, at(4), new), None);
        assert_eq!(st.observe_with(85.0, 0, at(5), new), Some(AlertKind::Cpu));
    }

    #[test]
    fn config_change_preserves_cooldown() {
        let base = Instant::now();
        let at = |s: u64| base + Duration::from_secs(s);
        let old = AlertConfig::default();
        let new = AlertConfig { streak: 1, ..old };
        let mut st = AlertState::new();
        assert_eq!(st.observe_with(95.0, 3, at(0), old), None);
        assert_eq!(st.observe_with(95.0, 3, at(1), old), None);
        assert_eq!(st.observe_with(95.0, 3, at(2), old), Some(AlertKind::Cpu));
        assert_eq!(
            st.observe_with(10.0, 3, at(3), old),
            Some(AlertKind::Memory)
        );

        st.on_config_changed(old, new);
        // streak=1 使计数当帧即满，但 CPU/内存冷却起点保留，冷却期内均不得触发
        assert_eq!(st.observe_with(95.0, 3, at(4), new), None);
        assert_eq!(st.observe_with(10.0, 3, at(5), new), None);
        assert_eq!(st.observe_with(95.0, 3, at(2 + 30 * 60 - 1), new), None);
        assert_eq!(st.observe_with(10.0, 3, at(3 + 30 * 60 - 1), new), None);
        // CPU 冷却满 30 分钟先触发，内存下一帧随后触发（各自冷却仍独立）
        assert_eq!(
            st.observe_with(95.0, 3, at(2 + 30 * 60), new),
            Some(AlertKind::Cpu)
        );
        assert_eq!(
            st.observe_with(10.0, 3, at(3 + 30 * 60), new),
            Some(AlertKind::Memory)
        );
    }
}
