// 内存泄漏观察哨：纯内存滚动窗口状态机，无系统依赖、无 I/O、无额外线程。
use std::collections::VecDeque;
use std::time::{Duration, Instant};

// 帧数与每 app 状态表上限，保证长期运行内存有界
const MAX_FRAMES: usize = 180;
const MAX_STATES: usize = 16;

/// 泄漏判定结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakEvent {
    pub app: String,
    pub from_kb: u64,
    pub to_kb: u64,
    pub delta_kb: u64,
}

/// 判定参数：默认 10 分钟窗口、8 分钟最小跨度、512MB 增长、10% 回落、6 个样本、2 小时冷却
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeakConfig {
    pub window: Duration,
    pub min_span: Duration,
    pub min_growth_kb: u64,
    pub max_regression_ratio: f64,
    pub min_samples: usize,
    pub cooldown: Duration,
}

// f64 字段的 PartialEq 已提供，按契约保留 Eq 标记以便配置结构体整体比较
impl Eq for LeakConfig {}

impl Default for LeakConfig {
    fn default() -> Self {
        Self {
            window: Duration::from_secs(600),
            min_span: Duration::from_secs(480),
            min_growth_kb: 512 * 1024,
            max_regression_ratio: 0.1,
            min_samples: 6,
            cooldown: Duration::from_secs(2 * 3600),
        }
    }
}

// 单个 app 的冷却起点与触发后的观察基线
#[derive(Debug, Clone, Copy, Default)]
struct AppState {
    cooldown_since: Option<Instant>,
    baseline: Option<(Instant, u64)>,
}

/// 泄漏观察哨：按 app 名维护滚动采样帧与冷却/基线状态
#[derive(Debug, Clone, Default)]
pub struct LeakWatch {
    config: LeakConfig,
    frames: VecDeque<(Instant, Vec<(String, u64)>)>,
    states: VecDeque<(String, AppState)>,
}

impl LeakWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// 使用自定义判定参数构造（测试专用；默认参数见 LeakConfig::default）
    #[cfg(test)]
    pub fn with_config(config: LeakConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// 清空全部窗口帧与每 app 冷却/基线状态
    pub fn reset(&mut self) {
        self.frames.clear();
        self.states.clear();
    }

    /// 每轮采样调用一次；返回增长绝对量最大的合格 app（每轮至多一个事件）
    pub fn observe(&mut self, now: Instant, samples: &[(String, u64)]) -> Option<LeakEvent> {
        // 淘汰超出时间窗口的旧帧
        while let Some((t, _)) = self.frames.front() {
            if now.saturating_duration_since(*t) > self.config.window {
                self.frames.pop_front();
            } else {
                break;
            }
        }

        // 逐 app 评估当前候选，选出增长绝对量最大者（同量时按 app 名字典序保证确定性）
        let mut best: Option<LeakEvent> = None;
        for (app, kb) in samples {
            if let Some(ev) = self.evaluate(app, now, *kb) {
                let better = match &best {
                    None => true,
                    Some(b) => {
                        ev.delta_kb > b.delta_kb || (ev.delta_kb == b.delta_kb && ev.app < b.app)
                    }
                };
                if better {
                    best = Some(ev);
                }
            }
        }

        // 记录本轮帧，只存本轮出现的 (app, kb)；帧数有界
        self.frames.push_back((now, samples.to_vec()));
        while self.frames.len() > MAX_FRAMES {
            self.frames.pop_front();
        }

        // 维护最近活跃的 app 状态表，容量有界
        for (app, _) in samples {
            self.touch_state(app);
        }

        // 触发后：记录该 app 冷却起点，并把观察基线重置为当前值，清理该 app 的历史帧
        if let Some(ev) = &best {
            let state = self.touch_state(&ev.app);
            state.cooldown_since = Some(now);
            state.baseline = Some((now, ev.to_kb));
            for (_, frame) in &mut self.frames {
                frame.retain(|(name, _)| name != &ev.app);
            }
        }

        best
    }

    // 查找指定 app 的状态
    fn find_state(&self, app: &str) -> Option<&AppState> {
        self.states
            .iter()
            .find(|(name, _)| name == app)
            .map(|(_, state)| state)
    }

    // 将 app 标记为最近活跃并返回其可变状态；超出上限时清理最旧项
    fn touch_state(&mut self, app: &str) -> &mut AppState {
        if let Some(idx) = self.states.iter().position(|(name, _)| name == app) {
            if let Some((_, state)) = self.states.remove(idx) {
                self.states.push_back((app.to_string(), state));
            }
        } else {
            self.states
                .push_back((app.to_string(), AppState::default()));
            while self.states.len() > MAX_STATES {
                self.states.pop_front();
            }
        }
        // 刚完成 push_back，back_mut 必然存在
        &mut self.states.back_mut().unwrap().1
    }

    // 判断单个 app 当前采样是否构成泄漏事件
    fn evaluate(&self, app: &str, now: Instant, current_kb: u64) -> Option<LeakEvent> {
        let state = self.find_state(app);
        // 冷却期内不重复告警
        if let Some(since) = state.and_then(|s| s.cooldown_since) {
            if now.saturating_duration_since(since) < self.config.cooldown {
                return None;
            }
        }
        let baseline = state.and_then(|s| s.baseline);

        // 汇总基线点与窗口内该 app 的历史采样，再追加本轮采样
        let mut points: Vec<(Instant, u64)> = Vec::new();
        if let Some((bt, bv)) = baseline {
            points.push((bt, bv));
        }
        for (t, frame) in &self.frames {
            if let Some((bt, _)) = baseline {
                if *t <= bt {
                    continue;
                }
            }
            if let Some((_, kb)) = frame.iter().find(|(name, _)| name == app) {
                points.push((*t, *kb));
            }
        }
        points.push((now, current_kb));
        // 兼容非单调传入时间，保证首末与相邻差值按时间顺序计算
        points.sort_by_key(|(t, _)| *t);

        if points.len() < self.config.min_samples {
            return None;
        }
        let (first_t, first_kb) = points[0];
        let (last_t, last_kb) = *points.last().unwrap();
        if last_t.saturating_duration_since(first_t) < self.config.min_span {
            return None;
        }
        // 无符号安全比较，避免减法溢出
        if last_kb < first_kb {
            return None;
        }
        let delta_kb = last_kb - first_kb;
        if delta_kb < self.config.min_growth_kb {
            return None;
        }

        // 统计期间正增长与负增长总量，负增长占比超阈值视为抖动而非泄漏
        let mut pos_kb: u64 = 0;
        let mut neg_kb: u64 = 0;
        for pair in points.windows(2) {
            let (prev, curr) = (pair[0].1, pair[1].1);
            if curr >= prev {
                pos_kb = pos_kb.saturating_add(curr - prev);
            } else {
                neg_kb = neg_kb.saturating_add(prev - curr);
            }
        }
        let ratio = if self.config.max_regression_ratio.is_finite()
            && self.config.max_regression_ratio > 0.0
        {
            self.config.max_regression_ratio
        } else {
            0.0
        };
        if (neg_kb as f64) > (pos_kb as f64) * ratio {
            return None;
        }

        Some(LeakEvent {
            app: app.to_string(),
            from_kb: first_kb,
            to_kb: last_kb,
            delta_kb,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 输入单个 app 的一轮采样
    fn push(w: &mut LeakWatch, base: Instant, sec: u64, app: &str, kb: u64) -> Option<LeakEvent> {
        w.observe(base + Duration::from_secs(sec), &[(app.to_string(), kb)])
    }

    // 单调增长触发
    #[test]
    fn monotonic_growth_triggers() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let mut got = None;
        for i in 0..6u64 {
            got = push(w, base, i * 100, "Chrome", 1_000_000 + i * 150_000);
            if i < 5 {
                assert!(got.is_none());
            }
        }
        let ev = got.expect("单调增长应触发");
        assert_eq!(ev.app, "Chrome");
        assert_eq!(ev.from_kb, 1_000_000);
        assert_eq!(ev.to_kb, 1_750_000);
        assert_eq!(ev.delta_kb, 750_000);
    }

    // 带小回落仍触发
    #[test]
    fn small_regression_still_triggers() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let values = [
            1_000_000, 1_150_000, 1_100_000, 1_300_000, 1_450_000, 1_700_000,
        ];
        let mut got = None;
        for (i, kb) in values.iter().enumerate() {
            got = push(w, base, (i as u64) * 100, "App", *kb);
        }
        let ev = got.expect("回落占比 50k/750k 应允许触发");
        assert_eq!(ev.from_kb, 1_000_000);
        assert_eq!(ev.to_kb, 1_700_000);
        assert_eq!(ev.delta_kb, 700_000);
    }

    // 回落超阈值不触发
    #[test]
    fn excessive_regression_does_not_trigger() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let values = [
            1_000_000, 1_200_000, 1_100_000, 1_400_000, 1_600_000, 1_800_000,
        ];
        let mut got = None;
        for (i, kb) in values.iter().enumerate() {
            got = push(w, base, (i as u64) * 100, "App", *kb);
        }
        // 负增长 100k / 正增长 900k ≈ 11.1% > 10%
        assert!(got.is_none());
    }

    // 样本数不足不触发
    #[test]
    fn too_few_samples_does_not_trigger() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        for i in 0..5u64 {
            let got = push(w, base, i * 120, "App", 1_000_000 + i * 200_000);
            assert!(got.is_none());
        }
        let ev = push(w, base, 600, "App", 2_000_000).expect("第 6 个样本应触发");
        assert_eq!(ev.delta_kb, 1_000_000);
    }

    // 跨度不足不触发
    #[test]
    fn span_too_short_does_not_trigger() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let mut got = None;
        for i in 0..6u64 {
            got = push(w, base, i * 20, "App", 1_000_000 + i * 200_000);
        }
        assert!(got.is_none(), "跨度仅 100s，不足 480s");
    }

    // 增长不足不触发
    #[test]
    fn growth_too_small_does_not_trigger() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let mut got = None;
        for i in 0..6u64 {
            got = push(w, base, i * 100, "App", 1_000_000 + i * 80_000);
        }
        assert!(got.is_none(), "增长 400000KB 不足 524288KB");
    }

    // 每 app 独立冷却，且单轮取增长绝对量最大者
    #[test]
    fn per_app_independent_cooldown() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let mut got = None;
        for i in 0..6u64 {
            let t = base + Duration::from_secs(i * 100);
            got = w.observe(
                t,
                &[
                    ("A".into(), 1_000_000 + i * 160_000),
                    ("B".into(), 2_000_000 + i * 130_000),
                ],
            );
            if i < 5 {
                assert!(got.is_none());
            }
        }
        assert_eq!(got.unwrap().app, "A");
        // 下一轮 A 在冷却中，B 不受影响
        let ev = w
            .observe(
                base + Duration::from_secs(600),
                &[("A".into(), 1_900_000), ("B".into(), 2_780_000)],
            )
            .expect("B 应独立触发");
        assert_eq!(ev.app, "B");
        assert_eq!(ev.from_kb, 2_000_000);
        assert_eq!(ev.to_kb, 2_780_000);
    }

    // 触发后基线重置，不会因历史大增长立刻重复触发
    #[test]
    fn baseline_reset_prevents_immediate_repeat() {
        let cfg = LeakConfig {
            cooldown: Duration::from_secs(60),
            ..Default::default()
        };
        let w = &mut LeakWatch::with_config(cfg);
        let base = Instant::now();
        for i in 0..6u64 {
            push(w, base, i * 100, "App", 1_000_000 + i * 160_000);
        }
        // 触发点 t=500，值 1_800_000，成为新基线
        for i in 1..=5u64 {
            let got = push(w, base, 500 + i * 100, "App", 1_800_000 + i * 100_000);
            assert!(
                got.is_none(),
                "从新基线仅增长 {}KB，不应重复触发",
                i * 100_000
            );
        }
        // 从新基线再增长 650000KB，跨度 600s，冷却已过
        let ev = push(w, base, 1100, "App", 2_450_000).expect("下一段增长应触发");
        assert_eq!(ev.from_kb, 1_800_000);
        assert_eq!(ev.to_kb, 2_450_000);
        assert_eq!(ev.delta_kb, 650_000);
    }

    // 窗口裁剪与冷却表上限有界
    #[test]
    fn bounds_are_capped() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        for i in 0..300u64 {
            let app = format!("App{}", i % 40);
            let _ = push(w, base, i * 2, &app, 1_000_000);
        }
        assert!(w.frames.len() <= MAX_FRAMES);
        assert!(w.states.len() <= MAX_STATES);
        // 每帧只存本轮出现的 app
        assert!(w.frames.iter().all(|(_, frame)| frame.len() == 1));
    }

    // reset 清空状态
    #[test]
    fn reset_clears_state() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        for i in 0..6u64 {
            push(w, base, i * 100, "App", 1_000_000 + i * 160_000);
        }
        w.reset();
        assert!(w.frames.is_empty());
        assert!(w.states.is_empty());
        // 冷却与历史均已清除，重新喂入同样序列应再次触发
        let mut got = None;
        for i in 0..6u64 {
            got = push(w, base, i * 100, "App", 1_000_000 + i * 160_000);
        }
        assert_eq!(got.expect("reset 后应能重新触发").delta_kb, 800_000);
    }

    // 同轮多个合格 app 时按增长绝对量最大优先，同量按字典序
    #[test]
    fn largest_delta_wins() {
        let base = Instant::now();
        let w = &mut LeakWatch::new();
        let mut got = None;
        for i in 0..6u64 {
            let t = base + Duration::from_secs(i * 100);
            got = w.observe(
                t,
                &[
                    ("Alpha".into(), 1_000_000 + i * 120_000),
                    ("Zeta".into(), 1_000_000 + i * 180_000),
                ],
            );
        }
        let ev = got.expect("应返回增长最大的 app");
        assert_eq!(ev.app, "Zeta");
        assert_eq!(ev.delta_kb, 900_000);

        // 同量时字典序较小者优先
        let w2 = &mut LeakWatch::new();
        let mut got2 = None;
        for i in 0..6u64 {
            let t = base + Duration::from_secs(i * 100);
            got2 = w2.observe(
                t,
                &[
                    ("Zeta".into(), 1_000_000 + i * 160_000),
                    ("Alpha".into(), 1_000_000 + i * 160_000),
                ],
            );
        }
        let ev2 = got2.expect("同量时应确定性选择");
        assert_eq!(ev2.app, "Alpha");
    }

    // 接近 u64::MAX 的值不溢出
    #[test]
    fn unsigned_arithmetic_is_safe() {
        let cfg = LeakConfig {
            min_growth_kb: 100,
            ..Default::default()
        };
        let base = Instant::now();
        let w = &mut LeakWatch::with_config(cfg);
        let mut got = None;
        for i in 0..6u64 {
            got = push(w, base, i * 100, "Big", u64::MAX - 1000 + i * 200);
        }
        assert_eq!(got.expect("安全增长应触发").delta_kb, 1000);

        // 从 u64::MAX 下降时应安全返回 None
        let w2 = &mut LeakWatch::with_config(cfg);
        let mut got2 = None;
        for i in 0..6u64 {
            got2 = push(w2, base, i * 100, "Big", u64::MAX - i * 200);
        }
        assert!(got2.is_none());
    }
}
