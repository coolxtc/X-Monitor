// 采样与聚合核心：libproc 直读，零子进程，稳态每进程 1 次 syscall。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

// 排序键：表头点击循环切换
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Count,
    Disk,
    Net,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            SortKey::Cpu => SortKey::Mem,
            SortKey::Mem => SortKey::Count,
            SortKey::Count => SortKey::Disk,
            SortKey::Disk => SortKey::Net,
            SortKey::Net => SortKey::Cpu,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "内存",
            SortKey::Count => "进程",
            SortKey::Disk => "磁盘",
            SortKey::Net => "网络",
        }
    }
}

static SORT_KEY: OnceLock<Mutex<SortKey>> = OnceLock::new();
static SHOW_ALL: OnceLock<Mutex<bool>> = OnceLock::new();

pub fn sort_key() -> SortKey {
    *SORT_KEY.get_or_init(|| Mutex::new(SortKey::Cpu)).lock().unwrap()
}

pub fn set_sort_key(key: SortKey) {
    *SORT_KEY.get_or_init(|| Mutex::new(SortKey::Cpu)).lock().unwrap() = key;
}

impl SortKey {
    pub fn from_index(i: usize) -> Option<Self> {
        match i {
            1 => Some(SortKey::Cpu),
            2 => Some(SortKey::Mem),
            3 => Some(SortKey::Count),
            4 => Some(SortKey::Net),
            5 => Some(SortKey::Disk),
            _ => None,
        }
    }
}

pub fn show_all() -> bool {
    *SHOW_ALL.get_or_init(|| Mutex::new(false)).lock().unwrap()
}

pub fn toggle_show_all() {
    let mut v = SHOW_ALL.get_or_init(|| Mutex::new(false)).lock().unwrap();
    *v = !*v;
}

// 表头各列的显示文本（供自定义 view 的独立 label 更新，与数据列像素对齐）
// 排序列在文案后加空格 + 向下箭头（macOS Finder 风格），不贴着文字
pub fn header_labels() -> [String; 6] {
    let k = sort_key();
    let mark = |key: SortKey| if key == k { " ↓" } else { "" };
    [
        "应用".to_string(),
        format!("CPU{}", mark(SortKey::Cpu)),
        format!("内存{}", mark(SortKey::Mem)),
        format!("进程{}", mark(SortKey::Count)),
        format!("网络{}", mark(SortKey::Net)),
        format!("磁盘{}", mark(SortKey::Disk)),
    ]
}

// 抽出的排序逻辑：sample 与点击后立即重排共用
pub fn sort_apps(apps: &mut [AppStat]) {
    let key = sort_key();
    apps.sort_by(|a, b| {
        let ord = match key {
            SortKey::Cpu => b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Mem => b.rss_kb.cmp(&a.rss_kb),
            SortKey::Count => b.count.cmp(&a.count),
            // 与显示口径一致：有瞬时速率用速率，否则用累计值（显示逻辑见 render_lines）
            SortKey::Disk => b.disk_value().partial_cmp(&a.disk_value()).unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Net => b.net_value().partial_cmp(&a.net_value()).unwrap_or(std::cmp::Ordering::Equal),
        };
        ord.then_with(|| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal))
    });
}

impl Snapshot {
    // 点击表头后用当前数据立即重排，不等待下次采样
    pub fn resort(&mut self) {
        sort_apps(&mut self.apps);
    }
}

use crate::meminfo::{self, MemInfo};
use crate::netinfo;

#[link(name = "proc")]
extern "C" {
    fn proc_listallpids(buffer: *mut c_void, buffersize: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, buffersize: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
}

const RUSAGE_INFO_V3: i32 = 3;

#[repr(C)]
#[derive(Default, Clone, Copy)]
#[allow(dead_code)]
struct RusageInfoV3 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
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

const PROC_PIDT_SHORTBSDINFO: i32 = 13;
const PROC_PIDTASKINFO: i32 = 4;
const MAXCOMLEN: usize = 16;
const PATH_MAX: u32 = 1024;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcBsdShortInfo {
    pbsi_pid: u32,
    pbsi_ppid: u32,
    pbsi_pgid: u32,
    pbsi_status: u32,
    pbsi_comm: [i8; MAXCOMLEN],
    pbsi_flags: u32,
    pbsi_uid: u32,
    pbsi_gid: u32,
    pbsi_ruid: u32,
    pbsi_rgid: u32,
    pbsi_svuid: u32,
    pbsi_svgid: u32,
    pbsi_rfu: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcTaskInfo {
    pti_virtual_size: u64,
    pti_resident_size: u64,
    pti_total_user: u64,
    pti_total_system: u64,
    pti_threads_user: u64,
    pti_threads_system: u64,
    pti_policy: i32,
    pti_faults: i32,
    pti_pageins: i32,
    pti_cow_faults: i32,
    pti_messages_sent: i32,
    pti_messages_received: i32,
    pti_syscalls_mach: i32,
    pti_syscalls_unix: i32,
    pti_csw: i32,
    pti_threadnum: i32,
    pti_numrunning: i32,
    pti_priority: i32,
}

pub struct ProcMeta {
    ppid: i32,
    app: String,
    comm: String,
}

impl AppStat {
    // 网络显示值：有瞬时速率(>100B/s)用速率，否则用累计（与 render_lines 一致）
    pub fn net_value(&self) -> f64 {
        let rate = self.net_in + self.net_out;
        if rate > 100.0 { rate } else { self.net_total as f64 }
    }
    pub fn disk_value(&self) -> f64 {
        let rate = self.io_read + self.io_write;
        if rate > 100.0 { rate } else { self.io_total as f64 }
    }
}

pub struct AppStat {
    pub name: String,
    pub cpu: f64,
    pub rss_kb: u64,
    pub count: usize,
    pub main_pid: i32,
    pub tops: Vec<(f64, u64, String)>,
    pub io_read: f64,  // B/s
    pub io_write: f64, // B/s
    pub net_in: f64,      // B/s
    pub net_out: f64,     // B/s
    pub net_total: u64,   // 累计 bytes（无速率时显示）
    pub io_total: u64,    // 累计 bytes（无速率时显示）
}

pub struct Snapshot {
    pub apps: Vec<AppStat>,
    pub system: Option<AppStat>,
    pub total_procs: usize,
    pub has_cpu: bool,
    pub mem: MemInfo,
    pub batt: crate::battery::BatteryInfo,
    pub storage: crate::storage::StorageInfo,
    pub history: Vec<f64>, // 最近 N 次的总 CPU 采样
    pub alert: bool,       // 是否处于告警状态
    pub title_idx: usize,  // 状态栏轮播索引（前3）
}

pub struct Aggregator {
    meta: HashMap<i32, ProcMeta>,
    prev: HashMap<i32, (u64, u64, u64, u64, u64, Instant)>, // cpu_ns, io_r, io_w, net_in, net_out, time
    last_sample: Option<Instant>,
    history: Vec<f64>, // 环形缓冲：最近 20 个总 CPU 值
    hot_ticks: u32,          // 高负载连续计数（防瞬时误报）
    last_alert: Option<Instant>, // 上次告警时间（节流）
    title_idx: usize,        // 状态栏轮播索引（前3名 CPU 占用者）
}

impl Aggregator {
    pub fn new() -> Self {
        Self {
            meta: HashMap::new(),
            prev: HashMap::new(),
            last_sample: None,
            history: Vec::with_capacity(20),
            hot_ticks: 0,
            last_alert: None,
            title_idx: 0,
        }
    }

    fn list_pids() -> Vec<i32> {
        let size = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if size <= 0 {
            return Vec::new();
        }
        let mut buf = vec![0i32; size as usize + 64];
        let count = unsafe {
            proc_listallpids(
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * std::mem::size_of::<i32>()) as i32,
            )
        };
        if count <= 0 {
            return Vec::new();
        }
        buf.truncate(count as usize);
        buf
    }

    fn get_ppid(pid: i32) -> i32 {
        let mut info = ProcBsdShortInfo::default();
        let ret = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDT_SHORTBSDINFO,
                0,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<ProcBsdShortInfo>() as i32,
            )
        };
        if ret <= 0 {
            1
        } else {
            info.pbsi_ppid as i32
        }
    }

    fn get_path(pid: i32) -> String {
        let mut buf = vec![0u8; PATH_MAX as usize];
        let ret = unsafe { proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, PATH_MAX) };
        if ret <= 0 {
            return String::new();
        }
        String::from_utf8_lossy(&buf[..ret as usize]).into_owned()
    }

    fn get_sample(pid: i32) -> Option<(u64, u64)> {
        let mut info = ProcTaskInfo::default();
        let ret = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTASKINFO,
                0,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<ProcTaskInfo>() as i32,
            )
        };
        if ret <= 0 {
            return None;
        }
        Some((
            info.pti_total_user.saturating_add(info.pti_total_system),
            info.pti_resident_size / 1024,
        ))
    }

    fn get_diskio(pid: i32) -> Option<(u64, u64)> {
        let mut info = RusageInfoV3::default();
        let ret = unsafe {
            proc_pid_rusage(
                pid,
                RUSAGE_INFO_V3,
                &mut info as *mut _ as *mut c_void,
            )
        };
        if ret == 0 {
            Some((info.ri_diskio_bytesread, info.ri_diskio_byteswritten))
        } else {
            None
        }
    }

    fn app_from_path(path: &str) -> Option<String> {
        let parts: Vec<&str> = path.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            if part.ends_with(".app") && i + 1 < parts.len() {
                let name = &part[..part.len() - 4];
                let base = name.find(" Helper").map(|idx| &name[..idx]).unwrap_or(name);
                return Some(base.to_string());
            }
        }
        None
    }

    fn resolve_app(&self, pid: i32) -> String {
        let mut current = pid;
        let mut seen = HashSet::new();
        while seen.insert(current) {
            match self.meta.get(&current) {
                Some(m) if m.app != "系统/后台" => return m.app.clone(),
                Some(m) => current = m.ppid,
                None => break,
            }
        }
        "系统/后台".to_string()
    }

    pub fn sample(&mut self) -> Snapshot {
        let pids = Self::list_pids();
        let now = Instant::now();
        let net = netinfo::read();
        // (cpu_ns, rss_kb, io_read, io_write)
        let mut samples: HashMap<i32, (u64, u64, u64, u64)> = HashMap::with_capacity(pids.len());

        for &pid in &pids {
            if !self.meta.contains_key(&pid) {
                let ppid = Self::get_ppid(pid);
                let path = Self::get_path(pid);
                let comm = path.rsplit('/').next().unwrap_or("").to_string();
                let app = Self::app_from_path(&path).unwrap_or_else(|| "系统/后台".to_string());
                self.meta.insert(pid, ProcMeta { ppid, app, comm });
            }
            if let Some((cpu_ns, rss_kb)) = Self::get_sample(pid) {
                let (io_read, io_write) = Self::get_diskio(pid).unwrap_or((0, 0));
                samples.insert(pid, (cpu_ns, rss_kb, io_read, io_write));
            }
        }

        self.meta.retain(|pid, _| samples.contains_key(pid));
        self.prev.retain(|pid, _| samples.contains_key(pid));

        let dt = self
            .last_sample
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        let has_cpu = dt >= 0.5 && dt <= 120.0;
        self.last_sample = Some(now);

        let mut groups: HashMap<String, AppStat> = HashMap::new();
        for (&pid, &(cpu_ns, rss_kb, io_read, io_write)) in &samples {
            let app = self.resolve_app(pid);
            let g = groups.entry(app.clone()).or_insert_with(|| {
                let main_pid = self
                    .meta
                    .iter()
                    .find(|(_, m)| m.app == app && m.ppid == 1)
                    .map(|(p, _)| *p)
                    .unwrap_or(pid);
                AppStat {
                    name: app,
                    cpu: 0.0,
                    rss_kb: 0,
                    count: 0,
                    main_pid,
                    tops: Vec::new(),
                    io_read: 0.0,
                    io_write: 0.0,
                    net_in: 0.0,
                    net_out: 0.0,
                    net_total: 0,
                    io_total: 0,
                }
            });
            g.rss_kb += rss_kb;
            g.count += 1;
            let mut cpu = 0.0;
            let mut read_rate = 0.0;
            let mut write_rate = 0.0;
            let mut net_in_rate = 0.0;
            let mut net_out_rate = 0.0;
            let (cur_net_in, cur_net_out) = net.get(&pid).cloned().unwrap_or((0, 0));
            if has_cpu {
                if let Some(&(prev_ns, prev_r, prev_w, prev_ni, prev_no, prev_t)) = self.prev.get(&pid) {
                    let local_dt = now.duration_since(prev_t).as_secs_f64();
                    if local_dt > 0.1 {
                        if cpu_ns >= prev_ns {
                            cpu = (cpu_ns - prev_ns) as f64 / 1e9 / local_dt * 100.0;
                        }
                        if io_read >= prev_r {
                            read_rate = (io_read - prev_r) as f64 / local_dt;
                        }
                        if io_write >= prev_w {
                            write_rate = (io_write - prev_w) as f64 / local_dt;
                        }
                        // nettop 缓存 15s，只有缓存刷新时才有差值
                        if cur_net_in >= prev_ni && cur_net_out >= prev_no {
                            net_in_rate = (cur_net_in - prev_ni) as f64 / local_dt;
                            net_out_rate = (cur_net_out - prev_no) as f64 / local_dt;
                        }
                    }
                }
            }
            g.cpu += cpu;
            g.io_read += read_rate;
            g.io_write += write_rate;
            g.net_in += net_in_rate;
            g.net_out += net_out_rate;
            g.net_total += cur_net_in + cur_net_out;
            g.io_total += io_read + io_write;
            let comm = self
                .meta
                .get(&pid)
                .map(|m| m.comm.clone())
                .unwrap_or_default();
            g.tops.push((cpu, rss_kb, comm));
            self.prev.insert(pid, (cpu_ns, io_read, io_write, cur_net_in, cur_net_out, now));
        }

        for g in groups.values_mut() {
            g.tops.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            g.tops.truncate(3);
        }

        let mut ranked: Vec<AppStat> = groups.into_values().collect();
        sort_apps(&mut ranked);
        let system = ranked.iter().position(|a| a.name == "系统/后台").map(|i| ranked.remove(i));
        let total_cpu: f64 = ranked.iter().map(|a| a.cpu).sum();
        let mem = meminfo::read();
        // 告警逻辑（对齐 Alertivity/HogCatcher/MacPeek 开源实践）：
        // 某 app CPU>80% 连续6次(30秒) 才告警；内存压力紧张立即告警
        // 告警后 30 分钟节流，避免刷屏；恢复正常需要低于阈值2次(迟滞)
        let hot = ranked.iter().any(|a| a.cpu > 80.0);
        self.hot_ticks = if hot {
            (self.hot_ticks + 1).min(8)
        } else {
            self.hot_ticks.saturating_sub(2) // 迟滞：降2而非清零
        };
        let pressure_hot = mem.pressure == "紧张";
        let sustained = self.hot_ticks >= 6;
        let cooldown_ok = self
            .last_alert
            .map(|t| t.elapsed() > std::time::Duration::from_secs(1800))
            .unwrap_or(true);
        let alert = (sustained || pressure_hot) && cooldown_ok;
        if alert {
            self.last_alert = Some(now);
        }
        if has_cpu {
            if self.history.len() >= 20 {
                self.history.remove(0);
            }
            self.history.push(total_cpu);
        }
        // 状态栏轮播：每次采样切到 CPU 前3中的下一个
        self.title_idx = (self.title_idx + 1) % 3;
        Snapshot {
            apps: ranked,
            system,
            total_procs: pids.len(),
            has_cpu,
            mem,
            batt: crate::battery::read(),
            storage: crate::storage::read(),
            history: self.history.clone(),
            alert,
            title_idx: self.title_idx,
        }
    }
}

impl Snapshot {
    pub fn title(&self) -> String {
        let warn = if self.alert { "● " } else { "" };
        if !self.has_cpu {
            return format!("{}采集中…", warn);
        }
        // 状态栏轮播：只轮播 CPU≥10% 的 app（低占用不值得显示）；
        // 若全部低于 10%，固定显示最高的一个
        let mut top: Vec<&AppStat> = self.apps.iter().filter(|a| a.cpu >= 10.0).collect();
        top.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
        if top.is_empty() {
            top = self.apps.iter().collect();
            top.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
            top.truncate(1);
        } else {
            top.truncate(3);
        }
        let idx = self.title_idx.min(top.len().saturating_sub(1));
        match top.get(idx) {
            Some(a) => format!("{}{} {:.0}%", warn, truncate(&a.name, 10), a.cpu),
            None => format!("{}0%", warn),
        }
    }

    pub fn render_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        // 用 \t 分隔列，由 AppKit tabStops 按像素精确定位（空格 padding 在中英混排下不可靠）
        // 当前排序列标 ▼，点击表头循环切换（见 menu.rs）
        let k = sort_key();
        let mark = |key: SortKey| if key == k { " ↓" } else { "" };
        lines.push(format!(
            "{}\t应用\t{}{}\t{}{}\t{}{}\t{}{}\t{}{}",
            HEADER_PREFIX,
            "CPU", mark(SortKey::Cpu),
            "内存", mark(SortKey::Mem),
            "进程", mark(SortKey::Count),
            "网络", mark(SortKey::Net),
            "磁盘", mark(SortKey::Disk),
        ));
        lines.push(SEP.to_string());

        let scale = self.apps.iter().map(|a| a.cpu).fold(25.0, f64::max);
        let limit = 14;
        for a in self.apps.iter().take(limit) {
            // 显示口径与排序口径统一（net_value/disk_value）
            let net = if a.net_value() > 0.0 { human_rate(a.net_value()) } else { "-".to_string() };
            let disk = if a.disk_value() > 0.0 { human_rate(a.disk_value()) } else { "-".to_string() };
            lines.push(format!(
                "{}\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
                mini_bar(a.cpu / scale),
                truncate(&a.name, NAME_W),
                a.cpu,
                human_mem(a.rss_kb),
                a.count,
                net,
                disk,
            ));
        }

        let ucpu: f64 = self.apps.iter().map(|a| a.cpu).sum();
        let umem: u64 = self.apps.iter().map(|a| a.rss_kb).sum();
        let ucount: usize = self.apps.iter().map(|a| a.count).sum();
        lines.push(SEP.to_string());
        lines.push(format!("\t用户应用合计\t{:.1}%\t{}\t{}p\t\t", ucpu, human_mem(umem), ucount));
        if let Some(sys) = &self.system {
            lines.push(format!("\t系统/后台\t{:.1}%\t{}\t{}p\t\t", sys.cpu, human_mem(sys.rss_kb), sys.count));
        }
        lines.push(SEP.to_string());
        // 内存详情看板（对应活动监视器内存面板）
        lines.push("内存详情".to_string());
        lines.extend(self.mem.render_lines());
        lines.push(SEP.to_string());
        lines.push("电池状态".to_string());
        lines.extend(self.batt.render_lines());
        lines.push(SEP.to_string());
        lines.push("存储状态".to_string());
        lines.extend(self.storage.render_lines());
        lines.push(SEP.to_string());
        lines.push(OPEN_ACTIVITY.to_string());
        lines.push(QUIT_SELF.to_string());
        lines
    }
}

// 分隔符标记：menu.rs 遇到它插入原生 NSMenuItem.separatorItem
pub const SEP: &str = "\u{1}SEP";
// 可点击行前缀：表头排序 / 显示更多
pub const HEADER_PREFIX: &str = "\u{2}HDR";
pub const MORE_PREFIX: &str = "\u{3}MORE";
pub const OPEN_ACTIVITY: &str = "\u{4}OPEN_ACTIVITY";
pub const QUIT_SELF: &str = "\u{6}QUIT_SELF";

const BAR_W: usize = 10; // 5 个 ▰/▱ 各占 2 格
const NAME_W: usize = 24; // 按显示宽度：面板加宽后可显示更长名字
const CPU_W: usize = 7;
const MEM_W: usize = 7;
const CNT_W: usize = 5;

fn disp_width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            let u = c as u32;
            // 东亚宽字符 + 全角 + emoji 按 2 格算
            if (0x1100..=0x115F).contains(&u)
                || (0x2E80..=0xA4CF).contains(&u)
                || (0xAC00..=0xD7A3).contains(&u)
                || (0xF900..=0xFAFF).contains(&u)
                || (0xFE10..=0xFE6F).contains(&u)
                || (0xFF00..=0xFF60).contains(&u)
                || (0xFFE0..=0xFFE6).contains(&u)
                || (0x1F300..=0x1FAFF).contains(&u)
                // 几何图形块（▰ █ ░ 等）：等宽字体下渲染为 2 格
                || (0x2500..=0x25FF).contains(&u)
            {
                2
            } else {
                1
            }
        })
        .sum()
}

fn pad_right(s: &str, width: usize) -> String {
    let w = disp_width(s);
    format!("{}{}", s, " ".repeat(width.saturating_sub(w)))
}

fn pad_left(s: &str, width: usize) -> String {
    let w = disp_width(s);
    format!("{}{}", " ".repeat(width.saturating_sub(w)), s)
}

fn truncate(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = disp_width(&c.to_string());
        if w + cw > max_width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out
}

fn human_mem(kb: u64) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.2}G", kb as f64 / 1024.0 / 1024.0)
    } else if kb >= 1024 {
        format!("{}M", kb / 1024)
    } else {
        format!("{}K", kb)
    }
}

pub fn human_rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1}G", bytes_per_sec / 1024.0 / 1024.0 / 1024.0)
    } else if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{:.1}M", bytes_per_sec / 1024.0 / 1024.0)
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.0}K", bytes_per_sec / 1024.0)
    } else if bytes_per_sec > 0.1 {
        format!("{:.0}B", bytes_per_sec)
    } else {
        "·".to_string()
    }
}

fn mini_bar(fraction: f64) -> String {
    const W: usize = 5;
    // 平方根刻度：低占用也有区分度，同时保持相对关系直观
    let whole = if fraction <= 0.001 {
        0
    } else {
        ((fraction.sqrt() * W as f64) as usize).max(1).min(W)
    };
    // 固定 5 字符宽度：实心 ▰ / 空心 ▱ 协调配色
    format!("{}{}", "▰".repeat(whole), "▱".repeat(W - whole))
}
