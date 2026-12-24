// 高负载通知状态机（纯逻辑，无系统调用，便于单测）。
// 三条通道独立维护 pending 起始时间、episode 是否已发出、以及上次发出时间；
// 触发需同时满足持续时长、当前值达到进入线、冷却/重发速率门限。

use std::time::{Duration, Instant};

pub const MEM_ALERT_STATE: u64 = 2; // 内核压力档位 >=2（警告/紧张）触发
pub const MAX_SAMPLE_GAP_SECS: u64 = 15; // 采样最大容忍间隔（大于 10s 空闲周期 + 0.5s 容差）

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    AppCpu,
    Cpu,
    Memory,
}

impl AlertKind {
    pub const ALL: [AlertKind; 3] = [AlertKind::AppCpu, AlertKind::Cpu, AlertKind::Memory];

    // 供日志与 notify::send 标签使用
    pub fn tag(self) -> &'static str {
        match self {
            AlertKind::AppCpu => "app_cpu",
            AlertKind::Cpu => "cpu",
            AlertKind::Memory => "mem",
        }
    }
}

// 可配置的高负载通知参数（默认值与菜单、配置层单一来源一致）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlertConfig {
    pub cpu_threshold: f64,
    pub cpu_exit_threshold: f64,
    pub app_cpu_threshold: f64,
    pub app_cpu_exit_threshold: f64,
    pub for_duration: Duration,
    pub cooldown: Duration,
    pub repeat: Duration,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            cpu_threshold: 75.0,
            cpu_exit_threshold: 65.0,
            app_cpu_threshold: 150.0,
            app_cpu_exit_threshold: 120.0,
            for_duration: Duration::from_secs(10),
            cooldown: Duration::from_secs(15 * 60),
            repeat: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AlertInput {
    pub sys_cpu: f64,
    pub max_app_cpu: f64,
    pub mem_pressure_state: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct AlertFiring {
    pub kind: AlertKind,
}

// 单通道状态：pending_since 为持续累计窗口起点，last_sent 是冷却与重发唯一锚点
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    pending_since: Option<Instant>,
    firing: bool,
    last_sent: Option<Instant>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AlertState {
    app_cpu: Channel,
    cpu: Channel,
    memory: Channel,
    last_tick_at: Option<Instant>,
}

impl AlertState {
    pub fn new() -> Self {
        Self::default()
    }

    // 清空三通道全部状态（含 last_sent）与 tick 时间：仅用户关闭通知开关时调用
    pub fn reset(&mut self) {
        self.app_cpu = Channel::default();
        self.cpu = Channel::default();
        self.memory = Channel::default();
        self.last_tick_at = None;
    }

    // 仅清 pending 窗口，保留 firing 与 last_sent，避免断档或改配绕过冷却
    pub fn clear_pending_all(&mut self) {
        self.app_cpu.pending_since = None;
        self.cpu.pending_since = None;
        self.memory.pending_since = None;
    }

    // 配置变化时清 pending，绝不清 last_sent
    pub fn on_config_changed(&mut self, old: AlertConfig, new: AlertConfig) {
        if old != new {
            self.clear_pending_all();
        }
    }

    // 每轮采样判定；非触发轮返回空 Vec（零分配）
    pub fn observe_with(
        &mut self,
        input: AlertInput,
        has_cpu: bool,
        now: Instant,
        cfg: AlertConfig,
    ) -> Vec<AlertFiring> {
        // Step A：断档保护。无论是否断档，last_tick_at 都更新为 now。
        let prev = self.last_tick_at.replace(now);
        if !has_cpu
            || prev.is_some_and(|t| {
                now.saturating_duration_since(t) > Duration::from_secs(MAX_SAMPLE_GAP_SECS)
            })
        {
            self.clear_pending_all();
            return Vec::new();
        }

        // Step B：按 AlertKind::ALL 顺序逐通道更新与判定
        let mut out = Vec::new();
        for kind in AlertKind::ALL {
            let (value, enter, exit) = match kind {
                AlertKind::AppCpu => (
                    input.max_app_cpu,
                    cfg.app_cpu_threshold,
                    cfg.app_cpu_exit_threshold,
                ),
                AlertKind::Cpu => (input.sys_cpu, cfg.cpu_threshold, cfg.cpu_exit_threshold),
                AlertKind::Memory => (
                    input.mem_pressure_state as f64,
                    MEM_ALERT_STATE as f64,
                    MEM_ALERT_STATE as f64,
                ),
            };
            let ch = match kind {
                AlertKind::AppCpu => &mut self.app_cpu,
                AlertKind::Cpu => &mut self.cpu,
                AlertKind::Memory => &mut self.memory,
            };

            // 1. 低于退出线：清 pending 并结束本轮 episode
            if value < exit {
                ch.pending_since = None;
                ch.firing = false;
                continue;
            }
            // 2. 达到进入线才开始累计；迟滞带 [exit, enter) 内保留已有 pending
            if value >= enter {
                ch.pending_since.get_or_insert(now);
            }
            let Some(since) = ch.pending_since else {
                continue;
            };

            // 3. 持续时长 + 当前值达到进入线 + 速率门限（三者同时满足）
            if now.saturating_duration_since(since) < cfg.for_duration || value < enter {
                continue;
            }
            let rate_ok = match ch.last_sent {
                None => true,
                Some(last) => {
                    let needed = if ch.firing { cfg.repeat } else { cfg.cooldown };
                    now.saturating_duration_since(last) >= needed
                }
            };
            if !rate_ok {
                continue;
            }

            // 4. 决定发出时立即在状态机内更新锚点，不依赖 notify::send 返回值
            out.push(AlertFiring { kind });
            ch.firing = true;
            ch.last_sent = Some(now);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    // 以注入时间逐帧推进，步长不超过 MAX_SAMPLE_GAP_SECS 以避免触发断档保护
    fn run_ticks(
        st: &mut AlertState,
        base: Instant,
        cfg: AlertConfig,
        from: u64,
        to: u64,
        step: u64,
        input_at: impl Fn(u64) -> (AlertInput, bool),
    ) -> Vec<(u64, AlertKind)> {
        assert!(step <= MAX_SAMPLE_GAP_SECS);
        let mut fired = Vec::new();
        let mut t = from;
        while t <= to {
            let (input, has_cpu) = input_at(t);
            for f in st.observe_with(input, has_cpu, at(base, t), cfg) {
                fired.push((t, f.kind));
            }
            t += step;
        }
        fired
    }

    fn cpu_input(value: f64) -> AlertInput {
        AlertInput {
            sys_cpu: value,
            max_app_cpu: 0.0,
            mem_pressure_state: 0,
        }
    }

    fn app_cpu_input(value: f64) -> AlertInput {
        AlertInput {
            sys_cpu: 0.0,
            max_app_cpu: value,
            mem_pressure_state: 0,
        }
    }

    fn mem_input(state: u64) -> AlertInput {
        AlertInput {
            sys_cpu: 0.0,
            max_app_cpu: 0.0,
            mem_pressure_state: state,
        }
    }

    #[test]
    fn default_config_and_constants() {
        let cfg = AlertConfig::default();
        assert_eq!(cfg.cpu_threshold, 75.0);
        assert_eq!(cfg.cpu_exit_threshold, 65.0);
        assert_eq!(cfg.app_cpu_threshold, 150.0);
        assert_eq!(cfg.app_cpu_exit_threshold, 120.0);
        assert_eq!(cfg.for_duration, Duration::from_secs(10));
        assert_eq!(cfg.cooldown, Duration::from_secs(15 * 60));
        assert_eq!(cfg.repeat, Duration::from_secs(30 * 60));
        assert_eq!(MEM_ALERT_STATE, 2);
        assert_eq!(MAX_SAMPLE_GAP_SECS, 15);
        assert_eq!(
            AlertKind::ALL,
            [AlertKind::AppCpu, AlertKind::Cpu, AlertKind::Memory]
        );
        assert_eq!(AlertKind::AppCpu.tag(), "app_cpu");
        assert_eq!(AlertKind::Cpu.tag(), "cpu");
        assert_eq!(AlertKind::Memory.tag(), "mem");
    }

    #[test]
    fn normal_for_duration_fires_once_at_ten_seconds() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 0), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 5), cfg)
            .is_empty());
        let out = st.observe_with(cpu_input(75.0), true, at(base, 10), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Cpu);
        // 当帧 value >= enter 才触发，且立即记录 last_sent
        assert_eq!(st.cpu.pending_since, Some(at(base, 0)));
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
        assert!(st.cpu.firing);
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 15), cfg)
            .is_empty());
    }

    #[test]
    fn hysteresis_keeps_pending_but_does_not_fire_inside_band() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        // 场景一：带内保持 pending，回到进入线后立刻满足时长并触发
        let mut st = AlertState::new();
        assert!(st
            .observe_with(app_cpu_input(160.0), true, at(base, 0), cfg)
            .is_empty());
        assert!(st
            .observe_with(app_cpu_input(130.0), true, at(base, 5), cfg)
            .is_empty());
        assert_eq!(st.app_cpu.pending_since, Some(at(base, 0)));
        let out = st.observe_with(app_cpu_input(150.0), true, at(base, 10), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::AppCpu);

        // 场景二：带内时间已满 10s，但当前值 < enter，仍不得触发
        let mut st = AlertState::new();
        assert!(st
            .observe_with(app_cpu_input(160.0), true, at(base, 0), cfg)
            .is_empty());
        for t in [5, 10, 15] {
            assert!(st
                .observe_with(app_cpu_input(130.0), true, at(base, t), cfg)
                .is_empty());
        }
        assert_eq!(st.app_cpu.pending_since, Some(at(base, 0)));
        assert!(!st.app_cpu.firing);
        let out = st.observe_with(app_cpu_input(160.0), true, at(base, 16), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::AppCpu);
    }

    #[test]
    fn below_exit_clears_pending_and_restarts_duration() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        assert!(st
            .observe_with(app_cpu_input(160.0), true, at(base, 0), cfg)
            .is_empty());
        // 119 < 120 退出线：清 pending
        assert!(st
            .observe_with(app_cpu_input(119.0), true, at(base, 5), cfg)
            .is_empty());
        assert_eq!(st.app_cpu.pending_since, None);
        assert!(st
            .observe_with(app_cpu_input(160.0), true, at(base, 6), cfg)
            .is_empty());
        assert_eq!(st.app_cpu.pending_since, Some(at(base, 6)));
        assert!(st
            .observe_with(app_cpu_input(160.0), true, at(base, 10), cfg)
            .is_empty()); // 累计 4s < 10s
        let out = st.observe_with(app_cpu_input(160.0), true, at(base, 16), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::AppCpu);
    }

    #[test]
    fn memory_has_no_hysteresis() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        assert!(st
            .observe_with(mem_input(2), true, at(base, 0), cfg)
            .is_empty());
        // <2 立即清 pending，无迟滞带
        assert!(st
            .observe_with(mem_input(1), true, at(base, 5), cfg)
            .is_empty());
        assert_eq!(st.memory.pending_since, None);
        assert!(st
            .observe_with(mem_input(2), true, at(base, 6), cfg)
            .is_empty());
        assert!(st
            .observe_with(mem_input(2), true, at(base, 10), cfg)
            .is_empty());
        let out = st.observe_with(mem_input(2), true, at(base, 16), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Memory);

        // 档位 3 同样作为 >=2 进入
        let mut st = AlertState::new();
        assert!(st
            .observe_with(mem_input(3), true, at(base, 0), cfg)
            .is_empty());
        let out = st.observe_with(mem_input(3), true, at(base, 10), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Memory);
    }

    #[test]
    fn missing_cpu_and_gap_clear_pending_and_reset_for_window() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 0), cfg)
            .is_empty());
        // t=60：gap=60 > 15s，清 pending 且当帧不触发
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 60), cfg)
            .is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, None);
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 65), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 70), cfg)
            .is_empty());
        let out = st.observe_with(cpu_input(80.0), true, at(base, 75), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Cpu);
        assert_eq!(st.cpu.last_sent, Some(at(base, 75)));

        // !has_cpu 断档同样清 pending，且保留 last_sent
        let mut st = AlertState::new();
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 0), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), false, at(base, 5), cfg)
            .is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, None);
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 6), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 10), cfg)
            .is_empty());
        let out = st.observe_with(cpu_input(80.0), true, at(base, 16), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Cpu);
    }

    #[test]
    fn gap_boundary_is_strictly_greater_than_limit() {
        let base = Instant::now();
        let cfg = AlertConfig {
            for_duration: Duration::from_secs(20),
            ..AlertConfig::default()
        };
        // gap == 15s 不算断档，pending 保留
        let mut st = AlertState::new();
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 0), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 15), cfg)
            .is_empty());
        assert_eq!(st.cpu.pending_since, Some(at(base, 0)));
        let out = st.observe_with(cpu_input(80.0), true, at(base, 20), cfg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, AlertKind::Cpu);

        // gap == 16s 触发断档，pending 清零
        let mut st = AlertState::new();
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 0), cfg)
            .is_empty());
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 16), cfg)
            .is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 20), cfg)
            .is_empty());
    }

    #[test]
    fn gap_and_missing_cpu_keep_last_sent_and_cooldown() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // gap > 15s 与 !has_cpu 均不清 last_sent / firing
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 60), cfg)
            .is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
        assert!(st.cpu.firing);
        assert!(st
            .observe_with(cpu_input(80.0), false, at(base, 61), cfg)
            .is_empty());
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // 重新累计满足 for，但 firing 期间受 repeat=30min 门限限制
        let fired = run_ticks(&mut st, base, cfg, 62, 72, 5, |_| (cpu_input(80.0), true));
        assert!(fired.is_empty());
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // 缩短 repeat 后仍以原 last_sent=t=10 为锚点，不会被断档重置
        let short_repeat = AlertConfig {
            repeat: Duration::from_secs(70),
            ..cfg
        };
        let fired = run_ticks(&mut st, base, short_repeat, 77, 82, 5, |_| {
            (cpu_input(80.0), true)
        });
        assert_eq!(fired, vec![(82, AlertKind::Cpu)]);
        assert_eq!(st.cpu.last_sent, Some(at(base, 82)));
    }

    #[test]
    fn repeat_gate_requires_thirty_minutes_while_firing() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        // 持续越限，每 5s 一帧覆盖 30min 重发门限前后
        let fired = run_ticks(&mut st, base, cfg, 0, 10 + 30 * 60 + 5, 5, |_| {
            (cpu_input(80.0), true)
        });
        assert_eq!(
            fired,
            vec![(10, AlertKind::Cpu), (10 + 30 * 60, AlertKind::Cpu)]
        );
        assert_eq!(st.cpu.last_sent, Some(at(base, 10 + 30 * 60)));
        assert!(st.cpu.firing);
    }

    #[test]
    fn new_episode_after_exit_respects_cooldown() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);

        // t=5m 跌穿退出线 65：firing=false 且 pending 清空
        let fired = run_ticks(&mut st, base, cfg, 15, 300, 5, |_| (cpu_input(64.0), true));
        assert!(fired.is_empty());
        assert!(!st.cpu.firing);
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
        let fired = run_ticks(&mut st, base, cfg, 305, 355, 5, |_| (cpu_input(64.0), true));
        assert!(fired.is_empty());

        // t=6m 重新越限，for 满足但 cooldown=15min 未过，不发；
        // 冷却在 t=10+15m=910 才满，此后首帧触发
        let fired = run_ticks(&mut st, base, cfg, 360, 910, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(910, AlertKind::Cpu)]);
        assert_eq!(st.cpu.last_sent, Some(at(base, 910)));
        assert!(st.cpu.firing);
    }

    #[test]
    fn cooldown_elapsed_but_only_hysteresis_band_does_not_fire() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);

        // 跌穿退出线让 firing=false，然后一直停留在迟滞带 [65, 75)
        let fired = run_ticks(&mut st, base, cfg, 15, 20, 5, |_| (cpu_input(60.0), true));
        assert!(fired.is_empty());
        assert!(!st.cpu.firing);
        let fired = run_ticks(&mut st, base, cfg, 25, 10 + 15 * 60 + 60, 10, |_| {
            (cpu_input(70.0), true)
        });
        assert!(fired.is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // 已有 pending 且冷却已过，但当前值仅在迟滞带内：仍不得触发
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);
        let fired = run_ticks(&mut st, base, cfg, 15, 25, 5, |_| (cpu_input(60.0), true));
        assert!(fired.is_empty());
        let fired = run_ticks(&mut st, base, cfg, 30, 40, 5, |_| (cpu_input(80.0), true));
        assert!(fired.is_empty()); // pending 从 30 起，冷却未满
        assert_eq!(st.cpu.pending_since, Some(at(base, 30)));
        let fired = run_ticks(&mut st, base, cfg, 45, 10 + 15 * 60 + 60, 10, |_| {
            (cpu_input(70.0), true)
        });
        assert!(fired.is_empty());
        assert_eq!(st.cpu.pending_since, Some(at(base, 30)));
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
    }

    #[test]
    fn all_three_channels_fire_together_in_all_order() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let input = AlertInput {
            sys_cpu: 80.0,
            max_app_cpu: 160.0,
            mem_pressure_state: 2,
        };
        assert!(st.observe_with(input, true, at(base, 0), cfg).is_empty());
        assert!(st.observe_with(input, true, at(base, 5), cfg).is_empty());
        let out = st.observe_with(input, true, at(base, 10), cfg);
        let kinds: Vec<AlertKind> = out.iter().map(|f| f.kind).collect();
        assert_eq!(kinds, AlertKind::ALL.to_vec());
    }

    #[test]
    fn on_config_changed_clears_pending_and_keeps_last_sent() {
        let base = Instant::now();
        let old = AlertConfig::default();
        let new = AlertConfig {
            cpu_threshold: 70.0,
            cpu_exit_threshold: 60.0,
            ..old
        };
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, old, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // 先跌穿退出线结束 episode，再建立新的 pending 后改配
        assert!(st
            .observe_with(cpu_input(60.0), true, at(base, 15), old)
            .is_empty());
        assert_eq!(st.cpu.pending_since, None);
        assert!(!st.cpu.firing);
        assert!(st
            .observe_with(cpu_input(80.0), true, at(base, 20), old)
            .is_empty());
        assert_eq!(st.cpu.pending_since, Some(at(base, 20)));
        st.on_config_changed(old, new);
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
        assert!(!st.cpu.firing);

        // 冷却锚点不变：满足 for 但 cooldown=15min 未过，不得绕过
        let fired = run_ticks(&mut st, base, new, 25, 40, 5, |_| (cpu_input(80.0), true));
        assert!(fired.is_empty());
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        // 配置相同则不清除 pending
        st.on_config_changed(new, new);
        assert!(st.cpu.pending_since.is_some());
    }

    #[test]
    fn clear_pending_all_keeps_firing_and_last_sent() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let input = AlertInput {
            sys_cpu: 80.0,
            max_app_cpu: 160.0,
            mem_pressure_state: 2,
        };
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (input, true));
        assert_eq!(fired.len(), 3);
        assert!(st.observe_with(input, true, at(base, 15), cfg).is_empty());
        st.clear_pending_all();
        assert_eq!(st.app_cpu.pending_since, None);
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.memory.pending_since, None);
        assert!(st.app_cpu.firing && st.cpu.firing && st.memory.firing);
        assert_eq!(st.app_cpu.last_sent, Some(at(base, 10)));
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));
        assert_eq!(st.memory.last_sent, Some(at(base, 10)));
    }

    #[test]
    fn reset_clears_cooldown_and_tick() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut st = AlertState::new();
        let fired = run_ticks(&mut st, base, cfg, 0, 10, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(10, AlertKind::Cpu)]);
        assert_eq!(st.cpu.last_sent, Some(at(base, 10)));

        st.reset();
        assert_eq!(st.cpu.last_sent, None);
        assert!(!st.cpu.firing);
        assert_eq!(st.cpu.pending_since, None);
        assert_eq!(st.last_tick_at, None);
        // 冷却已清空：重新累计 10s 即可再次触发
        let fired = run_ticks(&mut st, base, cfg, 11, 21, 5, |_| (cpu_input(80.0), true));
        assert_eq!(fired, vec![(21, AlertKind::Cpu)]);
    }

    #[test]
    fn new_and_default_are_equivalent() {
        let base = Instant::now();
        let cfg = AlertConfig::default();
        let mut a = AlertState::new();
        let mut b = AlertState::default();
        let input = AlertInput {
            sys_cpu: 80.0,
            max_app_cpu: 160.0,
            mem_pressure_state: 2,
        };
        for t in [0, 5, 10] {
            let x = a.observe_with(input, true, at(base, t), cfg);
            let y = b.observe_with(input, true, at(base, t), cfg);
            assert_eq!(x.len(), y.len());
            for (l, r) in x.iter().zip(y.iter()) {
                assert_eq!(l.kind, r.kind);
            }
        }
    }
}
