// 高负载通知状态机（纯逻辑，无系统依赖，便于单测）。
// 规则：CPU 与内存各自维护「连续超限计数」与「上次通知时间」；
// 连续 STREAK 个采样点超限且该类型冷却已过才通知，CPU 带迟滞（80~90 之间保持计数）。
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

// 单个告警通道的连续计数与冷却状态
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    count: u32,
    last: Option<Instant>,
}

impl Channel {
    // 冷却已过：从未通知过，或距上次通知已满 COOLDOWN
    fn ready(&self, now: Instant) -> bool {
        match self.last {
            Some(t) => now.saturating_duration_since(t) >= COOLDOWN,
            None => true,
        }
    }

    // 连续计数只增到 STREAK（饱和），长时间高负载也不会溢出
    fn bump(&mut self) {
        if self.count < STREAK {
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

    // 每轮采样调一次；返回本轮要发出的通知类型，最多一个（CPU 优先）
    pub fn observe(
        &mut self,
        sys_cpu: f64,
        mem_pressure_state: u64,
        now: Instant,
    ) -> Option<AlertKind> {
        // 1. 先更新两条通道的连续计数：>= 触发阈值 +1；低于退出阈值清零；
        //    CPU 处于 [80, 90) 时保持当前计数（迟滞）
        let cpu = &mut self.cpu;
        if sys_cpu >= CPU_THRESHOLD {
            cpu.bump();
        } else if sys_cpu < CPU_EXIT_THRESHOLD {
            cpu.clear();
        }
        let mem = &mut self.mem;
        if mem_pressure_state >= MEM_ALERT_STATE {
            mem.bump();
        } else {
            mem.clear();
        }

        // 2. 判定：只有真正返回时才清零计数并记录时间，
        //    被 CPU 抢先的内存通道保留满计数到下一轮
        if cpu.count >= STREAK && cpu.ready(now) {
            cpu.fire(now);
            return Some(AlertKind::Cpu);
        }
        if mem.count >= STREAK && mem.ready(now) {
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
}
