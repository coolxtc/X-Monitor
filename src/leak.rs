// 内存泄漏观察哨：纯内存滚动窗口状态机，无系统依赖、无 I/O、无额外线程。
use std::collections::vec_deque;
use std::collections::{HashMap, HashSet, VecDeque};
use std::iter::Peekable;
use std::time::{Duration, Instant};

// 单 app 历史长度与状态表上限；总历史由 10 分钟时间窗口天然有界，不设全局配额
// （每 app 最多 120 帧 @5s，数百应用合计约 1~2MB，避免配额削短窗口导致漏报）
const MAX_APP_SAMPLES: usize = 180;
const MAX_STATES: usize = 16;

/// 泄漏判定结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakEvent {
    pub app: String,
    pub from_kb: u64,
    pub to_kb: u64,
    pub delta_kb: u64,
}

/// 判定参数：默认 10 分钟窗口、8 分钟最小跨度、512MiB 增长、10% 回落、6 个样本、2 小时冷却
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeakConfig {
    pub window: Duration,
    pub min_span: Duration,
    pub min_growth_kb: u64,
    pub max_regression_ratio: f64,
    pub min_samples: usize,
    pub cooldown: Duration,
}

impl Default for LeakConfig {
    fn default() -> Self {
        Self {
            window: Duration::from_secs(600),
            min_span: Duration::from_secs(480),
            min_growth_kb: 512 * 1024, // 512MiB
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

/// 泄漏观察哨：按 app 名维护有界采样历史与冷却/基线状态
#[derive(Debug, Clone, Default)]
pub struct LeakWatch {
    config: LeakConfig,
    history: HashMap<String, VecDeque<(Instant, u64)>>,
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

    /// 清空全部采样历史与每 app 冷却/基线状态
    pub fn reset(&mut self) {
        self.history.clear();
        self.states.clear();
    }

    /// 当前历史中的总样本数（测试用）
    #[cfg(test)]
    fn total_samples(&self) -> usize {
        self.history.values().map(VecDeque::len).sum()
    }

    /// 每轮采样调用一次；返回增长绝对量最大的合格 app（每轮至多一个事件）
    pub fn observe<S: AsRef<str>>(
        &mut self,
        now: Instant,
        samples: &[(S, u64)],
    ) -> Option<LeakEvent> {
        // 本轮缺席的 app 视为已退出：清空其历史与冷却/基线，
        // 避免退出后重启的新实例拼接旧实例样本误报或继承冷却
        {
            let present: HashSet<&str> = samples.iter().map(|(app, _)| app.as_ref()).collect();
            self.history.retain(|app, _| present.contains(app.as_str()));
            self.states
                .retain(|(app, _)| present.contains(app.as_str()));
        }
        // 按时间窗口与单 app 上限裁剪历史，并清理失效的冷却/基线状态
        self.prune_history(now);
        self.cleanup_states(now);

        // 逐 app 评估当前候选，选出增长绝对量最大者（同量时按 app 名字典序保证确定性）
        let mut best: Option<LeakEvent> = None;
        for (app, kb) in samples {
            if let Some(ev) = self.evaluate(app.as_ref(), now, *kb) {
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

        // 增量记录本轮采样；历史长度由 prune_history 的时间窗口与单 app 上限约束
        // 已有 app 直接按 &str 查询可变队列，避免每轮克隆全部应用名
        for (app, kb) in samples {
            let app = app.as_ref();
            if let Some(queue) = self.history.get_mut(app) {
                queue.push_back((now, *kb));
                while queue.len() > MAX_APP_SAMPLES {
                    queue.pop_front();
                }
            } else {
                let mut queue = VecDeque::with_capacity(1);
                queue.push_back((now, *kb));
                self.history.insert(app.to_string(), queue);
            }
        }

        // 只为触发事件的 app 维护冷却/基线状态，避免无状态 app 挤掉冷却条目
        if let Some(ev) = &best {
            let state = self.touch_state(&ev.app, now);
            state.cooldown_since = Some(now);
            state.baseline = Some((now, ev.to_kb));
            // 触发后清理该 app 历史，避免旧增长立刻参与下一轮判定
            if let Some(queue) = self.history.get_mut(&ev.app) {
                queue.clear();
            }
        }

        best
    }

    // 按时间窗口淘汰最旧样本，并移除空队列（单 app 上限在入队时即时裁剪）
    fn prune_history(&mut self, now: Instant) {
        for queue in self.history.values_mut() {
            while let Some(&(t, _)) = queue.front() {
                if now.saturating_duration_since(t) > self.config.window {
                    queue.pop_front();
                } else {
                    break;
                }
            }
        }
        self.history.retain(|_, queue| !queue.is_empty());
    }

    // 冷却或基线仍有效的条目才占用状态表（单一真相源）
    fn state_active(state: &AppState, now: Instant, cfg: &LeakConfig) -> bool {
        state
            .cooldown_since
            .is_some_and(|since| now.saturating_duration_since(since) < cfg.cooldown)
            || state
                .baseline
                .is_some_and(|(bt, _)| now.saturating_duration_since(bt) <= cfg.window)
    }

    // 冷却结束或基线超过窗口的条目不再占位，避免长期挤占状态表
    fn cleanup_states(&mut self, now: Instant) {
        let cfg = &self.config;
        self.states
            .retain(|(_, state)| Self::state_active(state, now, cfg));
    }

    // 查找指定 app 的状态
    fn find_state(&self, app: &str) -> Option<&AppState> {
        self.states
            .iter()
            .find(|(name, _)| name == app)
            .map(|(_, state)| state)
    }

    // 将 app 标记为最近活跃并返回其可变状态；超限时优先淘汰失效或最旧的活跃项
    fn touch_state(&mut self, app: &str, now: Instant) -> &mut AppState {
        if let Some(idx) = self.states.iter().position(|(name, _)| name == app) {
            if let Some((_, state)) = self.states.remove(idx) {
                self.states.push_back((app.to_string(), state));
            }
        } else {
            self.states
                .push_back((app.to_string(), AppState::default()));
            while self.states.len() > MAX_STATES {
                let cfg = &self.config;
                let idx = self
                    .states
                    .iter()
                    .position(|(_, s)| !Self::state_active(s, now, cfg))
                    .unwrap_or(0);
                self.states.remove(idx);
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
        // 基线超过窗口后失效，保证 first_t 落在窗口内
        let baseline = state
            .and_then(|s| s.baseline)
            .filter(|(bt, _)| now.saturating_duration_since(*bt) <= self.config.window);

        // 双指针归并已按时间有序的「基线 + 历史队列」与本轮采样，避免逐 app 分配并排序
        let mut points = MergePoints::new(baseline, self.history.get(app), (now, current_kb));
        let (first_t, first_kb) = points.next()?;
        let mut count = 1usize;
        let mut above_first = 0usize;
        let mut pos_kb: u64 = 0;
        let mut neg_kb: u64 = 0;
        let mut prev_kb = first_kb;
        let mut last_t = first_t;
        let mut last_kb = first_kb;
        for (t, kb) in points {
            count += 1;
            if kb > first_kb {
                above_first += 1;
            }
            if kb >= prev_kb {
                pos_kb = pos_kb.saturating_add(kb - prev_kb);
            } else {
                neg_kb = neg_kb.saturating_add(prev_kb - kb);
            }
            prev_kb = kb;
            last_t = t;
            last_kb = kb;
        }
        if count < self.config.min_samples {
            return None;
        }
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
        // 至少 3 个采样点高于首值，排除长期持平后单次突增
        if above_first < 3 {
            return None;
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

// 有序归并三路时间点：基线（0/1）、历史队列（时间有序）、本轮采样（0/1）。
// 同一时刻按「基线 → 队列 → 本轮」稳定输出，与原 sort_by_key 的插入顺序一致；
// 兼容非单调传入时间，无需每 app 构造 Vec 并排序。
#[derive(Clone)]
struct MergePoints<'a> {
    baseline: Option<(Instant, u64)>,
    queue: Option<Peekable<vec_deque::Iter<'a, (Instant, u64)>>>,
    current: Option<(Instant, u64)>,
}

impl<'a> MergePoints<'a> {
    fn new(
        baseline: Option<(Instant, u64)>,
        queue: Option<&'a VecDeque<(Instant, u64)>>,
        current: (Instant, u64),
    ) -> Self {
        let mut q = queue.map(|q| q.iter().peekable());
        if let (Some((bt, _)), Some(iter)) = (baseline, q.as_mut()) {
            while iter.peek().is_some_and(|&&(t, _)| t <= bt) {
                iter.next();
            }
        }
        Self {
            baseline,
            queue: q,
            current: Some(current),
        }
    }
}

impl Iterator for MergePoints<'_> {
    type Item = (Instant, u64);

    fn next(&mut self) -> Option<Self::Item> {
        let b = self.baseline.map(|(t, kb)| (t, kb, 0u8));
        let q = self
            .queue
            .as_mut()
            .and_then(|it| it.peek())
            .map(|&&(t, kb)| (t, kb, 1u8));
        let c = self.current.map(|(t, kb)| (t, kb, 2u8));
        let best = [b, q, c]
            .into_iter()
            .flatten()
            .min_by_key(|&(t, _, prio)| (t, prio))?;
        match best.2 {
            0 => self.baseline = None,
            1 => {
                self.queue.as_mut().unwrap().next();
            }
            2 => self.current = None,
            _ => unreachable!(),
        }
        Some((best.0, best.1))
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
                    ("A".to_string(), 1_000_000 + i * 160_000),
                    ("B".to_string(), 2_000_000 + i * 130_000),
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
                &[("A".to_string(), 1_900_000), ("B".to_string(), 2_780_000)],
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
        let mut last = base;
        for i in 0..300u64 {
            let app = format!("App{}", i % 40);
            last = base + Duration::from_secs(i * 2);
            let _ = w.observe(last, &[(app, 1_000_000)]);
        }
        assert!(w.history.values().all(|q| q.len() <= MAX_APP_SAMPLES));
        assert!(w.history.values().all(|q| q
            .front()
            .is_some_and(|(t, _)| last.saturating_duration_since(*t) <= w.config.window)));
        assert!(w.states.len() <= MAX_STATES);
        // 未触发告警的 app 不占用状态表
        assert!(w.states.is_empty());
    }

    // 应用数量增长不削短单 app 窗口：历史只受时间窗口与单 app 帧数约束
    #[test]
    fn history_window_does_not_shrink_with_many_apps() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        let samples: Vec<(String, u64)> =
            (0..100).map(|i| (format!("App{}", i), 1_000_000)).collect();
        for i in 0..200u64 {
            let now = base + Duration::from_secs(i * 2);
            let _ = w.observe(now, &samples);
            assert!(w.history.values().all(|q| q.len() <= MAX_APP_SAMPLES));
            assert!(w.history.values().all(|q| q
                .front()
                .is_some_and(|(t, _)| now.saturating_duration_since(*t) <= w.config.window)));
        }
        assert_eq!(w.history.len(), 100);
        assert!(w.states.is_empty());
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
        assert!(w.history.is_empty());
        assert_eq!(w.total_samples(), 0);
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
                    ("Alpha".to_string(), 1_000_000 + i * 120_000),
                    ("Zeta".to_string(), 1_000_000 + i * 180_000),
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
                    ("Zeta".to_string(), 1_000_000 + i * 160_000),
                    ("Alpha".to_string(), 1_000_000 + i * 160_000),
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

    // 冷却期内样本数与增长均充分仍不触发；冷却结束后同样序列可触发
    #[test]
    fn cooldown_suppresses_qualified_growth() {
        let base = Instant::now();
        let run = |cooldown: Duration| -> Option<LeakEvent> {
            let w = &mut LeakWatch::with_config(LeakConfig {
                cooldown,
                ..Default::default()
            });
            for i in 0..6u64 {
                let got = push(w, base, i * 100, "App", 1_000_000 + i * 160_000);
                if i < 5 {
                    assert!(got.is_none());
                } else {
                    assert_eq!(got.expect("首次应触发").delta_kb, 800_000);
                }
            }
            // 首次触发在 t=500；此后样本数、跨度与增长都充分
            for i in 1..=6u64 {
                if let Some(ev) = push(w, base, 500 + i * 100, "App", 1_800_000 + i * 150_000) {
                    return Some(ev);
                }
            }
            None
        };
        assert!(
            run(Duration::from_secs(2 * 3600)).is_none(),
            "长冷却期内不应重触发"
        );
        let ev = run(Duration::from_secs(60)).expect("短冷却结束后应重触发");
        assert_eq!(ev.from_kb, 1_800_000);
        assert_eq!(ev.delta_kb, 750_000);
    }

    // 很多无状态 app 轮转时，触发过的 app 冷却/基线不被挤出
    #[test]
    fn cooldown_state_survives_stateless_app_rotation() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        for i in 0..6u64 {
            push(w, base, i * 100, "A", 1_000_000 + i * 160_000);
        }
        assert!(w.find_state("A").is_some());
        // 30 轮 × 16 个无状态 app 轮转（A 仍在每轮采样中）
        for i in 0..30u64 {
            let mut samples: Vec<(String, u64)> = (0..16)
                .map(|j| (format!("Other{}", j), 1_000_000))
                .collect();
            samples.push(("A".to_string(), 1_800_000));
            let _ = w.observe(base + Duration::from_secs(600 + i * 10), &samples);
        }
        let state = w.find_state("A").expect("A 的冷却/基线应保留");
        assert!(state.cooldown_since.is_some());
        assert_eq!(
            state.baseline,
            Some((base + Duration::from_secs(500), 1_800_000))
        );
        assert_eq!(w.states.len(), 1);
    }

    // 应用退出后重启：旧实例历史不参与新实例判定，也不继承冷却/基线
    #[test]
    fn app_exit_and_restart_does_not_reuse_old_history() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        // 旧实例 4 个采样点持续增长（尚不足 6 点）
        for i in 0..4u64 {
            assert!(push(w, base, i * 100, "App", 1_000_000 + i * 150_000).is_none());
        }
        // 一轮缺席 = 退出
        assert!(push(w, base, 400, "Other", 1_000_000).is_none());
        assert!(!w.history.contains_key("App"));
        assert!(w.find_state("App").is_none());
        // 新实例从 1.75G 起，仅 2 个样本（不足 min_samples）：若旧历史残留则会凑满 6 点误报
        assert!(push(w, base, 500, "App", 1_750_000).is_none());
        assert!(push(w, base, 560, "App", 1_780_000).is_none());
    }

    // 基线超过窗口后丢弃，保证 first_t 落在窗口内
    #[test]
    fn expired_baseline_is_discarded() {
        let cfg = LeakConfig {
            cooldown: Duration::from_secs(10),
            ..Default::default()
        };
        let w = &mut LeakWatch::with_config(cfg);
        let base = Instant::now();
        for i in 0..6u64 {
            push(w, base, i * 100, "App", 1_000_000 + i * 160_000);
        }
        // t=500 触发，基线 (500, 1_800_000)；之后缓慢增长，累计不足以触发
        for i in 1..=6u64 {
            let got = push(w, base, 500 + i * 100, "App", 1_800_000 + i * 80_000);
            assert!(got.is_none());
        }
        // t=1110：旧基线已超出 600s 窗口，窗口内首点为 (600, 1_880_000)
        let ev = push(w, base, 1110, "App", 2_880_000).expect("窗口内持续增长应触发");
        assert_eq!(ev.from_kb, 1_880_000);
        assert_eq!(ev.delta_kb, 1_000_000);
    }

    // 窗口内长期持平后仅末次突增，不满足持续增长语义
    #[test]
    fn flat_then_single_spike_does_not_trigger() {
        let w = &mut LeakWatch::new();
        let base = Instant::now();
        for i in 0..8u64 {
            assert!(push(w, base, i * 60, "App", 1_000_000).is_none());
        }
        // 前 8 分钟持平，末次 +600MB；仅 1 个采样点高于首值
        assert!(push(w, base, 480, "App", 1_600_000).is_none());
        assert!(push(w, base, 540, "App", 1_900_000).is_none());
        // 后续继续增长，窗口内至少 3 点高于首值才触发
        let ev = push(w, base, 600, "App", 2_200_000).expect("持续增长应触发");
        assert_eq!(ev.from_kb, 1_000_000);
        assert_eq!(ev.delta_kb, 1_200_000);
    }
}
