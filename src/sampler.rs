// 采样与聚合核心：libproc 直读，稳态每进程 1 次 syscall（rusage）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::config;
use crate::i18n::{tr, Lang, Msg};
use crate::layout;
use crate::meminfo::{self, MemInfo};
use crate::netinfo;
use crate::objc;
use crate::sysload;

// 排序类型定义已迁至 layout（config 负责偏好读写），此处重导出兼容旧路径
pub use crate::layout::{SortDir, SortKey};
// 渲染辅助函数已迁至 render，此处重导出兼容旧调用路径
pub use crate::render::{header_labels, human_mem, human_rate, rate_cell};

// 内部聚合用的系统/后台分组名（不随界面语言变化，仅用于归类，显示时走 i18n）
const SYSTEM_APP: &str = "系统/后台";

// 卡顿归因仅针对应用级进程；与选择性采集共用同一口径
fn is_suspect_eligible(app: &str) -> bool {
    app != SYSTEM_APP && app != "X-Monitor"
}

// 抽出的排序逻辑：sample 与点击后立即重排共用
pub fn sort_apps(apps: &mut [AppStat]) {
    let pref = config::sort_pref();
    sort_apps_by(apps, pref.key, pref.dir);
}

fn sort_apps_by(apps: &mut [AppStat], key: SortKey, dir: SortDir) {
    apps.sort_by(|a, b| {
        let desc = match key {
            SortKey::Cpu => b
                .cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Mem => b.mem_kb.cmp(&a.mem_kb),
            SortKey::Count => b.count.cmp(&a.count),
            // 与显示口径一致：实时速率（B/s）
            SortKey::Disk => b
                .disk_rate()
                .partial_cmp(&a.disk_rate())
                .unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Net => b
                .net_rate()
                .partial_cmp(&a.net_rate())
                .unwrap_or(std::cmp::Ordering::Equal),
        };
        let ord = match dir {
            SortDir::Desc => desc,
            SortDir::Asc => desc.reverse(),
        };
        ord.then_with(|| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .then_with(|| a.name.cmp(&b.name))
    });
}

impl Snapshot {
    // 点击表头后用当前数据立即重排，不等待下次采样
    pub fn resort(&mut self) {
        sort_apps(&mut self.apps);
    }
}

#[link(name = "proc")]
extern "C" {
    fn proc_listallpids(buffer: *mut c_void, buffersize: i32) -> i32;
    pub(crate) fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
}

pub(crate) const RUSAGE_INFO_V3: i32 = 3;

// 字段仅为 C ABI 布局占位（部分未读取），不可增删或调整顺序
#[repr(C)]
#[derive(Default, Clone, Copy)]
#[allow(dead_code)]
pub(crate) struct RusageInfoV3 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    pub(crate) ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_cpu_time_qos_default: u64,
    ri_cpu_time_qos_maintenance: u64,
    ri_cpu_time_qos_background: u64,
    ri_cpu_time_qos_utility: u64,
    ri_cpu_time_qos_legacy: u64,
    ri_cpu_time_qos_user_initiated: u64,
    ri_cpu_time_qos_user_interactive: u64,
    ri_billed_system_time: u64,
    ri_serviced_system_time: u64,
}

pub struct ProcMeta {
    ppid: i32,
    app: String,
    comm: String,
    bundle: String,     // 所属 .app bundle 完整路径；用于本地化名与图标
    resolved: bool,     // ppid 与可执行路径均已解析成功；false 时每轮采样重试
    start_abstime: u64, // ri_proc_start_abstime；0 表示未知，无法用于复用校验
}

// 解析进程元数据：ppid 获取成功且路径非空才算解析成功（否则不参与 main_pids，下轮重试）
fn parse_proc_meta(ppid: Option<i32>, path: &str, start_abstime: u64) -> ProcMeta {
    let comm = path.rsplit('/').next().unwrap_or("").to_string();
    let bundle = Aggregator::bundle_from_path(path)
        .unwrap_or_default()
        .to_string();
    let app = crate::appmeta::bundle_stem(&bundle);
    ProcMeta {
        ppid: ppid.unwrap_or(0),
        app: if app.is_empty() {
            SYSTEM_APP.to_string()
        } else {
            app
        },
        comm,
        bundle,
        resolved: ppid.is_some() && !path.is_empty(),
        start_abstime,
    }
}

// 纯函数：本轮样本是否相对 prev 或 meta 发生了 PID 复用
fn pid_reused(prev_start: Option<u64>, meta_start: u64, sample_start: u64) -> bool {
    prev_start.is_some_and(|s| s != sample_start) || (meta_start != 0 && meta_start != sample_start)
}

impl AppStat {
    // 界面显示名；无本地化名时回退稳定内部名
    pub fn display_or_name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.name
        } else {
            &self.display_name
        }
    }

    // 网络读写速率（B/s）
    pub fn net_rate(&self) -> f64 {
        self.net_rate
    }
    // 磁盘读写速率（B/s）
    pub fn disk_rate(&self) -> f64 {
        self.io_rate
    }
}

pub struct AppStat {
    pub name: String,         // 内部聚合名（bundle 名，不随语言变化，用作身份标识）
    pub display_name: String, // 按界面语言解析的显示名（中文优先取本地化名）
    pub icon_path: String,    // 所属 .app bundle 路径；空表示无图标
    pub cpu: f64,
    pub mem_kb: u64,
    pub count: usize,
    pub main_pid: i32, // 0 表示未识别到主进程（不提供退出入口）
    pub tops: Vec<(f64, u64, i32, String)>, // (CPU%, 内存KB, PID, 进程名)
    pub io_rate: f64,  // 磁盘读写速率合计（B/s）
    pub net_rate: f64, // 网络读写速率合计（B/s）
    // 卡顿归因用的进程级增量指标（proc_pidinfo PROC_PIDTASKINFO）
    pub pageins_delta: u64,     // 采样间隔内换入页数
    pub csw_delta: u64,         // 上下文切换增量
    pub threadnum_delta: i64,   // 线程数变化
    pub numrunning: u64,        // 运行中线程数
    pub throttled_procs: usize, // 被系统节流/挂起的进程数
}

// 近 1 分钟峰值：某应用在窗口内出现过的最高 CPU 占用
#[derive(Debug, Clone, PartialEq)]
pub struct PeakInfo {
    pub key: String,       // 内部聚合名（bundle 名，用于卡顿归因匹配）
    pub icon_path: String, // 所属 .app bundle 路径（供 tooltip 按当前语言解析显示名）
    pub cpu: f64,
}

// 峰值滚动窗口时长与入选阈值（低于阈值不值得展示）
const PEAK_WINDOW: Duration = Duration::from_secs(60);
const PEAK_MIN_CPU: f64 = 1.0;

// 峰值窗口内的单条记录：内部名 + bundle 路径 + CPU%，显示名在输出时按语言解析
#[derive(Clone)]
struct PeakSample {
    name: Arc<str>,
    icon_path: Arc<str>,
    cpu: f64,
}

// 采样帧滚动窗口 + 按键维护的窗口最大值，避免每帧 O(帧×app) 全扫
struct PeakWindow {
    frames: VecDeque<(Instant, Vec<PeakSample>)>,
    best: HashMap<Arc<str>, PeakSample>,
    paths: HashSet<Arc<str>>, // 复用 bundle 路径引用，稳态帧几乎零字符串分配
}

impl PeakWindow {
    fn new() -> Self {
        Self {
            frames: VecDeque::new(),
            best: HashMap::new(),
            paths: HashSet::new(),
        }
    }

    // 记录当前帧并淘汰超出窗口的旧帧，返回窗口内历史最高的 app
    // 只存内部名与 bundle 路径，输出时按当前语言解析，避免语言切换后残留旧语言名称
    fn record(&mut self, now: Instant, apps: &[AppStat]) -> Option<PeakInfo> {
        let mut frame = Vec::new();
        for a in apps {
            if !a.cpu.is_finite() || a.cpu < PEAK_MIN_CPU {
                continue;
            }
            let name = self
                .best
                .get_key_value(a.name.as_str())
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| Arc::from(a.name.as_str()));
            let icon_path = match self.paths.get(a.icon_path.as_str()) {
                Some(p) => p.clone(),
                None => {
                    let p: Arc<str> = Arc::from(a.icon_path.as_str());
                    self.paths.insert(p.clone());
                    p
                }
            };
            let sample = PeakSample {
                name,
                icon_path,
                cpu: a.cpu,
            };
            match self.best.get(&sample.name) {
                Some(b) if b.cpu >= sample.cpu => {}
                _ => {
                    self.best.insert(sample.name.clone(), sample.clone());
                }
            }
            frame.push(sample);
        }
        self.frames.push_back((now, frame));
        // 用 saturating_duration_since 避免时钟回拨/异常时 Instant 减法 panic
        let mut evicted = false;
        while self
            .frames
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) > PEAK_WINDOW)
        {
            let Some((_, expired)) = self.frames.pop_front() else {
                break;
            };
            evicted = true;
            // 仅当被淘汰帧恰好持有该键的最大值时才需重算，其余键不受影响
            let dirty: Vec<Arc<str>> = expired
                .iter()
                .filter(|s| self.best.get(&s.name).is_some_and(|b| b.cpu == s.cpu))
                .map(|s| s.name.clone())
                .collect();
            for key in dirty {
                let mut max_sample: Option<&PeakSample> = None;
                for (_, f) in &self.frames {
                    for s in f {
                        if s.name == key && max_sample.is_none_or(|m| s.cpu > m.cpu) {
                            max_sample = Some(s);
                        }
                    }
                }
                match max_sample {
                    Some(s) => {
                        self.best.insert(key, s.clone());
                    }
                    None => {
                        self.best.remove(&key);
                    }
                }
            }
        }
        // 仅在真正淘汰旧帧后回收不再被任何帧/峰值引用的 bundle 路径 Arc，避免更名/卸载应用的旧路径常驻
        if evicted {
            let used: HashSet<&str> = self
                .frames
                .iter()
                .flat_map(|(_, f)| f.iter().map(|s| s.icon_path.as_ref()))
                .chain(self.best.values().map(|s| s.icon_path.as_ref()))
                .collect();
            self.paths.retain(|p| used.contains(p.as_ref()));
        }
        self.best
            .values()
            .max_by(|a, b| {
                a.cpu
                    .partial_cmp(&b.cpu)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.name.cmp(&a.name))
            })
            .map(|p| PeakInfo {
                key: p.name.to_string(),
                icon_path: p.icon_path.to_string(),
                cpu: p.cpu,
            })
    }
}

// 卡顿归因：按持续/累积指标 + 系统压力佐证，给出可解释的主因
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SuspectReason {
    SustainedCpu,
    PeakCpu,
    PageThrash,
    DiskIo,
    ThreadStorm,
    Blocked,
    Throttled,
}

#[derive(Clone, Debug)]
pub struct SuspectApp {
    pub name: String,
    pub display: String,
    pub reasons: Vec<(SuspectReason, String)>, // 主因 + 实测值
}

// 三态状态机：inactive → pending（1 帧命中）→ firing（连续 2 帧），连续 3 帧不满足才清除
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SuspectState {
    Inactive,
    Pending,
    Firing,
}

// 每个应用的归因状态：10/60/300s 多窗口 EMA + 状态机 + 重复提醒抑制
#[derive(Clone, Debug)]
struct SuspectTrack {
    state: SuspectState,
    pending_ticks: u32,
    clear_ticks: u32,
    ema10: f64,
    ema60: f64,
    ema300: f64,
    reasons: Vec<(SuspectReason, String)>,
    last_alert: Option<Instant>,
}

impl Default for SuspectTrack {
    fn default() -> Self {
        Self {
            state: SuspectState::Inactive,
            pending_ticks: 0,
            clear_ticks: 0,
            ema10: 0.0,
            ema60: 0.0,
            ema300: 0.0,
            reasons: Vec::new(),
            last_alert: None,
        }
    }
}

const SUSPECT_CPU_FLOOR: f64 = 60.0; // 10s EMA 尖峰阈值（单核%）
const SUSPECT_CPU_SUSTAIN: f64 = 50.0; // 60s EMA 持续阈值
const SUSPECT_PEAK_FLOOR: f64 = 80.0;
const SUSPECT_DISK_FLOOR: f64 = 50.0 * 1024.0 * 1024.0; // 50 MB/s（NVMe 上 20MB/s 太常见）
const SUSPECT_DISK_SYS_FLOOR: f64 = 100.0 * 1024.0 * 1024.0; // 整机 I/O 佐证
const SUSPECT_PAGE_FLOOR: u64 = 400; // 每 5s 换入页数（内存压力时降到 100）
const SUSPECT_CSW_FLOOR: u64 = 5000; // 每 5s 上下文切换
const SUSPECT_THREAD_FLOOR: i64 = 100; // 线程增量
const SUSPECT_FIRE_TICKS: u32 = 2; // pending → firing
const SUSPECT_CLEAR_TICKS: u32 = 3; // firing → inactive 迟滞
const SUSPECT_ALERT_INTERVAL: Duration = Duration::from_secs(60); // 仅抑制理由文本刷新
const SUSPECT_MAX: usize = 2;

// 每个应用详情子菜单展示的 Top 进程数（i18n 提示同源引用）
pub const TOPS_PER_APP: usize = 3;

// 逻辑核数缓存：归因阈值每轮使用，避免重复查询系统信息
fn cpu_count() -> f64 {
    static NCPU: OnceLock<f64> = OnceLock::new();
    *NCPU.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get() as f64)
            .unwrap_or(8.0)
    })
}

// 归因使用的只读系统信号：内存压力、1 分钟负载与整机（含系统/后台）磁盘速率
struct SysSignal<'a> {
    mem: &'a MemInfo,
    load5: Option<f64>,
    disk_rate: f64,
}

impl SysSignal<'_> {
    // 系统压力态：内存紧张或负载达到逻辑核数的 80%
    fn pressured(&self) -> bool {
        self.mem.pressure_state >= 2 || self.load5.is_some_and(|l| l >= cpu_count() * 0.8)
    }

    // 换页加剧阈值：严重内存压力时放宽，并按采样间隔线性归一化
    fn page_floor(&self, dt: f64) -> f64 {
        (if self.mem.pressure_state >= 2 {
            100
        } else {
            SUSPECT_PAGE_FLOOR
        } as f64)
            * (dt / 5.0)
    }
}

// 纯归因：三态 + 迟滞 + 多窗口 EMA + 系统压力门控；冷却不再隐藏持续中的嫌疑应用
fn evaluate_suspects(
    apps: &[AppStat],
    peak: Option<&PeakInfo>,
    sys: &SysSignal<'_>,
    dt: f64,
    now: Instant,
    tracks: &mut HashMap<String, SuspectTrack>,
) -> Vec<SuspectApp> {
    let sys_pressure = sys.pressured();
    // 整机 I/O 佐证含系统/后台；max_disk 仍只取应用侧，避免高系统 I/O 压低应用判定
    let total_disk = apps.iter().map(|a| a.disk_rate()).sum::<f64>() + sys.disk_rate;
    let max_disk = apps.iter().map(|a| a.disk_rate()).fold(0.0, f64::max);
    // 调用方保证 has_cpu 时 0.5 <= dt <= 120；归一化与 EMA 都按真实间隔，
    // 上限放到 120s 与 has_cpu 窗口一致，避免 30~120s 帧阈值被低估成过敏感
    let dt = dt.clamp(0.5, 120.0);
    let alpha10 = 1.0 - (-dt / 10.0).exp();
    let alpha60 = 1.0 - (-dt / 60.0).exp();
    let alpha300 = 1.0 - (-dt / 300.0).exp();
    let mut out: Vec<(f64, SuspectApp)> = Vec::new();

    for a in apps {
        if !is_suspect_eligible(&a.name) {
            continue;
        }
        let tr = tracks.entry(a.name.clone()).or_default();
        tr.ema10 += (a.cpu - tr.ema10) * alpha10;
        tr.ema60 += (a.cpu - tr.ema60) * alpha60;
        tr.ema300 += (a.cpu - tr.ema300) * alpha300;

        let peak_cpu = peak.filter(|p| p.key == a.name).map_or(0.0, |p| p.cpu);
        // 主因：占有 CPU / 内存 / 磁盘的直接证据，可独立触发嫌疑
        let mut primary: Vec<(f64, SuspectReason, String)> = Vec::new();
        // 辅助线索：正常事件驱动也可能出现，只用于补充主因，不能独立上屏
        let mut secondary: Vec<(f64, SuspectReason, String)> = Vec::new();
        if tr.ema60 >= SUSPECT_CPU_SUSTAIN || (tr.ema10 >= SUSPECT_CPU_FLOOR && sys_pressure) {
            primary.push((
                3.0,
                SuspectReason::SustainedCpu,
                format!("{:.0}", tr.ema60.max(tr.ema10)),
            ));
        }
        // 峰值由三态状态机统一做连续 2 帧确认，避免编译/启动单帧误报
        if peak_cpu >= SUSPECT_PEAK_FLOOR {
            primary.push((2.0, SuspectReason::PeakCpu, format!("{:.0}", peak_cpu)));
        }
        // 非 CPU 理由统一受系统压力门控，减少跨机型误报
        // 阈值按 5s 标定，按实际采样间隔线性归一化，避免降频到 10s 后灵敏度翻倍
        if sys_pressure {
            let scale = dt / 5.0;
            let page_floor = sys.page_floor(dt);
            if a.pageins_delta as f64 >= page_floor {
                primary.push((2.0, SuspectReason::PageThrash, a.pageins_delta.to_string()));
            }
            if (a.threadnum_delta as f64) >= SUSPECT_THREAD_FLOOR as f64 * scale
                && a.numrunning <= 2
            {
                secondary.push((
                    1.0,
                    SuspectReason::ThreadStorm,
                    format!("+{}", a.threadnum_delta),
                ));
            }
            if (a.csw_delta as f64) >= SUSPECT_CSW_FLOOR as f64 * scale && a.cpu < 10.0 {
                secondary.push((1.0, SuspectReason::Blocked, a.csw_delta.to_string()));
            }
        }
        let disk = a.disk_rate();
        if disk >= SUSPECT_DISK_FLOOR
            && disk >= max_disk * 0.5
            && (sys_pressure || total_disk >= SUSPECT_DISK_SYS_FLOOR)
        {
            primary.push((2.0, SuspectReason::DiskIo, human_rate(disk)));
        }
        if a.throttled_procs > 0 {
            secondary.push((1.0, SuspectReason::Throttled, String::new()));
        }
        let mut cands = primary;
        if !cands.is_empty() {
            cands.extend(secondary);
        }
        cands.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
        cands.truncate(2); // 主因优先，最多附带 1 条辅助线索
        let score: f64 =
            cands.iter().map(|c| c.0).sum::<f64>() + tr.ema10 / 100.0 + tr.ema300 / 200.0;
        let reasons: Vec<_> = cands.into_iter().map(|(_, r, v)| (r, v)).collect();

        // 三态迁移 + 迟滞
        match tr.state {
            SuspectState::Inactive | SuspectState::Pending => {
                if !reasons.is_empty() {
                    tr.state = SuspectState::Pending;
                    tr.pending_ticks += 1;
                    if tr.pending_ticks >= SUSPECT_FIRE_TICKS {
                        tr.state = SuspectState::Firing;
                        tr.clear_ticks = 0;
                    }
                } else {
                    tr.state = SuspectState::Inactive;
                    tr.pending_ticks = 0;
                }
            }
            SuspectState::Firing => {
                if reasons.is_empty() {
                    tr.clear_ticks += 1;
                    if tr.clear_ticks >= SUSPECT_CLEAR_TICKS {
                        tr.state = SuspectState::Inactive;
                        tr.clear_ticks = 0;
                        tr.pending_ticks = 0;
                    }
                } else {
                    tr.clear_ticks = 0;
                }
            }
        }
        if tr.state == SuspectState::Firing {
            // 冷却只抑制理由文本重复刷新，不隐藏持续中的嫌疑应用
            let kinds: Vec<SuspectReason> = reasons.iter().map(|(r, _)| *r).collect();
            let prev_kinds: Vec<SuspectReason> = tr.reasons.iter().map(|(r, _)| *r).collect();
            let fresh = tr
                .last_alert
                .is_none_or(|t| now.duration_since(t) >= SUSPECT_ALERT_INTERVAL);
            // 迟滞清除期间本轮可能无理由，保留上一轮理由，不输出「App — 」空串
            if !reasons.is_empty() && (fresh || kinds != prev_kinds || tr.reasons.is_empty()) {
                tr.reasons = reasons;
                tr.last_alert = Some(now);
            }
            out.push((
                score,
                SuspectApp {
                    name: a.name.clone(),
                    display: a.display_or_name().to_string(),
                    reasons: tr.reasons.clone(),
                },
            ));
        }
    }
    tracks.retain(|k, _| apps.iter().any(|a| &a.name == k));
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(SUSPECT_MAX);
    out.into_iter().map(|(_, s)| s).collect()
}

// 系统/后台明细行：按 CPU 降序展示 Top N 个无 .app 归属的进程
#[derive(Clone, Debug)]
pub struct ProcRow {
    pub comm: String,
    pub pid: i32,
    pub cpu: f64,
    pub mem_kb: u64,
}

// 轮播候选：身份用内部名（不随语言变化），显示名走本地化
#[derive(Clone, Debug)]
pub struct RotateCandidate {
    pub key: String,
    pub display: String,
    pub cpu: f64,
}

// 状态栏轮播视图：由 Rotator 计算，Snapshot / title_size / tooltip 直接消费
#[derive(Clone, Debug)]
pub struct RotationView {
    pub current: Option<RotateCandidate>,
    pub candidates: Vec<RotateCandidate>,
    pub font_size: f64,
}

// 轮播候选门槛（单核百分比口径）：绝对下限 + 相对最高应用 1/4 + 2.5pp 滞回
const ROTATE_MIN_CPU: f64 = 5.0;
const ROTATE_REL_RATIO: f64 = 0.25;
const ROTATE_HYSTERESIS: f64 = 2.5;
const ROTATE_MIN_HOLD: u32 = 2; // 新成员最短停留采样拍数
const ROTATE_MAX_CANDIDATES: usize = 3;

// SYSTEM_APP 是中文内部聚合名；把它的显示名设为当前语言，
// 与菜单汇总区（Msg::SystemBackground）同源，避免轮播 / tooltip 在英文界面露出中文
fn localize_system(system: &mut Option<AppStat>, lang: Lang) {
    if let Some(s) = system.as_mut() {
        s.display_name = tr(lang, Msg::SystemBackground).to_string();
    }
}

// 纯筛选：现有成员优先（滞回 + 最短停留），空位由达标新候选按 CPU 降序填补。
// 系统/后台与其余应用同台竞争，不设特例；全部不达标时退化为最高 1 个。
pub(crate) fn select_rotate_candidates(
    apps: &[AppStat],
    system: Option<&AppStat>,
    ages: &mut HashMap<String, u32>,
) -> Vec<RotateCandidate> {
    let mut pool: Vec<&AppStat> = apps.iter().collect();
    if let Some(s) = system {
        pool.push(s);
    }
    pool.sort_by(|a, b| {
        b.cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let max_cpu = pool.first().map_or(0.0, |a| a.cpu);
    let gate = ROTATE_MIN_CPU.max(max_cpu * ROTATE_REL_RATIO);
    let stay_gate = (gate - ROTATE_HYSTERESIS).max(0.0);

    let mut selected: Vec<&AppStat> = Vec::with_capacity(ROTATE_MAX_CANDIDATES);
    let mut next_ages: HashMap<String, u32> = HashMap::new();

    // 阶段 1：现有成员优先，避免被新进候选挤掉
    for a in &pool {
        if selected.len() >= ROTATE_MAX_CANDIDATES {
            break;
        }
        if let Some(&age) = ages.get(&a.name) {
            if a.cpu >= stay_gate || age < ROTATE_MIN_HOLD {
                next_ages.insert(a.name.clone(), age.saturating_add(1));
                selected.push(a);
            }
        }
    }
    // 阶段 2：新候选按进入门槛竞争空位
    for a in &pool {
        if selected.len() >= ROTATE_MAX_CANDIDATES {
            break;
        }
        if !ages.contains_key(&a.name) && a.cpu >= gate {
            next_ages.insert(a.name.clone(), 1);
            selected.push(a);
        }
    }
    if selected.is_empty() {
        // 启动首帧全为 0% 时不上屏，交给 title_size 显示「采集中…」
        if let Some(top) = pool.first().filter(|a| a.cpu > 0.0) {
            let age = ages.get(&top.name).copied().unwrap_or(0);
            next_ages.insert(top.name.clone(), age.saturating_add(1));
            selected.push(top);
        }
    }
    *ages = next_ages;
    selected
        .into_iter()
        .map(|a| RotateCandidate {
            key: a.name.clone(),
            display: a.display_or_name().to_string(),
            cpu: a.cpu,
        })
        .collect()
}

// 身份轮播状态机：候选集合按应用名维护有序队列，新成员入队尾、退出出队；
// 只有当前项退出或停留满 interval 才切换，与采样周期解耦。
// 字号按当前展示项单独测定，不受同批其他候选牵连。
pub struct Rotator {
    order: Vec<String>,
    current: Option<String>,
    member_age: HashMap<String, u32>,
    last_advance: Option<Instant>,
}

impl Rotator {
    pub fn new() -> Self {
        Self {
            order: Vec::new(),
            current: None,
            member_age: HashMap::new(),
            last_advance: None,
        }
    }

    // 每轮采样：更新候选身份队列与当前项
    pub fn update(
        &mut self,
        now: Instant,
        apps: &[AppStat],
        system: Option<&AppStat>,
    ) -> Vec<RotateCandidate> {
        let candidates = select_rotate_candidates(apps, system, &mut self.member_age);
        let keys: HashSet<&str> = candidates.iter().map(|c| c.key.as_str()).collect();
        self.order.retain(|k| keys.contains(k.as_str()));
        for c in &candidates {
            if !self.order.contains(&c.key) {
                self.order.push(c.key.clone());
            }
        }
        if self
            .current
            .as_ref()
            .is_none_or(|cur| !keys.contains(cur.as_str()))
        {
            self.current = self.order.first().cloned();
            self.last_advance = Some(now);
        }
        candidates
    }

    // 按轮播间隔推进身份游标；间隔未到不切换
    pub fn advance(&mut self, now: Instant, interval: Duration) {
        if self.order.len() < 2 {
            self.last_advance = Some(now);
            return;
        }
        let due = self
            .last_advance
            .is_none_or(|t| now.duration_since(t) >= interval);
        if !due {
            return;
        }
        let next = match self
            .current
            .as_ref()
            .and_then(|cur| self.order.iter().position(|k| k == cur))
        {
            Some(i) => self.order[(i + 1) % self.order.len()].clone(),
            None => self.order[0].clone(),
        };
        self.current = Some(next);
        self.last_advance = Some(now);
    }

    pub fn view(&self, candidates: &[RotateCandidate]) -> RotationView {
        let mut ordered = Vec::with_capacity(candidates.len());
        for key in &self.order {
            if let Some(c) = candidates.iter().find(|c| c.key == *key) {
                ordered.push(c.clone());
            }
        }
        let current = self
            .current
            .as_ref()
            .and_then(|key| ordered.iter().find(|c| &c.key == key).cloned());
        // 字号只取决于当前展示项：同一应用的字号恒定，不会被同批长名字候选拖小
        let font_size = current.as_ref().map_or(layout::STATUS_FONT_SIZE_MAX, |c| {
            objc::fit_rotation_font_size(&[c.display.as_str()], layout::STATUS_METRICS)
        });
        RotationView {
            current,
            candidates: ordered,
            font_size,
        }
    }
}

pub struct Snapshot {
    pub apps: Vec<AppStat>,
    pub system: Option<AppStat>,
    pub peak: Option<PeakInfo>, // 近 1 分钟峰值应用（无数据或低于阈值时为 None）
    pub total_procs: usize,
    pub has_cpu: bool,
    pub mem: MemInfo,
    pub batt: crate::battery::BatteryInfo,
    pub storage: crate::storage::StorageInfo,
    pub sys_cpu: f64,               // 整机 CPU 使用率（0..100，RunCat 口径）
    pub rotation: RotationView,     // 状态栏轮播视图（身份队列 + 统一字号）
    pub system_procs: Vec<ProcRow>, // 「系统/后台」明细进程（Top N，按 CPU 降序）
    pub system_proc_count: usize,   // 「系统/后台」进程总数（截断前）
    pub suspects: Vec<SuspectApp>,  // 卡顿嫌疑应用（Top N 归因）
    pub verdict_override: Option<(String, String)>, // 突发窗口事后归因（复用 LagVerdict 行）
    pub settings: config::Settings, // 采样时的界面配置（看板开关、语言）
}

// 菜单行模型：渲染与菜单解耦，不再用字符串前缀/sentinel 编码语义
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    OpenActivity,
    QuitSelf,
}

pub enum Row {
    Header(String), // 表头（菜单用自定义 view；文本仅供 --dump）
    Sep,
    App {
        idx: usize,
        text: String,
    }, // idx → Snapshot.apps
    Mem(String),           // 三栏看板行（内存/电池/存储）
    SystemSummary(String), // 「系统/后台」汇总行（带可展开的进程详情子菜单）
    Totals(String),        // 合计行（用户应用合计 / 整机负载，可按设置隐藏）
    LagHeading(String),    // 卡顿分析标题（可按设置隐藏）
    SuspectSlot {
        hidden: bool,
        text: String,
        tooltip: String,
    }, // 卡顿分析槽位行（ⓘ + 悬停说明）
    LagVerdict {
        hidden: bool,
        text: String,
        tooltip: String,
    }, // 一句话卡顿结论（App — 主因 · 建议动作），恒定存在、无结论时隐藏
    Text(String),          // 普通等宽行
    Settings(&'static str), // 设置子菜单入口（内容由 menu.rs 构建）
    Action {
        text: String,
        action: RowAction,
    },
}

impl Row {
    pub fn text(&self) -> &str {
        match self {
            Row::Header(t)
            | Row::App { text: t, .. }
            | Row::Mem(t)
            | Row::SystemSummary(t)
            | Row::Totals(t)
            | Row::LagHeading(t)
            | Row::SuspectSlot { text: t, .. }
            | Row::LagVerdict { text: t, .. }
            | Row::Text(t) => t,
            Row::Settings(t) => t,
            Row::Action { text, .. } => text.as_str(),
            Row::Sep => "",
        }
    }
}

struct Prev {
    cpu_ns: u64,
    mem_kb: u64,
    io_read: u64,
    io_write: u64,
    // None 表示暂无 taskinfo 基线；show_lag_analysis 关闭期间清为 None，
    // 重开后首帧只重建基线、不求差分，避免把关闭期累计值算作单帧增量
    pageins: Option<u64>,
    csw: Option<u64>,
    threadnum: Option<u64>,
    at: Instant,
    start_abstime: u64, // 进程启动时间：用于检测 PID 复用
}

// 单次 rusage 取回的基础进程样本，按需补充 taskinfo 与 bsd 信息
#[derive(Default)]
struct ProcSample {
    cpu_ns: u64,
    mem_kb: u64,
    io_read: u64,
    io_write: u64,
    task: Option<crate::procinfo::TaskInfo>,
    bsd: Option<crate::procinfo::ProcBsdInfo>,
    start_abstime: u64,
    task_collected: bool, // 本轮是否已尝试采集 taskinfo，与 meta 解析/bsd 读取解耦
}

// rusage 失败时的兜底样本：沿用上一轮 CPU/内存/IO 基线（差分为 0）。
// 调用方保持旧 Prev（含旧 at）不变，下轮按真实间隔求平均，避免 IO 基线清零造成尖峰
fn carry_over(prev: &Prev) -> ProcSample {
    ProcSample {
        cpu_ns: prev.cpu_ns,
        mem_kb: prev.mem_kb,
        io_read: prev.io_read,
        io_write: prev.io_write,
        task: None,
        bsd: None,
        start_abstime: prev.start_abstime,
        task_collected: false,
    }
}

// 本轮是否应为该 pid 采集 taskinfo：只由本轮是否已采与 rusage 是否成功决定，
// 不耦合 meta 解析（未解析 meta 时 bsd 已被填充，不能因此跳过首份 taskinfo 基线）
fn should_collect_task(pid: i32, sample: &ProcSample, carried: &HashSet<i32>, app: &str) -> bool {
    !sample.task_collected && !carried.contains(&pid) && is_suspect_eligible(app)
}

// 更新 Prev 的 taskinfo 基线：本轮采过但读取失败时保留旧基线，避免误清；
// show_lag_analysis 关闭期间（未采集）清空基线，重开首帧只重建、不求差分
fn prev_task_baselines(
    task: Option<crate::procinfo::TaskInfo>,
    collected: bool,
    prev: Option<&Prev>,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    match task {
        Some(t) => (Some(t.pageins), Some(t.csw), Some(t.threadnum)),
        None if collected => prev
            .map(|p| (p.pageins, p.csw, p.threadnum))
            .unwrap_or((None, None, None)),
        None => (None, None, None),
    }
}

pub struct Aggregator {
    meta: HashMap<i32, ProcMeta>,
    prev: HashMap<i32, Prev>,
    last_sample: Option<Instant>,
    host_cpu: sysload::HostCpu,
    rot: Rotator,                                  // 状态栏身份轮播状态机
    last_rotation: Option<RotationView>,           // 上一轮有效轮播视图（异常帧保留）
    peak: PeakWindow,                              // 近 1 分钟峰值滚动窗口
    suspect_tracks: HashMap<String, SuspectTrack>, // 卡顿三态状态机 + 多窗口 EMA
    pids: Vec<i32>,                                // 跨轮复用的 pid 缓冲，避免每轮分配
    samples: HashMap<i32, ProcSample>, // 跨轮复用的进程样本表，避免每轮分配/清零大哈希表与触发冷页缺页
}

impl Aggregator {
    pub fn new() -> Self {
        Self {
            meta: HashMap::new(),
            prev: HashMap::new(),
            last_sample: None,
            host_cpu: sysload::HostCpu::new(),
            rot: Rotator::new(),
            last_rotation: None,
            peak: PeakWindow::new(),
            suspect_tracks: HashMap::new(),
            pids: Vec::new(),
            samples: HashMap::new(),
        }
    }

    // 状态栏轮播推进：仅在菜单未展开时由 tick() 调用，按可配间隔推进身份游标
    pub fn advance_rotation(&mut self, now: Instant, interval: Duration) {
        self.rot.advance(now, interval);
    }

    // 复用传入缓冲填充当前 pid 列表：稳态只调一次 proc_listallpids（原实现先空查长度再实取，每轮多一次 syscall）；
    // 仅当返回条数填满整个缓冲（可能被截断）时才翻倍扩容重试
    fn fill_pids(buf: &mut Vec<i32>) {
        let mut target_cap = buf.capacity().max(1024);
        loop {
            buf.resize(target_cap, 0);
            let count = unsafe {
                proc_listallpids(
                    buf.as_mut_ptr() as *mut c_void,
                    (target_cap * std::mem::size_of::<i32>()) as i32,
                )
            };
            if count <= 0 {
                buf.clear();
                return;
            }
            let n = count as usize;
            if n < target_cap {
                buf.truncate(n);
                return;
            }
            target_cap *= 2;
        }
    }

    pub(crate) fn get_path(pid: i32) -> String {
        crate::procinfo::read_path(pid)
    }

    // 单次 rusage 取齐 CPU 时间(ns)、内存(KB)与磁盘累计字节；
    // 内存口径对齐活动监视器「内存」列：ri_phys_footprint（含已压缩/换出的内存），
    // 拿不到 footprint 时回退常驻集 ri_resident_size
    fn get_rusage(pid: i32) -> Option<ProcSample> {
        let mut info = RusageInfoV3::default();
        let ret =
            unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V3, &mut info as *mut _ as *mut c_void) };
        if ret != 0 {
            return None;
        }
        Some(ProcSample {
            cpu_ns: info.ri_user_time.saturating_add(info.ri_system_time),
            mem_kb: memory_kb(info.ri_phys_footprint, info.ri_resident_size / 1024),
            io_read: info.ri_diskio_bytesread,
            io_write: info.ri_diskio_byteswritten,
            task: None,
            bsd: None,
            start_abstime: info.ri_proc_start_abstime,
            task_collected: false,
        })
    }

    // 返回可执行文件路径所属的 .app bundle 完整路径；末尾段是 .app 本身不算应用
    pub(crate) fn bundle_from_path(path: &str) -> Option<&str> {
        let mut end = path.len();
        let mut first = true;
        for part in path.split('/').filter(|p| !p.is_empty()).rev() {
            if !first && part.ends_with(".app") {
                return path.get(..end);
            }
            first = false;
            end = end.checked_sub(part.len() + 1)?;
        }
        None
    }

    // 归属应用：从自身向上找父进程链，最终归属链上最外层的用户应用（如 WorkBuddy 拉起的
    // 独立 Computer Use.app 归到 WorkBuddy）；自身不是应用时向上找最近的应用
    // 仅测试用包装：采样主循环走复用 scratch 的 resolve_app_with
    #[cfg(test)]
    fn resolve_app(&self, pid: i32) -> String {
        let mut seen = Vec::new();
        Self::resolve_app_with(&self.meta, pid, &mut seen).to_string()
    }

    // 复用调用方传入的 scratch 数组，避免每 pid 每次采样都新建集合；
    // 父进程链通常只有 2~4 层，小 Vec 的 contains 线性扫比 HashSet 的哈希插入/查询便宜得多。
    // 只借用 meta 而非整个 Aggregator，使返回 &str 与采样中的 prev 更新互不冲突
    fn resolve_app_with<'a>(
        meta: &'a HashMap<i32, ProcMeta>,
        pid: i32,
        seen: &mut Vec<i32>,
    ) -> &'a str {
        seen.clear();
        let mut current = pid;
        let mut app: Option<&str> = None;
        while !seen.contains(&current) {
            seen.push(current);
            match meta.get(&current) {
                Some(m) if m.app != SYSTEM_APP => {
                    app = Some(m.app.as_str());
                    current = m.ppid;
                }
                Some(m) if app.is_none() => current = m.ppid,
                _ => break,
            }
        }
        app.unwrap_or(SYSTEM_APP)
    }

    pub fn sample(&mut self) -> Snapshot {
        let cfg = config::settings();
        let collect_task = cfg.show_lag_analysis;
        let collect_system_procs = cfg.show_totals;
        let mut pids = std::mem::take(&mut self.pids);
        Self::fill_pids(&mut pids);
        let pid_count = pids.len();
        let now = Instant::now();
        let net = netinfo::read();
        let mut samples = std::mem::take(&mut self.samples);
        samples.clear();
        // 本轮 rusage 失败、沿用旧基线的 pid：不刷新 Prev，下轮按真实间隔求平均
        let mut carried: HashSet<i32> = HashSet::new();

        for &pid in &pids {
            let mut sample = match Self::get_rusage(pid) {
                Some(s) => s,
                // 首次就失败（无权读取的 root 进程、进程刚退出等）则跳过本轮，不把 0 计入合计
                None => match self.prev.get(&pid) {
                    Some(prev) => {
                        carried.insert(pid);
                        carry_over(prev)
                    }
                    None => continue,
                },
            };
            // PID 复用：起始时间变化说明旧进程已退出，丢弃旧归属与 CPU/IO 基线，
            // 本轮按新进程重新解析元数据并计 0，避免继承旧进程名称与旧基线尖峰
            let prev_start = self.prev.get(&pid).map(|p| p.start_abstime);
            let meta_start = self.meta.get(&pid).map_or(0, |m| m.start_abstime);
            if pid_reused(prev_start, meta_start, sample.start_abstime) {
                self.prev.remove(&pid);
                self.meta.remove(&pid);
            }
            // 首次解析或此前解析失败时本轮强制重解析；
            // 单次 SHORTBSDINFO 同时取 ppid 与节流标志，避免与 is_throttled 重复 syscall
            if self.meta.get(&pid).is_none_or(|m| !m.resolved) {
                let bsd = crate::procinfo::read_bsd_info(pid);
                let path = Self::get_path(pid);
                self.meta.insert(
                    pid,
                    parse_proc_meta(bsd.map(|b| b.ppid), &path, sample.start_abstime),
                );
                sample.bsd = bsd;
            }
            samples.insert(pid, sample);
        }

        self.meta.retain(|pid, _| samples.contains_key(pid));
        self.prev.retain(|pid, _| samples.contains_key(pid));

        // 卡顿分析辅助信号只服务非系统应用（evaluate_suspects 跳过系统/后台与 X-Monitor），
        // 因此仅对归因候选 pid 读取 TASKINFO/节流标志，省去约 700 个系统进程的重复 syscall
        let mut scratch: Vec<i32> = Vec::new();
        // 本轮每个 pid 的归属只解析一次，供 taskinfo 筛选与聚合循环共享
        let mut resolved_apps: HashMap<i32, &str> = HashMap::with_capacity(samples.len());
        for &pid in samples.keys() {
            resolved_apps.insert(pid, Self::resolve_app_with(&self.meta, pid, &mut scratch));
        }
        if collect_task {
            let eligible: Vec<i32> = samples
                .iter()
                .filter(|(&pid, s)| should_collect_task(pid, s, &carried, resolved_apps[&pid]))
                .map(|(&pid, _)| pid)
                .collect();
            for pid in eligible {
                if let Some(s) = samples.get_mut(&pid) {
                    s.task = crate::procinfo::read_task_info(pid);
                    // 新解析 meta 时本轮已读过 bsd，避免同 pid 重复 syscall
                    if s.bsd.is_none() {
                        s.bsd = crate::procinfo::read_bsd_info(pid);
                    }
                    s.task_collected = true;
                }
            }
        }

        let dt = self
            .last_sample
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        let has_cpu = (0.5..=120.0).contains(&dt);
        self.last_sample = Some(now);

        // 一次遍历建 app → 最小主进程 pid 映射（仅本轮存活且解析成功、
        // ppid==1 且非 Helper bundle 进程中取最小），避免每个新 app 分组时都全量扫一遍 meta
        // value 为 (主进程 PID, bundle 路径)，图标取主进程所属 bundle
        let mut main_pids: HashMap<&str, (i32, &str)> = HashMap::new();
        for (&pid, m) in &self.meta {
            if samples.contains_key(&pid)
                && m.resolved
                && m.ppid == 1
                && !crate::appmeta::is_helper_bundle(&m.bundle)
            {
                main_pids
                    .entry(m.app.as_str())
                    .and_modify(|(p, b)| {
                        if pid < *p {
                            *p = pid;
                            *b = m.bundle.as_str();
                        }
                    })
                    .or_insert((pid, m.bundle.as_str()));
            }
        }

        // 聚合中间态：tops 先存 pid，排序截断后只对入选的 3 个进程取 comm
        struct GroupAcc {
            stat: AppStat,
            tops: Vec<(f64, u64, i32)>,
        }
        let mut groups: HashMap<&str, GroupAcc> = HashMap::new();
        // 同 app 的兜底 bundle：(是否 Helper, 路径)，按元组序选非 Helper 且路径字典序最小者
        let mut fallback_bundles: HashMap<&str, (bool, &str)> = HashMap::new();
        // 先按 (cpu, mem_kb, pid) 收集系统进程，排序截断后再取 comm，避免 ~700 次无用 clone
        let mut system_procs: Vec<(f64, u64, i32)> = Vec::new();
        for (&pid, sample) in &samples {
            let ProcSample {
                cpu_ns,
                mem_kb,
                io_read,
                io_write,
                task,
                bsd,
                task_collected,
                ..
                // start_abstime 仅用于上一轮基线比较，聚合阶段不使用
            } = *sample;
            let app = resolved_apps[&pid];
            let is_system = app == SYSTEM_APP;
            let g = groups.entry(app).or_insert_with(|| {
                let (main_pid, bundle) = main_pids.get(app).copied().unwrap_or((0, ""));
                GroupAcc {
                    stat: AppStat {
                        name: app.to_string(),
                        display_name: String::new(),
                        icon_path: bundle.to_string(),
                        cpu: 0.0,
                        mem_kb: 0,
                        count: 0,
                        main_pid,
                        tops: Vec::with_capacity(TOPS_PER_APP),
                        io_rate: 0.0,
                        net_rate: 0.0,
                        pageins_delta: 0,
                        csw_delta: 0,
                        threadnum_delta: 0,
                        numrunning: 0,
                        throttled_procs: 0,
                    },
                    tops: Vec::new(),
                }
            });
            // 收集同 app 的确定性兜底 bundle（非 Helper 优先，路径字典序破平）
            if let Some(m) = self.meta.get(&pid) {
                let candidate = m.bundle.as_str();
                if !candidate.is_empty() {
                    let rank = (crate::appmeta::is_helper_bundle(candidate), candidate);
                    fallback_bundles
                        .entry(app)
                        .and_modify(|cur| {
                            if rank < *cur {
                                *cur = rank;
                            }
                        })
                        .or_insert(rank);
                }
            }
            g.stat.mem_kb += mem_kb;
            g.stat.count += 1;
            let mut cpu = 0.0;
            let mut read_rate = 0.0;
            let mut write_rate = 0.0;
            if has_cpu {
                if let Some(prev) = self.prev.get(&pid) {
                    let local_dt = now.duration_since(prev.at).as_secs_f64();
                    if local_dt > 0.1 {
                        if cpu_ns >= prev.cpu_ns {
                            cpu = (cpu_ns - prev.cpu_ns) as f64 / 1e9 / local_dt * 100.0;
                        }
                        if io_read >= prev.io_read {
                            read_rate = (io_read - prev.io_read) as f64 / local_dt;
                        }
                        if io_write >= prev.io_write {
                            write_rate = (io_write - prev.io_write) as f64 / local_dt;
                        }
                    }
                }
            }
            // taskinfo 累积计数差分（首次无基线或本轮读取失败时差分为 0，不误报）
            let mut pageins_delta = 0u64;
            let mut csw_delta = 0u64;
            let mut threadnum_delta = 0i64;
            let mut numrunning = 0u64;
            // 与 CPU/IO 差分合并为同一次 self.prev 查询；异常帧（睡眠唤醒/长停顿）由外层 has_cpu 跳过
            if has_cpu {
                if let Some(prev) = self.prev.get(&pid) {
                    if let Some(t) = task {
                        numrunning = t.numrunning;
                        if let Some(p) = prev.pageins {
                            pageins_delta = t.pageins.saturating_sub(p);
                        }
                        if let Some(p) = prev.csw {
                            csw_delta = t.csw.saturating_sub(p);
                        }
                        if let Some(p) = prev.threadnum {
                            threadnum_delta = t.threadnum as i64 - p as i64;
                        }
                    }
                }
            }
            // 网络速率为 netinfo 每秒差分好的 B/s（进出合计），直接取用
            let (net_in_rate, net_out_rate) = net.get(&pid).copied().unwrap_or((0.0, 0.0));
            g.stat.cpu += cpu;
            g.stat.pageins_delta += pageins_delta;
            g.stat.csw_delta += csw_delta;
            g.stat.threadnum_delta += threadnum_delta;
            g.stat.numrunning += numrunning;
            if bsd.is_some_and(|b| b.throttled) {
                g.stat.throttled_procs += 1;
            }
            g.stat.io_rate += read_rate + write_rate;
            g.stat.net_rate += net_in_rate + net_out_rate;
            // 只维护长度 <=TOPS_PER_APP 的有序 Top3：组内几十上百个进程不再全部进 Vec 后全量排序
            let pos = g
                .tops
                .iter()
                .position(|t| cpu > t.0)
                .unwrap_or(g.tops.len());
            if pos < TOPS_PER_APP {
                g.tops.insert(pos, (cpu, mem_kb, pid));
                g.tops.truncate(TOPS_PER_APP);
            }
            if is_system && collect_system_procs {
                system_procs.push((cpu, mem_kb, pid));
            }
            // 沿用旧基线的 pid 保留原 Prev（含旧 at），正常样本才刷新基线
            if !carried.contains(&pid) {
                let (pageins, csw, threadnum) =
                    prev_task_baselines(task, task_collected, self.prev.get(&pid));
                self.prev.insert(
                    pid,
                    Prev {
                        cpu_ns,
                        mem_kb,
                        io_read,
                        io_write,
                        pageins,
                        csw,
                        threadnum,
                        at: now,
                        start_abstime: sample.start_abstime,
                    },
                );
            }
        }

        // 主进程未解析或其 bundle 为 Helper 时，套用确定性兜底 bundle，消除 HashMap 迭代顺序影响
        for (app, g) in &mut groups {
            if g.stat.icon_path.is_empty() || crate::appmeta::is_helper_bundle(&g.stat.icon_path) {
                if let Some((_, bundle)) = fallback_bundles.get(*app) {
                    g.stat.icon_path = (*bundle).to_string();
                }
            }
        }

        // tops 排序截断后再查 meta 取 comm，避免每个 pid 每轮都 clone 一次
        let lang = cfg.lang;
        let mut ranked: Vec<AppStat> = Vec::with_capacity(groups.len());
        for (_, mut g) in groups {
            // g.tops 在聚合时已按 CPU 降序维护为 Top3，无需再排序截断
            g.stat.tops = g
                .tops
                .into_iter()
                .map(|(cpu, mem_kb, pid)| {
                    let comm = self
                        .meta
                        .get(&pid)
                        .map(|m| m.comm.clone())
                        .unwrap_or_default();
                    (cpu, mem_kb, pid, comm)
                })
                .collect();
            g.stat.display_name =
                crate::appmeta::display_name(&g.stat.icon_path, lang, &g.stat.name);
            ranked.push(g.stat);
        }
        sort_apps(&mut ranked);
        let mut system = ranked
            .iter()
            .position(|a| a.name == SYSTEM_APP)
            .map(|i| ranked.remove(i));
        localize_system(&mut system, lang);
        // 峰值窗口在 system 移出之后记录，避免「系统/后台」挤占应用峰值
        let peak = if has_cpu {
            self.peak.record(now, &ranked)
        } else {
            None
        };
        let sys_proc_cmp = |a: &(f64, u64, i32), b: &(f64, u64, i32)| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        };
        let system_proc_count = system_procs.len();
        // 系统进程常有数百个但只取 Top 20：先线性分区选出前 N 个，只对前 N 个排序，省掉全量 O(n log n) 排序
        if system_procs.len() > layout::SYSTEM_PROC_ROWS {
            system_procs.select_nth_unstable_by(layout::SYSTEM_PROC_ROWS, sys_proc_cmp);
            system_procs.truncate(layout::SYSTEM_PROC_ROWS);
        }
        system_procs.sort_by(sys_proc_cmp);
        let system_procs = system_procs
            .into_iter()
            .map(|(cpu, mem_kb, pid)| ProcRow {
                comm: self
                    .meta
                    .get(&pid)
                    .map(|m| m.comm.clone())
                    .unwrap_or_default(),
                pid,
                cpu,
                mem_kb,
            })
            .collect();
        let mem = meminfo::read();
        // 整机 CPU 使用率（决定状态栏指示点闪烁频率）
        let sys_cpu = self.host_cpu.usage();
        let suspects = if has_cpu && cfg.show_lag_analysis {
            let sys = SysSignal {
                mem: &mem,
                load5: crate::procinfo::load_avg().map(|(_, l5, _)| l5),
                disk_rate: system.as_ref().map_or(0.0, AppStat::disk_rate),
            };
            evaluate_suspects(
                &ranked,
                peak.as_ref(),
                &sys,
                dt,
                now,
                &mut self.suspect_tracks,
            )
        } else {
            Vec::new()
        };
        let rotation = if has_cpu {
            let candidates = self.rot.update(now, &ranked, system.as_ref());
            let view = self.rot.view(&candidates);
            self.last_rotation = Some(view.clone());
            view
        } else {
            // 异常帧保留上一轮轮播视图，不把全 0 CPU 喂给候选筛选导致队列清空
            self.last_rotation
                .clone()
                .unwrap_or_else(|| self.rot.view(&[]))
        };
        self.pids = pids;
        self.samples = samples;
        Snapshot {
            apps: ranked,
            system,
            peak,
            total_procs: pid_count,
            has_cpu,
            mem,
            batt: if cfg.show_battery {
                crate::battery::read()
            } else {
                Default::default()
            },
            storage: if cfg.show_storage {
                crate::storage::read()
            } else {
                Default::default()
            },
            sys_cpu,
            rotation,
            system_procs,
            system_proc_count,
            suspects,
            verdict_override: None,
            settings: config::settings(),
        }
    }

    // 卡顿分析开关变化时清空归因状态机，避免重开后继承旧 EMA
    pub fn clear_suspect_tracks(&mut self) {
        self.suspect_tracks.clear();
    }
}

// 按展开菜单时记录的应用名顺序重排 apps，使行下标与已展开的子菜单保持对应；
// 未在 order 中的应用（新启动的进程）保持原相对顺序排在末尾，不挤动已有行
pub fn apply_app_order(apps: &mut [AppStat], order: &[String]) {
    if order.is_empty() {
        return;
    }
    let mut rank: HashMap<&str, usize> = HashMap::with_capacity(order.len());
    for (i, name) in order.iter().enumerate() {
        rank.insert(name.as_str(), i);
    }
    apps.sort_by_key(|a| rank.get(a.name.as_str()).copied().unwrap_or(usize::MAX));
}

impl Snapshot {
    // 配置变更后立即按新设置重算显示名与看板字段，避免等待下一轮采样才刷新
    pub fn relocalize(&mut self, settings: config::Settings) {
        self.settings = settings;
        let lang = settings.lang;
        for a in &mut self.apps {
            a.display_name = crate::appmeta::display_name(&a.icon_path, lang, &a.name);
        }
        localize_system(&mut self.system, lang);
        // rotation / suspects 缓存了显示名，切语言时同步重算，避免 1s 补采前出现混语言
        let resolve = |key: &str, current: &str, apps: &[AppStat], system: &Option<AppStat>| {
            if let Some(a) = apps.iter().find(|a| a.name == key) {
                return crate::appmeta::display_name(&a.icon_path, lang, &a.name);
            }
            if let Some(s) = system.as_ref().filter(|s| s.name == key) {
                return s.display_or_name().to_string();
            }
            current.to_string()
        };
        if let Some(cur) = self.rotation.current.as_mut() {
            let display = resolve(&cur.key, &cur.display, &self.apps, &self.system);
            cur.display = display;
        }
        // 当前项字号同样按新显示名测定，与 Rotator::view 口径一致
        if let Some(cur) = self.rotation.current.as_ref() {
            self.rotation.font_size =
                objc::fit_rotation_font_size(&[cur.display.as_str()], layout::STATUS_METRICS);
        }
        for c in &mut self.rotation.candidates {
            let display = resolve(&c.key, &c.display, &self.apps, &self.system);
            c.display = display;
        }
        for s in &mut self.suspects {
            let display = resolve(&s.name, &s.display, &self.apps, &self.system);
            s.display = display;
        }
    }

    // 状态栏文本与选定字号（不含圆点；● 由 objc::setup_status_dot 创建的独立 CALayer 绘制）
    pub fn title_size(&self) -> (String, f64) {
        let lang = self.settings.lang;
        if !self.has_cpu {
            let sampling = tr(lang, Msg::Sampling);
            return (
                sampling.to_string(),
                objc::fit_font_size(sampling, layout::STATUS_METRICS),
            );
        }
        match self.settings.status_mode {
            // 轮播模式：身份队列 + 候选集统一字号，切人时字号恒定
            config::StatusMode::Rotate => match self.rotation.current.as_ref() {
                Some(a) => {
                    let suffix = format!(" {:.0}%", a.cpu);
                    (
                        objc::truncate_status_name_at(
                            &a.display,
                            &suffix,
                            self.rotation.font_size,
                            layout::STATUS_METRICS,
                        ),
                        self.rotation.font_size,
                    )
                }
                None => {
                    let sampling = tr(lang, Msg::Sampling);
                    (
                        sampling.to_string(),
                        objc::fit_font_size(sampling, layout::STATUS_METRICS),
                    )
                }
            },
            // 整机 CPU 模式：固定显示整机占用百分比
            config::StatusMode::Cpu => {
                let text = format!("CPU {:.0}%", self.sys_cpu);
                let size = objc::fit_font_size(&text, layout::STATUS_METRICS);
                (text, size)
            }
            // 内存模式：显示「内存 + 压力档位」
            config::StatusMode::Memory => {
                let text = format!(
                    "{} {}",
                    tr(lang, Msg::MemShort),
                    meminfo::level_name(self.mem.pressure_state, self.mem.pressure_free, lang)
                );
                let size = objc::fit_font_size(&text, layout::STATUS_METRICS);
                (text, size)
            }
            // 仅圆点模式：无文本，宽度收窄
            config::StatusMode::Dot => (String::new(), layout::STATUS_FONT_SIZE_MAX),
        }
    }

    // 状态栏项宽度：仅圆点模式收窄为圆点加点击余量，其余模式固定宽
    pub fn status_width(&self) -> f64 {
        match self.settings.status_mode {
            config::StatusMode::Dot => layout::STATUS_WIDTH_DOT,
            _ => layout::STATUS_WIDTH,
        }
    }

    // 状态栏悬停提示：标题 + 每个指标独占一行（CPU / 内存 / 最高应用 / 1 分钟峰值）
    pub fn tooltip_text(&self) -> String {
        let lang = self.settings.lang;
        if !self.has_cpu {
            return format!("X-Monitor · {}", tr(lang, Msg::Sampling));
        }
        let level = meminfo::level_name(self.mem.pressure_state, self.mem.pressure_free, lang);
        let line_cpu = format!("CPU {:.1}%", self.sys_cpu);
        let line_mem = format!(
            "{} {:.1}/{:.1}G ({})",
            tr(lang, Msg::MemShort),
            self.mem.used_gb,
            self.mem.physical_gb,
            level
        );
        // 最高应用必须按 CPU 取最大值：apps 顺序受用户排序偏好影响，不能取首项
        let top_str = match self.apps.iter().max_by(|a, b| {
            a.cpu
                .partial_cmp(&b.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            Some(a) => format!("{} {:.1}%", a.display_or_name(), a.cpu),
            None => "-".to_string(),
        };
        // 按当前界面语言即时解析峰值显示名，避免语言切换后残留旧语言名称
        let peak_str = match &self.peak {
            Some(p) => format!(
                "{} {:.1}%",
                crate::appmeta::display_name(&p.icon_path, lang, &p.key),
                p.cpu
            ),
            None => "-".to_string(),
        };
        let rotate_line = if self.rotation.candidates.is_empty() {
            String::new()
        } else {
            let list = self
                .rotation
                .candidates
                .iter()
                .map(|c| {
                    let item = format!("{} {:.0}%", c.display, c.cpu);
                    if self
                        .rotation
                        .current
                        .as_ref()
                        .is_some_and(|cur| cur.key == c.key)
                    {
                        format!("[{item}]")
                    } else {
                        item
                    }
                })
                .collect::<Vec<_>>()
                .join(" · ");
            format!("\n{}: {}", tr(lang, Msg::StatusRotate), list)
        };
        format!(
            "X-Monitor\n{}\n{}\n{}: {}\n{}: {}{}",
            line_cpu,
            line_mem,
            tr(lang, Msg::TopApp),
            top_str,
            tr(lang, Msg::PeakLabel),
            peak_str,
            rotate_line
        )
    }

    // 仅测试引用：返回状态栏文本（界面走 title_size 同时拿字号）
    #[cfg(test)]
    pub fn title(&self) -> String {
        self.title_size().0
    }
}

// 优先 phys_footprint（与活动监视器同口径），拿不到时回退 resident_size
fn memory_kb(footprint_bytes: u64, resident_kb: u64) -> u64 {
    if footprint_bytes > 0 {
        footprint_bytes / 1024
    } else {
        resident_kb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_from_path_handles_bundle_and_helper() {
        assert_eq!(
            Aggregator::bundle_from_path("/Applications/Safari.app/Contents/MacOS/Safari"),
            Some("/Applications/Safari.app")
        );
        assert_eq!(
            Aggregator::bundle_from_path(
                "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)"
            ),
            Some("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper (Renderer).app")
        );
        assert_eq!(Aggregator::bundle_from_path("/usr/sbin/syslogd"), None);
        // 末尾段是 .app 本身（无下级路径）不算应用
        assert_eq!(Aggregator::bundle_from_path("/Applications/Foo.app"), None);
    }

    #[test]
    fn resolve_app_merges_child_app_into_parent() {
        let mut agg = Aggregator::new();
        let meta = |ppid, app: &str| ProcMeta {
            ppid,
            app: app.to_string(),
            comm: String::new(),
            bundle: String::new(),
            resolved: true,
            start_abstime: 0,
        };
        agg.meta.insert(200, meta(1, "WorkBuddy"));
        agg.meta.insert(300, meta(200, "WorkBuddy Computer Use"));
        agg.meta.insert(301, meta(300, "WorkBuddy Computer Use"));
        agg.meta.insert(400, meta(1, "Safari"));
        agg.meta.insert(500, meta(200, SYSTEM_APP));
        // 子 app 及其子孙都归到父应用
        assert_eq!(agg.resolve_app(300), "WorkBuddy");
        assert_eq!(agg.resolve_app(301), "WorkBuddy");
        // 独立应用不受影响
        assert_eq!(agg.resolve_app(400), "Safari");
        // 非应用进程向上归到父应用
        assert_eq!(agg.resolve_app(500), "WorkBuddy");
        // 找不到任何应用时归入「系统/后台」
        assert_eq!(agg.resolve_app(999), SYSTEM_APP);
    }

    #[test]
    fn truncate_respects_display_width() {
        assert_eq!(crate::render::truncate("abcdefghij", 4), "abcd");
        // 中文按 2 格算：3 个中文宽 6，上限 5 只能放 2 个
        assert_eq!(crate::render::truncate("中文测试", 5), "中文");
        // 中文按 2 格算："ab"(2) + "中"(2) 正好 4
        assert_eq!(crate::render::truncate("ab中文", 4), "ab中");
        assert_eq!(crate::render::truncate("ab中文", 3), "ab");
    }

    #[test]
    fn memory_prefers_footprint_and_falls_back_to_resident() {
        // footprint 字节 → KB，0 时回退 resident_kb
        assert_eq!(memory_kb(1024 * 1024 * 1087, 394 * 1024), 1024 * 1087);
        assert_eq!(memory_kb(0, 394 * 1024), 394 * 1024);
    }

    #[test]
    fn human_formats() {
        assert_eq!(human_mem(512), "512K");
        assert_eq!(human_mem(2048), "2M");
        assert_eq!(human_mem(1024 * 1024 * 3), "3.00G");
        assert_eq!(human_rate(0.0), "·");
        assert_eq!(human_rate(512.0), "512B");
        assert_eq!(human_rate(2048.0), "2K");
        assert_eq!(human_rate(1024.0 * 1024.0 * 1.5), "1.5M");
    }

    #[test]
    fn header_labels_length_matches_columns() {
        let _g = layout::test_layout_lock();
        layout::sync_table_tabs(&[]);
        let labels = header_labels(Lang::Zh);
        assert_eq!(labels.len(), layout::columns().len());
        assert_eq!(labels[0], "应用");
        let cpu = &labels[1];
        assert!(
            cpu == "CPU ↓" || cpu == "CPU ↑",
            "排序列应带方向箭头，实际: {}",
            cpu
        );
        assert_eq!(
            labels[2].trim_end_matches(" ↓").trim_end_matches(" ↑"),
            "内存"
        );
        assert_eq!(
            labels[3].trim_end_matches(" ↓").trim_end_matches(" ↑"),
            "进程"
        );
        assert_eq!(
            labels[4].trim_end_matches(" ↓").trim_end_matches(" ↑"),
            "网络"
        );
        assert_eq!(
            labels[5].trim_end_matches(" ↓").trim_end_matches(" ↑"),
            "磁盘"
        );

        let en = header_labels(Lang::En);
        assert_eq!(en[0], "App");
        assert!(en[1].starts_with("CPU "));
        assert_eq!(en[2].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Mem");
        assert_eq!(en[3].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Proc");
        assert_eq!(en[4].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Net");
        assert_eq!(en[5].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Disk");
    }

    #[test]
    fn proc_meta_requires_ppid_and_path_to_resolve() {
        // ppid 获取失败不再伪造 1：ppid 记 0 且标记未解析（不参与 main_pids，下轮重试）
        let m = parse_proc_meta(None, "/Applications/Safari.app/Contents/MacOS/Safari", 0);
        assert_eq!(m.ppid, 0);
        assert!(!m.resolved);
        assert_eq!(m.app, "Safari");
        // 路径为空（刚 fork/exec 的竞态）也算未解析
        let m = parse_proc_meta(Some(1), "", 0);
        assert_eq!(m.ppid, 1);
        assert!(!m.resolved);
        assert_eq!(m.comm, "");
        assert_eq!(m.app, SYSTEM_APP);
        // ppid 与路径都拿到才算解析成功，comm 取路径末段
        let m = parse_proc_meta(
            Some(1),
            "/Applications/Safari.app/Contents/MacOS/Safari",
            42,
        );
        assert_eq!(m.start_abstime, 42);
        assert!(m.resolved);
        assert_eq!(m.ppid, 1);
        assert_eq!(m.comm, "Safari");
        assert_eq!(m.app, "Safari");
    }

    #[test]
    fn pid_reuse_detection_covers_prev_and_meta() {
        // prev 起始时间变化：旧进程已退出
        assert!(pid_reused(Some(42), 42, 43));
        // 无 prev 基线时，仍需靠 meta.start_abstime 检出复用
        assert!(pid_reused(None, 42, 43));
        // 同一进程：两次起始时间一致
        assert!(!pid_reused(Some(42), 42, 42));
        // 完全未知起始时间时不误判
        assert!(!pid_reused(None, 0, 43));
    }

    #[test]
    fn rusage_failure_carries_over_previous_baseline() {
        // rusage 失败时沿用上一轮 CPU/内存/IO 基线，不把 IO 清零（否则下轮会出现尖峰）
        let prev = Prev {
            cpu_ns: 100,
            mem_kb: 512,
            io_read: 4096,
            io_write: 8192,
            pageins: Some(10),
            csw: Some(100),
            threadnum: Some(20),
            at: Instant::now(),
            start_abstime: 12345,
        };
        let s = carry_over(&prev);
        assert_eq!((s.cpu_ns, s.mem_kb), (100, 512));
        assert_eq!((s.io_read, s.io_write), (4096, 8192));
    }

    #[test]
    fn sort_apps_ascending_reverses_order() {
        let mut apps = vec![
            sample_app("A", 10.0, 300, 1, 0.0, 0.0),
            sample_app("B", 30.0, 100, 3, 0.0, 0.0),
            sample_app("C", 20.0, 200, 2, 0.0, 0.0),
        ];
        sort_apps_by(&mut apps, SortKey::Cpu, SortDir::Asc);
        assert_eq!(names(&apps), vec!["A", "C", "B"]);
        sort_apps_by(&mut apps, SortKey::Mem, SortDir::Asc);
        assert_eq!(names(&apps), vec!["B", "C", "A"]);
        sort_apps_by(&mut apps, SortKey::Count, SortDir::Asc);
        assert_eq!(names(&apps), vec!["A", "C", "B"]);
    }

    #[test]
    fn sort_key_from_index_follows_columns() {
        let _g = layout::test_layout_lock();
        layout::sync_table_tabs(&[]);
        assert!(layout::sort_key_at_header_index(0).is_none());
        assert_eq!(layout::sort_key_at_header_index(1), Some(SortKey::Cpu));
        assert_eq!(layout::sort_key_at_header_index(2), Some(SortKey::Mem));
        assert_eq!(layout::sort_key_at_header_index(3), Some(SortKey::Count));
        assert_eq!(layout::sort_key_at_header_index(4), Some(SortKey::Net));
        assert_eq!(layout::sort_key_at_header_index(5), Some(SortKey::Disk));
        assert!(layout::sort_key_at_header_index(6).is_none());
        layout::sync_table_tabs(&[SortKey::Net]);
        assert_eq!(layout::sort_key_at_header_index(4), Some(SortKey::Disk));
        layout::sync_table_tabs(&[]);
    }

    #[test]
    fn mini_bar_range() {
        assert_eq!(crate::render::mini_bar(0.0), "▱▱▱▱▱");
        assert_eq!(crate::render::mini_bar(1.0), "▰▰▰▰▰");
        assert_eq!(crate::render::mini_bar(0.01).chars().count(), 5);
    }

    fn sample_app(
        name: &str,
        cpu: f64,
        mem_kb: u64,
        count: usize,
        disk_rate: f64,
        net_rate: f64,
    ) -> AppStat {
        AppStat {
            name: name.to_string(),
            display_name: name.to_string(),
            icon_path: String::new(),
            cpu,
            mem_kb,
            count,
            main_pid: 0,
            tops: vec![],
            io_rate: disk_rate,
            net_rate,
            pageins_delta: 0,
            csw_delta: 0,
            threadnum_delta: 0,
            numrunning: 0,
            throttled_procs: 0,
        }
    }

    fn names(apps: &[AppStat]) -> Vec<&str> {
        apps.iter().map(|a| a.name.as_str()).collect()
    }

    fn sample_snap(apps: Vec<AppStat>) -> Snapshot {
        let total_procs = apps.len();
        let mut ages = HashMap::new();
        let candidates = select_rotate_candidates(&apps, None, &mut ages);
        let rotation = RotationView {
            current: candidates.first().cloned(),
            candidates,
            font_size: layout::STATUS_FONT_SIZE_MAX,
        };
        Snapshot {
            apps,
            system: None,
            peak: None,
            total_procs,
            has_cpu: true,
            mem: MemInfo {
                pressure_free: 68,
                pressure_state: 1,
                physical_gb: 16.0,
                used_gb: 12.0,
                cached_gb: 4.0,
                swap_used_gb: 1.0,
                app_gb: 6.0,
                wired_gb: 3.0,
                compressed_gb: 1.0,
            },
            batt: crate::battery::BatteryInfo::default(),
            storage: crate::storage::StorageInfo::default(),
            sys_cpu: 20.0,
            rotation,
            system_procs: Vec::new(),
            system_proc_count: 0,
            suspects: Vec::new(),
            verdict_override: None,
            settings: config::Settings {
                show_battery: true,
                show_storage: true,
                show_totals: true,
                show_lag_analysis: true,
                show_app_icons: true,
                icon_style: config::IconStyle::Color,
                lang: Lang::Zh,
                status_mode: config::StatusMode::Rotate,
                rotate_secs: 5,
                dot_breath: true,
                alert_enabled: false,
                alert_cpu: 75,
                alert_app_cpu: 150,
                alert_for_secs: 10,
                alert_cooldown_min: 15,
                alert_repeat_min: 30,
                leak_alert: false,
                hidden_columns: 0,
            },
        }
    }

    #[test]
    fn sort_apps_by_key_and_tiebreak() {
        let mut apps = vec![
            sample_app("A", 10.0, 300, 1, 0.0, 0.0),
            sample_app("B", 30.0, 100, 3, 0.0, 0.0),
            sample_app("C", 20.0, 200, 2, 0.0, 0.0),
        ];
        sort_apps_by(&mut apps, SortKey::Cpu, SortDir::Desc);
        assert_eq!(names(&apps), vec!["B", "C", "A"]);
        sort_apps_by(&mut apps, SortKey::Mem, SortDir::Desc);
        assert_eq!(names(&apps), vec!["A", "C", "B"]);
        sort_apps_by(&mut apps, SortKey::Count, SortDir::Desc);
        assert_eq!(names(&apps), vec!["B", "C", "A"]);
        sort_apps_by(&mut apps, SortKey::Disk, SortDir::Desc);
        assert_eq!(names(&apps), vec!["B", "C", "A"]); // 磁盘/网络全 0 时按 CPU 兜底
                                                       // tie-break：同内存按 CPU 降序
        let mut tie = vec![
            sample_app("low", 5.0, 100, 1, 0.0, 0.0),
            sample_app("high", 25.0, 100, 1, 0.0, 0.0),
        ];
        sort_apps_by(&mut tie, SortKey::Mem, SortDir::Desc);
        assert_eq!(names(&tie), vec!["high", "low"]);
    }

    #[test]
    fn disk_and_net_sort_use_rates() {
        let a = sample_app("a", 1.0, 1, 1, 5000.0, 0.0);
        let b = sample_app("b", 1.0, 1, 1, 300.0, 0.0);
        let mut apps = vec![a, b];
        sort_apps_by(&mut apps, SortKey::Disk, SortDir::Desc);
        assert_eq!(names(&apps), vec!["a", "b"]);

        let x = sample_app("x", 1.0, 1, 1, 0.0, 1000.0);
        let y = sample_app("y", 1.0, 1, 1, 0.0, 200.0);
        let mut apps = vec![x, y];
        sort_apps_by(&mut apps, SortKey::Net, SortDir::Desc);
        assert_eq!(names(&apps), vec!["x", "y"]);
    }

    #[test]
    fn rate_cell_hides_idle_and_formats_rates() {
        assert_eq!(rate_cell(0.0), "-");
        assert_eq!(rate_cell(0.5), "-");
        assert_eq!(rate_cell(512.0), "512B");
        assert_eq!(rate_cell(2048.0), "2K");
        assert_eq!(rate_cell(1024.0 * 1024.0 * 1.5), "1.5M");
        assert_eq!(rate_cell(1024.0 * 1024.0 * 1024.0 * 2.0), "2.0G");
    }

    #[test]
    fn totals_rows_show_net_and_disk_rates() {
        let _g = layout::test_layout_lock();
        let app = sample_app("A", 10.0, 1024, 1, 2048.0, 1_572_864.0);
        let mut snap = sample_snap(vec![app]);
        snap.system = Some(sample_app("系统/后台", 1.0, 0, 2, 1024.0, 512.0));
        let rows = crate::render::render_rows(&snap);
        let find = |label: &str| {
            rows.iter()
                .find_map(|r| match r {
                    Row::Text(t) | Row::Totals(t) | Row::SystemSummary(t) if t.contains(label) => {
                        Some(t.clone())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("缺少 {} 行", label))
        };
        assert!(find("用户应用合计").ends_with("\t1.5M\t2K"));
        assert!(find("系统/后台").ends_with("\t512B\t1K"));
        assert!(find("整机负载").ends_with("\t1.5M\t3K"));
    }

    #[test]
    fn render_rows_keeps_fixed_shape() {
        let _g = layout::test_layout_lock();
        let snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        let rows = crate::render::render_rows(&snap);
        assert_eq!(rows.iter().filter(|r| !matches!(r, Row::Sep)).count(), 36);
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Header(_))).count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::Settings(_)))
                .count(),
            1
        );
        let app_idxs: Vec<usize> = rows
            .iter()
            .filter_map(|r| match r {
                Row::App { idx, .. } => Some(*idx),
                _ => None,
            })
            .collect();
        // 只有实际存在的应用生成 App 行，其余槽位是空 Text 占位行
        assert_eq!(app_idxs, vec![0]);
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Text(_))).count(),
            (layout::APP_ROWS - 1) + 3 // 占位应用行 + 三个看板标题
        );
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Totals(_))).count(),
            2
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::LagHeading(_)))
                .count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::SuspectSlot { .. }))
                .count(),
            2
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::LagVerdict { .. }))
                .count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::SystemSummary(_)))
                .count(),
            1
        );
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Mem(_))).count(),
            4 + 2 + 2 // 内存 4 行 + 电池固定 2 行 + 存储固定 2 行（容量 + 健康）
        );
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::Action { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn render_rows_shows_overall_system_metrics() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.sys_cpu = 43.7;
        let rows = crate::render::render_rows(&snap);
        let row = rows
            .iter()
            .find_map(|r| match r {
                Row::Totals(t) if t.contains("整机负载") => Some(t.clone()),
                _ => None,
            })
            .expect("缺少整机负载行");
        // 整机已使用内存（mem.used_gb），不是各行 footprint 之和；逐列校验防止前缀/单位错配
        assert_eq!(
            row.split('\t').collect::<Vec<_>>(),
            ["", "整机负载", "43.7%", "12.00G", "2p", "-", "-"]
        );
        snap.settings.lang = Lang::En;
        let rows = crate::render::render_rows(&snap);
        assert!(rows.iter().any(|r| matches!(
            r,
            Row::Totals(t)
                if t.split('\t').collect::<Vec<_>>()
                    == ["", "Overall Load", "43.7%", "12.00G", "2p", "-", "-"]
        )));
    }

    #[test]
    fn hiding_panels_removes_their_rows() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        let full = crate::render::render_rows(&snap)
            .iter()
            .filter(|r| !matches!(r, Row::Sep))
            .count();
        snap.settings.show_battery = false;
        let no_batt = crate::render::render_rows(&snap);
        let no_batt_count = no_batt.iter().filter(|r| !matches!(r, Row::Sep)).count();
        assert_eq!(no_batt_count, full - 3); // 标题 + 2 行数据
        assert!(!no_batt
            .iter()
            .any(|r| matches!(r, Row::Text(t) if t == "电池状态")));

        snap.settings.show_storage = false;
        let no_storage = crate::render::render_rows(&snap);
        assert_eq!(
            no_storage.iter().filter(|r| !matches!(r, Row::Sep)).count(),
            no_batt_count - 3 // 标题 + 2 行数据（容量 + 健康）
        );
        assert!(!no_storage
            .iter()
            .any(|r| matches!(r, Row::Text(t) if t == "存储状态")));
        // 核心内容与操作项仍在
        assert!(no_storage.iter().any(|r| matches!(r, Row::Settings(_))));
        assert_eq!(
            no_storage
                .iter()
                .filter(|r| matches!(r, Row::Action { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn english_settings_render_english_rows() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.settings.lang = Lang::En;
        let rows = crate::render::render_rows(&snap);
        assert!(rows
            .iter()
            .any(|r| matches!(r, Row::Text(t) if t == "Memory")));
        assert!(rows
            .iter()
            .any(|r| matches!(r, Row::Text(t) if t == "Battery")));
        assert!(rows
            .iter()
            .any(|r| matches!(r, Row::Text(t) if t == "Storage")));
        assert!(rows.iter().any(|r| matches!(r, Row::Settings("Settings"))));
        assert!(rows
            .iter()
            .any(|r| matches!(r, Row::Action { text, .. } if text.starts_with("Quit X-Monitor"))));
        let header = rows.iter().find_map(|r| match r {
            Row::Header(t) => Some(t.clone()),
            _ => None,
        });
        assert!(header.unwrap().starts_with("App\tCPU"));
    }

    fn rotate_keys(candidates: &[RotateCandidate]) -> Vec<&str> {
        candidates.iter().map(|c| c.key.as_str()).collect()
    }

    #[test]
    fn invalid_dt_frame_preserves_state_and_skips_suspects() {
        // 无有效基线（dt 不在 [0.5, 120]s）时 has_cpu=false：
        // 不推进轮播、不写卡顿轨迹、不记录峰值，保留上一轮轮播视图
        let mut agg = Aggregator::new();
        let sentinel = RotateCandidate {
            key: "Sentinel".to_string(),
            display: "Sentinel 99%".to_string(),
            cpu: 99.0,
        };
        agg.last_rotation = Some(RotationView {
            current: Some(sentinel.clone()),
            candidates: vec![sentinel.clone()],
            font_size: 12.0,
        });
        let snap = agg.sample();
        assert!(!snap.has_cpu);
        assert!(snap.suspects.is_empty());
        assert!(agg.suspect_tracks.is_empty());
        assert!(snap.peak.is_none());
        let cur = snap.rotation.current.expect("保留上一轮轮播当前项");
        assert_eq!(cur.key, "Sentinel");
        assert_eq!(snap.rotation.candidates.len(), 1);
    }

    #[test]
    fn title_rotates_and_always_shows_dot() {
        let mut snap = sample_snap(vec![
            sample_app("A", 50.0, 0, 1, 0.0, 0.0),
            sample_app("B", 20.0, 0, 1, 0.0, 0.0),
            sample_app("C", 80.0, 0, 1, 0.0, 0.0),
        ]);
        for (idx, expected) in ["C 80%", "A 50%", "B 20%"].iter().enumerate() {
            snap.rotation.current = snap.rotation.candidates.get(idx).cloned();
            assert_eq!(snap.title(), *expected);
        }
        snap.has_cpu = false;
        assert_eq!(snap.title(), "采集中…");
        snap.settings.lang = Lang::En;
        assert_eq!(snap.title(), "Sampling…");
    }

    #[test]
    fn title_shortens_long_app_names_with_ellipsis() {
        let snap = sample_snap(vec![sample_app("WorkBuddy", 40.0, 0, 1, 0.0, 0.0)]);
        assert_eq!(snap.title(), "WorkBuddy 40%");
        // 超长名按实测宽度截断并保留百分比
        let long = sample_snap(vec![sample_app(
            "AnExtremelyLongApplicationNameForTesting",
            40.0,
            0,
            1,
            0.0,
            0.0,
        )]);
        let t = long.title();
        assert!(t.starts_with("An"));
        assert!(t.ends_with("… 40%"));
    }

    #[test]
    fn rotate_falls_back_to_top_when_all_below_floor() {
        let mut ages = HashMap::new();
        let apps = vec![
            sample_app("A", 3.0, 0, 1, 0.0, 0.0),
            sample_app("B", 7.0, 0, 1, 0.0, 0.0),
        ];
        let c = select_rotate_candidates(&apps, None, &mut ages);
        assert_eq!(rotate_keys(&c), vec!["B"]);
    }

    #[test]
    fn rotate_shows_sampling_when_no_cpu_baseline_yet() {
        let mut ages = HashMap::new();
        let apps = vec![
            sample_app(
                "88L2Q4487U.com.tencent.WeWorkMac.IPCHelper",
                0.0,
                0,
                1,
                0.0,
                0.0,
            ),
            sample_app("Other", 0.0, 0, 1, 0.0, 0.0),
        ];
        let c = select_rotate_candidates(&apps, None, &mut ages);
        assert!(c.is_empty());
        let snap = sample_snap(apps);
        assert_eq!(snap.title(), "采集中…");
    }

    #[test]
    fn rotator_rotates_evenly_with_two_identities() {
        // 2 个候选时严格 A,B,A,B，不因排名变化产生偏斜
        let t0 = Instant::now();
        let mut rot = Rotator::new();
        let apps = vec![
            sample_app("A", 50.0, 0, 1, 0.0, 0.0),
            sample_app("B", 20.0, 0, 1, 0.0, 0.0),
        ];
        let c = rot.update(t0, &apps, None);
        for (i, expected) in ["A", "B", "A", "B"].iter().enumerate() {
            assert_eq!(rot.view(&c).current.as_ref().unwrap().key, *expected);
            rot.advance(
                t0 + Duration::from_secs(5 * (i as u64 + 1)),
                Duration::from_secs(5),
            );
        }
    }

    #[test]
    fn rotation_font_size_binds_to_current_item_not_candidate_set() {
        let t0 = Instant::now();
        let mut rot = Rotator::new();
        let apps = vec![
            sample_app("WorkBuddy", 125.0, 0, 1, 0.0, 0.0),
            sample_app("NotificationCenter", 40.0, 0, 1, 0.0, 0.0),
        ];
        let c = rot.update(t0, &apps, None);
        let size_wb = rot.view(&c).font_size;
        // 长名字候选进出，不影响 WorkBuddy 的字号
        let apps2 = vec![sample_app("WorkBuddy", 125.0, 0, 1, 0.0, 0.0)];
        let c2 = rot.update(t0 + Duration::from_secs(5), &apps2, None);
        assert_eq!(rot.view(&c2).font_size, size_wb);
        // 只有切到长名字应用本身时才用更小字号
        let mut rot2 = Rotator::new();
        let c3 = rot2.update(t0, &apps, None);
        rot2.advance(t0 + Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(
            rot2.view(&c3).current.as_ref().unwrap().key,
            "NotificationCenter"
        );
        assert!(rot2.view(&c3).font_size < size_wb);
    }

    #[test]
    fn suspects_state_machine_requires_confirmation_and_keeps_firing() {
        let mut tracks = HashMap::new();
        let t0 = Instant::now();
        let mem = MemInfo {
            pressure_free: 68,
            pressure_state: 1,
            physical_gb: 16.0,
            used_gb: 12.0,
            cached_gb: 4.0,
            swap_used_gb: 0.0,
            app_gb: 6.0,
            wired_gb: 3.0,
            compressed_gb: 1.0,
        };
        let apps = vec![
            sample_app("A", 90.0, 0, 1, 0.0, 0.0),
            sample_app("B", 20.0, 0, 1, 10.0 * 1024.0 * 1024.0, 0.0),
        ];
        let peak = Some(PeakInfo {
            key: "A".to_string(),
            icon_path: String::new(),
            cpu: 95.0,
        });
        let eval = |apps: &[AppStat],
                    peak: Option<&PeakInfo>,
                    tracks: &mut HashMap<String, SuspectTrack>,
                    at: Instant| {
            evaluate_suspects(apps, peak, &sys_signal(&mem), 5.0, at, tracks)
        };
        // 第 1 帧仅 pending，不报
        assert!(eval(&apps, peak.as_ref(), &mut tracks, t0).is_empty());
        // 第 2 帧确认 → firing；B 无系统压力且整机 I/O 不足，不误报
        let t1 = t0 + Duration::from_secs(5);
        let s1 = eval(&apps, peak.as_ref(), &mut tracks, t1);
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].name, "A");
        assert_eq!(
            s1[0].reasons.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![SuspectReason::PeakCpu]
        );
        // 冷却期内仍显示持续中的嫌疑，不再「报一次后沉默」
        let t2 = t1 + Duration::from_secs(10);
        let s2 = eval(&apps, peak.as_ref(), &mut tracks, t2);
        assert_eq!(s2.len(), 1);
        assert_eq!(s2[0].name, "A");
        // 连续 3 帧回落后才清除（迟滞）
        let idle = vec![sample_app("A", 0.0, 0, 1, 0.0, 0.0)];
        let hold1 = eval(&idle, None, &mut tracks, t2 + Duration::from_secs(5));
        assert_eq!(hold1.len(), 1);
        assert!(!hold1[0].reasons.is_empty(), "迟滞期间应保留上一轮理由");
        assert_eq!(
            eval(&idle, None, &mut tracks, t2 + Duration::from_secs(10)).len(),
            1
        );
        assert!(eval(&idle, None, &mut tracks, t2 + Duration::from_secs(15)).is_empty());
        // 系统压力门控下，换页加剧需连续 2 帧确认
        let mut pressured = mem;
        pressured.pressure_state = 2;
        let mut paged = vec![sample_app("C", 5.0, 0, 1, 0.0, 0.0)];
        paged[0].pageins_delta = 100;
        let t3 = t2 + Duration::from_secs(20);
        assert!(
            evaluate_suspects(&paged, None, &sys_signal(&pressured), 5.0, t3, &mut tracks)
                .is_empty()
        );
        let s3 = evaluate_suspects(
            &paged,
            None,
            &sys_signal(&pressured),
            5.0,
            t3 + Duration::from_secs(5),
            &mut tracks,
        );
        assert_eq!(s3[0].reasons[0].0, SuspectReason::PageThrash);
    }

    #[test]
    fn secondary_reasons_never_fire_alone() {
        let mut tracks = HashMap::new();
        let t0 = Instant::now();
        let mem = MemInfo {
            pressure_free: 68,
            pressure_state: 1,
            physical_gb: 16.0,
            used_gb: 12.0,
            cached_gb: 4.0,
            swap_used_gb: 0.0,
            app_gb: 6.0,
            wired_gb: 3.0,
            compressed_gb: 1.0,
        };
        let load5 = Some(16.0); // 触发系统压力门控
        let sys = SysSignal {
            mem: &mem,
            load5,
            disk_rate: 0.0,
        };
        let mk = |cpu: f64| {
            let mut a = sample_app("Contexts", cpu, 0, 1, 0.0, 0.0);
            a.csw_delta = 6000;
            a.threadnum_delta = 120;
            a.throttled_procs = 1;
            a
        };
        let apps = vec![mk(2.0)];
        // 只有辅助线索时，连续多帧都不进 pending/firing
        for i in 0..5 {
            assert!(evaluate_suspects(
                &apps,
                None,
                &sys,
                5.0,
                t0 + Duration::from_secs(5 * i),
                &mut tracks,
            )
            .is_empty());
        }
        // 叠加主因（CPU 持续高）后，辅助线索才作为补充出现
        let busy_apps = vec![mk(90.0)];
        let mut s = Vec::new();
        for i in 5..10 {
            s = evaluate_suspects(
                &busy_apps,
                None,
                &sys,
                5.0,
                t0 + Duration::from_secs(5 * i),
                &mut tracks,
            );
        }
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].reasons[0].0, SuspectReason::SustainedCpu);
        // 主因之外最多附带 1 条辅助线索
        assert_eq!(s[0].reasons.len(), 2);
        assert!(matches!(
            s[0].reasons[1].0,
            SuspectReason::Blocked | SuspectReason::ThreadStorm | SuspectReason::Throttled
        ));
    }

    #[test]
    fn suspect_section_renders_reasons_without_marker() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![
            sample_app("WorkBuddy", 140.0, 0, 1, 0.0, 0.0),
            sample_app("Finder", 5.0, 0, 1, 0.0, 0.0),
        ]);
        snap.suspects = vec![SuspectApp {
            name: "WorkBuddy".to_string(),
            display: "WorkBuddy".to_string(),
            reasons: vec![
                (SuspectReason::SustainedCpu, "140".to_string()),
                (SuspectReason::PeakCpu, "227".to_string()),
            ],
        }];
        let rows = crate::render::render_rows(&snap);
        assert!(rows
            .iter()
            .any(|r| matches!(r, Row::LagHeading(t) if t == "卡顿分析")));
        assert!(rows.iter().any(|r| matches!(
            r,
            Row::LagVerdict { text: t, tooltip, .. }
                if t.starts_with("WorkBuddy — CPU 持续 140% · 1 分钟峰值 227%")
                    && t.contains("可尝试退出该应用")
                    && t.ends_with("  ⓘ")
                    && tooltip.contains("CPU 持续高")
                    && tooltip.contains("1 分钟峰值")
        )));
        assert!(rows.iter().all(|r| match r {
            Row::App { text, .. } => !text.contains("▲"),
            _ => true,
        }));
    }

    #[test]
    fn suspect_slots_hide_empty_and_show_up_to_two() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![sample_app("A", 10.0, 0, 1, 0.0, 0.0)]);
        let slots = |s: &Snapshot| {
            crate::render::render_rows(s)
                .into_iter()
                .filter_map(|r| match r {
                    Row::SuspectSlot { hidden, text, .. } => Some((hidden, text)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // 0 条：slot0 显示「无」，slot1 隐藏
        assert_eq!(
            slots(&snap),
            vec![
                (false, "当前无明显卡顿嫌疑".to_string()),
                (true, String::new())
            ]
        );
        let mk = |name: &str| SuspectApp {
            name: name.to_string(),
            display: name.to_string(),
            reasons: vec![(SuspectReason::Blocked, "2744".to_string())],
        };
        // 1 条：主嫌疑人由结论行呈现，两个槽位都隐藏，避免重复行
        snap.suspects = vec![mk("A")];
        let s = slots(&snap);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0], (true, "A — 等待阻塞 2744  ⓘ".to_string()));
        assert!(s[1].0);
        let visible = |s: &Snapshot| {
            crate::render::render_rows(s)
                .into_iter()
                .filter(|r| match r {
                    Row::SuspectSlot { hidden, .. } | Row::LagVerdict { hidden, .. } => !hidden,
                    _ => false,
                })
                .count()
        };
        assert_eq!(visible(&snap), 1, "1 条嫌疑只应显示 1 行");
        // 2 条：结论行 + 第二嫌疑人槽位，共 2 行无重复
        snap.suspects = vec![mk("A"), mk("B")];
        let s = slots(&snap);
        assert!(s[0].0);
        assert_eq!(s[1], (false, "B — 等待阻塞 2744  ⓘ".to_string()));
        assert_eq!(visible(&snap), 2);
        // 突发事后结论占用结论行时，恢复显示实时主嫌疑人，两者内容不同
        snap.verdict_override = Some(("刚才 6 秒峰值：X".to_string(), String::new()));
        assert!(!slots(&snap)[0].0);
    }

    #[test]
    fn suspect_tooltip_explains_every_reason() {
        let app = SuspectApp {
            name: "X".to_string(),
            display: "X".to_string(),
            reasons: vec![
                (SuspectReason::SustainedCpu, "105".to_string()),
                (SuspectReason::PeakCpu, "227".to_string()),
                (SuspectReason::PageThrash, "300".to_string()),
                (SuspectReason::DiskIo, "25M".to_string()),
                (SuspectReason::ThreadStorm, "+60".to_string()),
                (SuspectReason::Blocked, "2744".to_string()),
                (SuspectReason::Throttled, String::new()),
            ],
        };
        let tip = crate::render::suspect_texts(&app, Lang::Zh).1;
        for phrase in [
            "CPU 持续高",
            "1 分钟峰值",
            "换页加剧",
            "磁盘 I/O 高",
            "线程激增",
            "等待阻塞",
            "系统节流",
        ] {
            assert!(tip.contains(phrase), "缺少 {} 说明: {}", phrase, tip);
        }
        assert_eq!(tip.lines().count(), 7);
        assert!(crate::render::suspect_texts(&app, Lang::En)
            .1
            .contains("Sustained CPU"));
    }

    #[test]
    fn rotate_candidates_use_relative_gate_and_hysteresis() {
        let mut ages = HashMap::new();
        // 门槛 = max(5, 80*0.25) = 20：C 12% 不进
        let f1 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("B", 25.0, 0, 1, 0.0, 0.0),
            sample_app("C", 12.0, 0, 1, 0.0, 0.0),
        ];
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f1, None, &mut ages)),
            vec!["A", "B"]
        );
        // C 达到进入门槛
        let f2 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("B", 25.0, 0, 1, 0.0, 0.0),
            sample_app("C", 21.0, 0, 1, 0.0, 0.0),
        ];
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f2, None, &mut ages)),
            vec!["A", "B", "C"]
        );
        // 跌到 18%（低于进入门槛 20、高于退出门槛 17.5）仍保留
        let f3 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("B", 25.0, 0, 1, 0.0, 0.0),
            sample_app("C", 18.0, 0, 1, 0.0, 0.0),
        ];
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f3, None, &mut ages)),
            vec!["A", "B", "C"]
        );
        // 跌破退出门槛且已过最短停留，退出
        let f4 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("B", 25.0, 0, 1, 0.0, 0.0),
            sample_app("C", 10.0, 0, 1, 0.0, 0.0),
        ];
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f4, None, &mut ages)),
            vec!["A", "B"]
        );
    }

    #[test]
    fn rotate_candidates_hold_new_member_for_two_samples() {
        let mut ages = HashMap::new();
        let f1 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("C", 21.0, 0, 1, 0.0, 0.0),
        ];
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f1, None, &mut ages)),
            vec!["A", "C"]
        );
        let f2 = vec![
            sample_app("A", 80.0, 0, 1, 0.0, 0.0),
            sample_app("C", 10.0, 0, 1, 0.0, 0.0),
        ];
        // 第 2 帧仍受最短停留保护
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f2, None, &mut ages)),
            vec!["A", "C"]
        );
        // 第 3 帧退出
        assert_eq!(
            rotate_keys(&select_rotate_candidates(&f2, None, &mut ages)),
            vec!["A"]
        );
    }

    #[test]
    fn system_display_name_follows_ui_language() {
        let mut system = Some(sample_app(SYSTEM_APP, 76.0, 0, 1, 0.0, 0.0));
        localize_system(&mut system, Lang::En);
        assert_eq!(
            system.as_ref().unwrap().display_or_name(),
            "System/Background"
        );
        localize_system(&mut system, Lang::Zh);
        assert_eq!(system.as_ref().unwrap().display_or_name(), "系统/后台");
    }

    #[test]
    fn rotate_candidates_include_dominant_system_without_special_case() {
        let mut ages = HashMap::new();
        let apps = vec![sample_app("A", 8.0, 0, 1, 0.0, 0.0)];
        let mut system = sample_app(SYSTEM_APP, 60.0, 0, 1, 0.0, 0.0);
        system.display_name = "System/Background".to_string();
        let c = select_rotate_candidates(&apps, Some(&system), &mut ages);
        assert_eq!(rotate_keys(&c), vec![SYSTEM_APP]);
        assert_eq!(c[0].display, "System/Background");
    }

    #[test]
    fn rotator_keeps_identity_on_rank_swap_and_advances_by_interval() {
        let t0 = Instant::now();
        let mut rot = Rotator::new();
        let f1 = vec![
            sample_app("Chrome", 40.0, 0, 1, 0.0, 0.0),
            sample_app("Safari", 35.0, 0, 1, 0.0, 0.0),
            sample_app("Code", 30.0, 0, 1, 0.0, 0.0),
        ];
        let c1 = rot.update(t0, &f1, None);
        assert_eq!(rot.view(&c1).current.as_ref().unwrap().key, "Chrome");
        // 间隔未到不切换
        rot.advance(t0 + Duration::from_secs(4), Duration::from_secs(5));
        assert_eq!(rot.view(&c1).current.as_ref().unwrap().key, "Chrome");
        // 一二名互换：到点后切到队列下一位 Safari，不跳回 Chrome
        let f2 = vec![
            sample_app("Safari", 42.0, 0, 1, 0.0, 0.0),
            sample_app("Chrome", 38.0, 0, 1, 0.0, 0.0),
            sample_app("Code", 28.0, 0, 1, 0.0, 0.0),
        ];
        let c2 = rot.update(t0 + Duration::from_secs(5), &f2, None);
        rot.advance(t0 + Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(rot.view(&c2).current.as_ref().unwrap().key, "Safari");
        // 第三名退出候选，当前项仍为 Safari，不跳回第一名
        let f3 = vec![
            sample_app("Safari", 41.0, 0, 1, 0.0, 0.0),
            sample_app("Chrome", 39.0, 0, 1, 0.0, 0.0),
            sample_app("Code", 5.0, 0, 1, 0.0, 0.0),
        ];
        let c3 = rot.update(t0 + Duration::from_secs(10), &f3, None);
        assert_eq!(rot.view(&c3).current.as_ref().unwrap().key, "Safari");
    }

    #[test]
    fn apply_app_order_keeps_row_positions_stable() {
        let mut apps = vec![
            sample_app("B", 90.0, 0, 1, 0.0, 0.0),
            sample_app("A", 50.0, 0, 1, 0.0, 0.0),
        ];
        let order = vec!["A".to_string(), "B".to_string()];
        apply_app_order(&mut apps, &order);
        assert_eq!(names(&apps), vec!["A", "B"]);
        // 新应用追加到末尾，不挤动已有行
        apps.push(sample_app("C", 10.0, 0, 1, 0.0, 0.0));
        apply_app_order(&mut apps, &order);
        assert_eq!(names(&apps), vec!["A", "B", "C"]);
    }

    // 构造峰值窗口测试用的 app 列表
    fn peak_frame(apps: &[(&str, f64)]) -> Vec<AppStat> {
        apps.iter()
            .map(|(name, cpu)| sample_app(name, *cpu, 0, 1, 0.0, 0.0))
            .collect()
    }

    #[test]
    fn peak_window_keeps_window_max_and_evicts_old_frames() {
        let mut w = PeakWindow::new();
        let t0 = Instant::now();
        // 第一帧 Safari 冲到 60%，第二帧回落；窗口内仍应保留 Safari 60%
        let r1 = w.record(t0, &peak_frame(&[("Safari", 60.0), ("Chrome", 5.0)]));
        assert_eq!(
            r1,
            Some(PeakInfo {
                key: "Safari".to_string(),
                icon_path: String::new(),
                cpu: 60.0
            })
        );
        let r2 = w.record(
            t0 + Duration::from_secs(10),
            &peak_frame(&[("Safari", 10.0), ("Chrome", 30.0)]),
        );
        assert_eq!(
            r2,
            Some(PeakInfo {
                key: "Safari".to_string(),
                icon_path: String::new(),
                cpu: 60.0
            })
        );
        // 跨帧取最大：新一帧 Chrome 更高时切换到 Chrome
        let r3 = w.record(
            t0 + Duration::from_secs(20),
            &peak_frame(&[("Safari", 1.0), ("Chrome", 80.0)]),
        );
        assert_eq!(
            r3,
            Some(PeakInfo {
                key: "Chrome".to_string(),
                icon_path: String::new(),
                cpu: 80.0
            })
        );
        // 推到 81s：t0 / +10s / +20s 三帧距 now 都超过 60s 被淘汰，只剩当前帧
        let t_late = t0 + Duration::from_secs(81);
        let r4 = w.record(t_late, &peak_frame(&[("Safari", 20.0)]));
        assert_eq!(
            r4,
            Some(PeakInfo {
                key: "Safari".to_string(),
                icon_path: String::new(),
                cpu: 20.0
            })
        );
        assert_eq!(w.frames.len(), 1);
        assert_eq!(w.best.len(), 1);
        // 当前帧也过期后只剩新帧，低于 1% 返回 None
        let r5 = w.record(
            t_late + Duration::from_secs(61),
            &peak_frame(&[("Safari", 0.5)]),
        );
        assert_eq!(r5, None);
        assert_eq!(w.frames.len(), 1);
        assert!(w.best.is_empty());
    }

    #[test]
    fn peak_window_filters_low_cpu_and_empty_apps() {
        let t0 = Instant::now();
        // 全部低于 1% 返回 None
        let mut w = PeakWindow::new();
        assert_eq!(w.record(t0, &peak_frame(&[("A", 0.9), ("B", 0.5)])), None);
        // 空 app 列表返回 None，仍记入一帧保证窗口推进
        assert_eq!(w.record(t0 + Duration::from_secs(1), &[]), None);
        // 恰好等于 1% 视为达到阈值
        assert_eq!(
            w.record(t0 + Duration::from_secs(2), &peak_frame(&[("A", 1.0)])),
            Some(PeakInfo {
                key: "A".to_string(),
                icon_path: String::new(),
                cpu: 1.0
            })
        );
        // 全新窗口直接喂空列表也返回 None
        let mut empty = PeakWindow::new();
        assert_eq!(empty.record(t0, &[]), None);
    }

    #[test]
    fn localized_peak_triggers_peak_cpu_suspect() {
        // 显示名与内部名不同（中文本地化应用）时，峰值仍须按内部 key 归因并触发 PeakCpu
        let mut tracks = HashMap::new();
        let t0 = Instant::now();
        let mem = MemInfo {
            pressure_free: 68,
            pressure_state: 1,
            physical_gb: 16.0,
            used_gb: 12.0,
            cached_gb: 4.0,
            swap_used_gb: 0.0,
            app_gb: 6.0,
            wired_gb: 3.0,
            compressed_gb: 1.0,
        };
        let mut app = sample_app("WeComMac", 2.0, 0, 1, 0.0, 0.0);
        app.display_name = "企业微信".to_string();
        let apps = vec![app];
        let mut w = PeakWindow::new();
        let peak = w.record(t0, &apps);
        assert_eq!(
            peak,
            Some(PeakInfo {
                key: "WeComMac".to_string(),
                icon_path: String::new(),
                cpu: 2.0
            })
        );
        assert!(evaluate_suspects(&apps, None, &sys_signal(&mem), 5.0, t0, &mut tracks).is_empty());
        // 峰值达 85% 且显示名 ≠ 内部名：连续 2 帧确认后应触发 PeakCpu
        let mut busy = sample_app("WeComMac", 3.0, 0, 1, 0.0, 0.0);
        busy.display_name = "企业微信".to_string();
        let mut peak_w = PeakWindow::new();
        let peak = peak_w.record(t0, &peak_frame(&[("WeComMac", 85.0)]));
        assert!(evaluate_suspects(
            std::slice::from_ref(&busy),
            peak.as_ref(),
            &sys_signal(&mem),
            5.0,
            t0,
            &mut tracks
        )
        .is_empty());
        let s = evaluate_suspects(
            std::slice::from_ref(&busy),
            peak.as_ref(),
            &sys_signal(&mem),
            5.0,
            t0 + Duration::from_secs(5),
            &mut tracks,
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, "WeComMac");
        assert_eq!(s[0].display, "企业微信");
        assert_eq!(
            s[0].reasons.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![SuspectReason::PeakCpu]
        );
    }

    #[test]
    fn non_cpu_thresholds_normalize_by_dt() {
        let mem = MemInfo {
            pressure_free: 68,
            pressure_state: 1,
            physical_gb: 16.0,
            used_gb: 12.0,
            cached_gb: 4.0,
            swap_used_gb: 0.0,
            app_gb: 6.0,
            wired_gb: 3.0,
            compressed_gb: 1.0,
        };
        let load5 = Some(16.0); // 满足系统压力门控
        let sys = SysSignal {
            mem: &mem,
            load5,
            disk_rate: 0.0,
        };
        let t0 = Instant::now();
        let mk = |pageins: u64, csw: u64, threads: i64| {
            let mut a = sample_app("A", 0.0, 0, 1, 0.0, 0.0);
            a.pageins_delta = pageins;
            a.csw_delta = csw;
            a.threadnum_delta = threads;
            a
        };
        let eval = |apps: &[AppStat], dt: f64, tracks: &mut HashMap<String, SuspectTrack>| {
            evaluate_suspects(apps, None, &sys, dt, t0, tracks)
        };
        // dt=5s 的基线：400 / 5000 / 100 恰好触发；dt=10s 的等价判据为 800 / 10000 / 200
        let mut t5 = HashMap::new();
        assert!(eval(&[mk(400, 5000, 100)], 5.0, &mut t5).is_empty());
        let s5 = eval(&[mk(400, 5000, 100)], 5.0, &mut t5);
        assert_eq!(s5.len(), 1);
        assert_eq!(
            s5[0].reasons.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![SuspectReason::PageThrash, SuspectReason::ThreadStorm]
        );

        let mut t10 = HashMap::new();
        assert!(eval(&[mk(800, 10000, 200)], 10.0, &mut t10).is_empty());
        let s10 = eval(&[mk(800, 10000, 200)], 10.0, &mut t10);
        assert_eq!(s10.len(), 1);
        assert_eq!(
            s10[0].reasons.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![SuspectReason::PageThrash, SuspectReason::ThreadStorm]
        );
        // 低于归一化阈值时 dt=10s 不触发（若未归一化则会误报）
        let mut t10_low = HashMap::new();
        assert!(eval(&[mk(799, 9999, 199)], 10.0, &mut t10_low).is_empty());
        assert!(eval(&[mk(799, 9999, 199)], 10.0, &mut t10_low).is_empty());
    }

    #[test]
    fn render_rows_omit_peak_line_but_keep_tooltip() {
        let _g = layout::test_layout_lock();
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.peak = Some(PeakInfo {
            key: "Chrome".to_string(),
            icon_path: String::new(),
            cpu: 92.4,
        });
        let rows = crate::render::render_rows(&snap);
        assert!(rows.iter().all(|r| {
            !matches!(r, Row::Text(t) if t.contains("1 分钟峰值") || t.contains("1m Peak"))
        }));
        // 60s 峰值仍用于 tooltip 与卡顿归因
        assert!(snap.tooltip_text().contains("1 分钟峰值: Chrome 92.4%"));
        snap.settings.lang = Lang::En;
        assert!(snap.tooltip_text().contains("1m Peak: Chrome 92.4%"));
    }

    #[test]
    fn title_size_follows_status_mode() {
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.sys_cpu = 43.7;

        // 整机 CPU 模式
        snap.settings.status_mode = config::StatusMode::Cpu;
        let (text, size) = snap.title_size();
        assert_eq!(text, "CPU 44%");
        assert_eq!(size, objc::fit_font_size("CPU 44%", layout::STATUS_METRICS));

        // 内存模式：内核档位 1=正常
        snap.settings.status_mode = config::StatusMode::Memory;
        let (text, _) = snap.title_size();
        assert_eq!(text, "内存 正常");
        snap.settings.lang = Lang::En;
        let (text, _) = snap.title_size();
        assert_eq!(text, "Mem Normal");
        // 内核档位 4=紧张
        snap.settings.lang = Lang::Zh;
        snap.mem.pressure_state = 4;
        assert_eq!(snap.title_size().0, "内存 紧张");
        snap.settings.lang = Lang::En;
        assert_eq!(snap.title_size().0, "Mem Critical");

        // 仅圆点模式：空串 + 最大字号
        snap.settings.status_mode = config::StatusMode::Dot;
        assert_eq!(
            snap.title_size(),
            (String::new(), layout::STATUS_FONT_SIZE_MAX)
        );

        // 无 CPU 基线时仍返回采集中文案（优先于模式分支）
        let mut sampling = sample_snap(vec![]);
        sampling.settings.status_mode = config::StatusMode::Dot;
        sampling.has_cpu = false;
        assert_eq!(sampling.title_size().0, "采集中…");
    }

    #[test]
    fn status_width_narrows_only_in_dot_mode() {
        let mut snap = sample_snap(vec![]);
        for mode in [
            config::StatusMode::Rotate,
            config::StatusMode::Cpu,
            config::StatusMode::Memory,
        ] {
            snap.settings.status_mode = mode;
            assert_eq!(snap.status_width(), layout::STATUS_WIDTH);
        }
        snap.settings.status_mode = config::StatusMode::Dot;
        assert_eq!(snap.status_width(), layout::STATUS_WIDTH_DOT);
    }

    #[test]
    fn tooltip_text_summarizes_cpu_top_and_peak() {
        let mut snap = sample_snap(vec![
            // 首项不是 CPU 最高者，验证 top 按 CPU 取最大而非取首项
            sample_app("Low", 5.0, 0, 1, 0.0, 0.0),
            sample_app("Chrome", 42.5, 0, 1, 0.0, 0.0),
        ]);
        snap.sys_cpu = 43.7;
        snap.peak = Some(PeakInfo {
            key: "Safari".to_string(),
            icon_path: String::new(),
            cpu: 88.8,
        });
        let zh = snap.tooltip_text();
        assert_eq!(
            zh,
            "X-Monitor\nCPU 43.7%\n内存 12.0/16.0G (正常)\n最高: Chrome 42.5%\n1 分钟峰值: Safari 88.8%\n应用轮播: [Chrome 42%]"
        );

        snap.settings.lang = Lang::En;
        let en = snap.tooltip_text();
        assert_eq!(
            en,
            "X-Monitor\nCPU 43.7%\nMem 12.0/16.0G (Normal)\nTop: Chrome 42.5%\n1m Peak: Safari 88.8%\nApp Rotation: [Chrome 42%]"
        );

        // 无峰值时显示 "-"
        snap.peak = None;
        assert!(snap.tooltip_text().contains("1m Peak: -"));
        // 采样中（无 CPU 基线）
        snap.has_cpu = false;
        assert_eq!(snap.tooltip_text(), "X-Monitor · Sampling…");
        snap.settings.lang = Lang::Zh;
        assert_eq!(snap.tooltip_text(), "X-Monitor · 采集中…");
    }

    #[test]
    fn tooltip_marks_current_rotation_candidate() {
        let mut snap = sample_snap(vec![
            sample_app("A", 50.0, 0, 1, 0.0, 0.0),
            sample_app("B", 20.0, 0, 1, 0.0, 0.0),
        ]);
        snap.rotation.current = snap.rotation.candidates.get(1).cloned();
        assert!(snap.tooltip_text().contains("应用轮播: A 50% · [B 20%]"));
    }

    #[test]
    fn display_or_name_falls_back_to_internal_name() {
        let mut app = sample_app("WeType", 1.0, 0, 1, 0.0, 0.0);
        assert_eq!(app.display_or_name(), "WeType");
        app.display_name = "微信输入法".to_string();
        assert_eq!(app.display_or_name(), "微信输入法");
    }

    #[test]
    fn peak_tooltip_resolves_display_name_with_current_language() {
        let root = std::env::temp_dir().join(format!("xmon-peak-lang-{}", std::process::id()));
        for (lproj, name) in [("zh-Hans", "测试应用"), ("en", "TestApp")] {
            let dir = root
                .join("Contents/Resources")
                .join(format!("{lproj}.lproj"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("InfoPlist.strings"),
                format!("{{\n  CFBundleDisplayName = \"{name}\";\n}}\n"),
            )
            .unwrap();
        }
        let mut app = sample_app("TestApp", 42.0, 0, 1, 0.0, 0.0);
        app.icon_path = root.to_string_lossy().to_string();
        let mut w = PeakWindow::new();
        let now = Instant::now();
        let peak = w.record(now, std::slice::from_ref(&app));
        assert_eq!(
            peak,
            Some(PeakInfo {
                key: "TestApp".to_string(),
                icon_path: app.icon_path.clone(),
                cpu: 42.0
            })
        );
        let mut snap = sample_snap(vec![app]);
        snap.peak = peak;
        assert!(snap.tooltip_text().contains("1 分钟峰值: 测试应用 42.0%"));
        snap.settings.lang = Lang::En;
        assert!(snap.tooltip_text().contains("1m Peak: TestApp 42.0%"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn calm_mem() -> MemInfo {
        MemInfo {
            pressure_free: 68,
            pressure_state: 1,
            physical_gb: 16.0,
            used_gb: 12.0,
            cached_gb: 4.0,
            swap_used_gb: 0.0,
            app_gb: 6.0,
            wired_gb: 3.0,
            compressed_gb: 1.0,
        }
    }

    fn sys_signal(mem: &MemInfo) -> SysSignal<'_> {
        SysSignal {
            mem,
            load5: None,
            disk_rate: 0.0,
        }
    }

    #[test]
    fn clear_suspect_tracks_resets_state_machine() {
        let mut agg = Aggregator::new();
        let mem = calm_mem();
        let t0 = Instant::now();
        let apps = vec![sample_app("A", 90.0, 0, 1, 0.0, 0.0)];
        let peak = Some(PeakInfo {
            key: "A".to_string(),
            icon_path: String::new(),
            cpu: 95.0,
        });
        let sys = sys_signal(&mem);
        // 连续 2 帧确认 firing
        assert!(
            evaluate_suspects(&apps, peak.as_ref(), &sys, 5.0, t0, &mut agg.suspect_tracks,)
                .is_empty()
        );
        assert_eq!(
            evaluate_suspects(
                &apps,
                peak.as_ref(),
                &sys,
                5.0,
                t0 + Duration::from_secs(5),
                &mut agg.suspect_tracks,
            )
            .len(),
            1
        );
        assert!(agg.suspect_tracks.contains_key("A"));
        agg.clear_suspect_tracks();
        assert!(agg.suspect_tracks.is_empty());
        // 清空后重新命中须再经 2 帧确认，不继承旧 EMA 与 firing 状态
        let t2 = t0 + Duration::from_secs(10);
        assert!(
            evaluate_suspects(&apps, peak.as_ref(), &sys, 5.0, t2, &mut agg.suspect_tracks,)
                .is_empty()
        );
        assert_eq!(
            evaluate_suspects(
                &apps,
                peak.as_ref(),
                &sys,
                5.0,
                t2 + Duration::from_secs(5),
                &mut agg.suspect_tracks,
            )
            .len(),
            1
        );
    }

    #[test]
    fn relocalize_updates_rotation_and_suspects_display() {
        let _g = layout::test_layout_lock();
        let root = std::env::temp_dir().join(format!("xmon-reloc-lang-{}", std::process::id()));
        for (lproj, name) in [("zh-Hans", "测试应用"), ("en", "TestApp")] {
            let dir = root
                .join("Contents/Resources")
                .join(format!("{lproj}.lproj"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("InfoPlist.strings"),
                format!("{{\n  CFBundleDisplayName = \"{name}\";\n}}\n"),
            )
            .unwrap();
        }
        let mut app = sample_app("TestApp", 60.0, 0, 1, 0.0, 0.0);
        app.icon_path = root.to_string_lossy().to_string();
        app.display_name = "测试应用".to_string();
        let mut snap = sample_snap(vec![app]);
        let mut system = sample_app(SYSTEM_APP, 20.0, 0, 1, 0.0, 0.0);
        system.display_name = "系统/后台".to_string();
        snap.system = Some(system);
        // 无对应 app 的候选/嫌疑行：切语言时退回现有 display
        snap.rotation.candidates.push(RotateCandidate {
            key: "Ghost".to_string(),
            display: "旧语言名".to_string(),
            cpu: 10.0,
        });
        snap.rotation.candidates.push(RotateCandidate {
            key: SYSTEM_APP.to_string(),
            display: "系统/后台".to_string(),
            cpu: 20.0,
        });
        snap.suspects = vec![
            SuspectApp {
                name: "TestApp".to_string(),
                display: "测试应用".to_string(),
                reasons: vec![],
            },
            SuspectApp {
                name: "Ghost".to_string(),
                display: "旧语言名".to_string(),
                reasons: vec![],
            },
        ];
        let mut en = snap.settings;
        en.lang = Lang::En;
        snap.relocalize(en);
        assert_eq!(snap.apps[0].display_name, "TestApp");
        assert_eq!(snap.rotation.current.as_ref().unwrap().display, "TestApp");
        assert_eq!(snap.rotation.candidates[0].display, "TestApp");
        assert_eq!(snap.rotation.candidates[1].display, "旧语言名");
        assert_eq!(snap.rotation.candidates[2].display, "System/Background");
        assert_eq!(snap.suspects[0].display, "TestApp");
        assert_eq!(snap.suspects[1].display, "旧语言名");
        // 状态栏、tooltip 与嫌疑槽位立即一致，无需等待补采
        assert!(snap.title_size().0.starts_with("TestApp"));
        assert!(snap.tooltip_text().contains("[TestApp 60%]"));
        assert!(crate::render::render_rows(&snap)
            .iter()
            .any(|r| matches!(r, Row::SuspectSlot { text, .. } if text.contains("TestApp"))));
        let mut zh = snap.settings;
        zh.lang = Lang::Zh;
        snap.relocalize(zh);
        assert_eq!(snap.rotation.current.as_ref().unwrap().display, "测试应用");
        assert_eq!(snap.rotation.candidates[2].display, "系统/后台");
        assert_eq!(snap.suspects[0].display, "测试应用");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disk_io_gate_counts_system_disk_rate() {
        let mem = calm_mem();
        let t0 = Instant::now();
        let apps = vec![sample_app("A", 2.0, 0, 1, 60.0 * 1024.0 * 1024.0, 0.0)];
        // 仅应用 60MB/s 且无系统压力：整机佐证不足 100MB/s，不报 DiskIo
        let mut tracks = HashMap::new();
        assert!(evaluate_suspects(&apps, None, &sys_signal(&mem), 5.0, t0, &mut tracks).is_empty());
        assert!(evaluate_suspects(
            &apps,
            None,
            &sys_signal(&mem),
            5.0,
            t0 + Duration::from_secs(5),
            &mut tracks,
        )
        .is_empty());
        // 计入系统/后台 200MB/s 后佐证达标；max_disk 仍只取应用侧，不压低应用判定
        let mut tracks = HashMap::new();
        let sys_disk = 200.0 * 1024.0 * 1024.0;
        let sys_with_disk = SysSignal {
            mem: &mem,
            load5: None,
            disk_rate: sys_disk,
        };
        assert!(evaluate_suspects(&apps, None, &sys_with_disk, 5.0, t0, &mut tracks).is_empty());
        let s2 = evaluate_suspects(
            &apps,
            None,
            &sys_with_disk,
            5.0,
            t0 + Duration::from_secs(5),
            &mut tracks,
        );
        assert_eq!(s2.len(), 1);
        assert_eq!(s2[0].reasons[0].0, SuspectReason::DiskIo);
        // 系统 I/O 更高也不改变 max_disk 口径
        let mut tracks = HashMap::new();
        let huge_sys = SysSignal {
            mem: &mem,
            load5: None,
            disk_rate: 800.0 * 1024.0 * 1024.0,
        };
        assert!(evaluate_suspects(&apps, None, &huge_sys, 5.0, t0, &mut tracks).is_empty());
        let s3 = evaluate_suspects(
            &apps,
            None,
            &huge_sys,
            5.0,
            t0 + Duration::from_secs(5),
            &mut tracks,
        );
        assert!(s3[0]
            .reasons
            .iter()
            .any(|(r, _)| *r == SuspectReason::DiskIo));
    }

    #[test]
    fn collect_task_decouples_meta_resolution_from_taskinfo() {
        let mut carried = HashSet::new();
        // 未解析 meta 的 PID 已读 bsd（sample.bsd = Some），仍须本轮读 taskinfo
        let mut s = ProcSample {
            cpu_ns: 0,
            mem_kb: 0,
            io_read: 0,
            io_write: 0,
            task: None,
            bsd: Some(crate::procinfo::ProcBsdInfo {
                ppid: 1,
                throttled: false,
            }),
            start_abstime: 42,
            task_collected: false,
        };
        assert!(should_collect_task(100, &s, &carried, "Safari"));
        // 采集后即使 bsd 读取失败为 None，也不会重复读 taskinfo
        s.task_collected = true;
        s.bsd = None;
        assert!(!should_collect_task(100, &s, &carried, "Safari"));
        // rusage 失败沿用基线的 pid 不采 taskinfo
        s.task_collected = false;
        carried.insert(100);
        assert!(!should_collect_task(100, &s, &carried, "Safari"));
        carried.clear();
        assert!(!should_collect_task(100, &s, &carried, SYSTEM_APP));
        assert!(!should_collect_task(100, &s, &carried, "X-Monitor"));
        // taskinfo 读取失败时保留旧基线；关闭卡顿分析期间仍清空基线
        let prev = Prev {
            cpu_ns: 0,
            mem_kb: 0,
            io_read: 0,
            io_write: 0,
            pageins: Some(10),
            csw: Some(100),
            threadnum: Some(20),
            at: Instant::now(),
            start_abstime: 42,
        };
        assert_eq!(
            prev_task_baselines(None, true, Some(&prev)),
            (Some(10), Some(100), Some(20))
        );
        assert_eq!(
            prev_task_baselines(None, false, Some(&prev)),
            (None, None, None)
        );
        let t = crate::procinfo::TaskInfo {
            pageins: 11,
            csw: 101,
            threadnum: 21,
            numrunning: 1,
        };
        assert_eq!(
            prev_task_baselines(Some(t), true, Some(&prev)),
            (Some(11), Some(101), Some(21))
        );
    }

    #[test]
    fn lag_verdict_derives_from_top_suspect_with_reason_advice() {
        let _g = layout::test_layout_lock();
        use crate::i18n::{tr, Lang, Msg};
        let snap = sample_snap(vec![sample_app("Chrome", 80.0, 1024, 2, 0.0, 0.0)]);
        let rows_without = crate::render::render_rows(&snap);
        let verdict = |rows: &[Row]| {
            rows.iter()
                .find_map(|r| match r {
                    Row::LagVerdict {
                        hidden,
                        text,
                        tooltip,
                    } => Some((*hidden, text.clone(), tooltip.clone())),
                    _ => None,
                })
                .unwrap()
        };
        let (hidden, text, _) = verdict(&rows_without);
        assert!(hidden);
        assert!(text.is_empty());

        let mut snap = snap;
        snap.suspects.push(SuspectApp {
            name: "Chrome".to_string(),
            display: "Chrome".to_string(),
            reasons: vec![(SuspectReason::SustainedCpu, "65".to_string())],
        });
        let rows = crate::render::render_rows(&snap);
        assert_eq!(
            rows.iter().filter(|r| !matches!(r, Row::Sep)).count(),
            rows_without
                .iter()
                .filter(|r| !matches!(r, Row::Sep))
                .count()
        );
        let (hidden, text, tooltip) = verdict(&rows);
        assert!(!hidden);
        assert_eq!(
            text,
            format!(
                "Chrome — {} · {}  ⓘ",
                tr(Lang::Zh, Msg::SuspectSustained).replace("{v}", "65"),
                tr(Lang::Zh, Msg::AdviceCpu)
            )
        );
        assert!(tooltip.contains("CPU 持续高"));
    }

    #[test]
    fn lag_verdict_maps_every_reason_without_hardcoded_app_names() {
        let _g = layout::test_layout_lock();
        use crate::i18n::{tr, Lang, Msg};
        let all = [
            (SuspectReason::SustainedCpu, Msg::AdviceCpu),
            (SuspectReason::PeakCpu, Msg::AdviceCpu),
            (SuspectReason::PageThrash, Msg::AdviceMem),
            (SuspectReason::DiskIo, Msg::AdviceDisk),
            (SuspectReason::Blocked, Msg::AdviceBackground),
            (SuspectReason::ThreadStorm, Msg::AdviceBackground),
            (SuspectReason::Throttled, Msg::AdviceBackground),
        ];
        for (reason, advice) in all {
            let mut snap = sample_snap(vec![sample_app("A", 10.0, 1, 1, 0.0, 0.0)]);
            snap.settings.lang = Lang::En;
            snap.suspects.push(SuspectApp {
                name: "A".to_string(),
                display: "A".to_string(),
                reasons: vec![(reason, "100".to_string())],
            });
            let rows = crate::render::render_rows(&snap);
            let text = rows
                .iter()
                .find_map(|r| match r {
                    Row::LagVerdict {
                        hidden: false,
                        text,
                        ..
                    } => Some(text.as_str()),
                    _ => None,
                })
                .unwrap();
            assert!(text.contains(tr(Lang::En, advice)), "{reason:?} -> {text}");
            assert!(
                crate::objc::menu_text_width(text, crate::menu::FONT_SIZE)
                    <= crate::layout::data_end(),
                "英文结论超出菜单宽度：{text}"
            );
        }
    }
}
