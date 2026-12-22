// 采样与聚合核心：libproc 直读，稳态每进程 2 次 syscall（taskinfo + rusage）。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::config;
use crate::i18n::{tr, Lang, Msg};
use crate::layout;
use crate::meminfo::{self, MemInfo};
use crate::netinfo;
use crate::objc;
use crate::sysload;

// 内部聚合用的系统/后台分组名（不随界面语言变化，仅用于归类，显示时走 i18n）
const SYSTEM_APP: &str = "系统/后台";

// 排序键：表头点击直接切换
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Count,
    Disk,
    Net,
}

impl SortKey {
    pub fn from_index(i: usize) -> Option<Self> {
        layout::COLUMNS.get(i).and_then(|c| c.sort)
    }

    // 偏好设置持久化用的稳定标识
    fn as_name(self) -> &'static str {
        match self {
            SortKey::Cpu => "cpu",
            SortKey::Mem => "mem",
            SortKey::Count => "count",
            SortKey::Disk => "disk",
            SortKey::Net => "net",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "cpu" => Some(SortKey::Cpu),
            "mem" => Some(SortKey::Mem),
            "count" => Some(SortKey::Count),
            "disk" => Some(SortKey::Disk),
            "net" => Some(SortKey::Net),
            _ => None,
        }
    }
}

// 排序方向：默认降序（大的在前），再点同一列取反
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    fn as_name(self) -> &'static str {
        match self {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "asc" => Some(SortDir::Asc),
            "desc" => Some(SortDir::Desc),
            _ => None,
        }
    }

    fn arrow(self) -> &'static str {
        match self {
            SortDir::Asc => "↑",
            SortDir::Desc => "↓",
        }
    }
}

#[derive(Clone, Copy)]
struct SortPref {
    key: SortKey,
    dir: SortDir,
}

static SORT: OnceLock<Mutex<SortPref>> = OnceLock::new();

// 上次排序偏好写入 NSUserDefaults，重启后保留；无记录时默认 CPU 降序
fn load_sort_pref() -> SortPref {
    let key = objc::defaults_string("XMonSortKey")
        .and_then(|s| SortKey::from_name(&s))
        .unwrap_or(SortKey::Cpu);
    let dir = objc::defaults_string("XMonSortDir")
        .and_then(|s| SortDir::from_name(&s))
        .unwrap_or(SortDir::Desc);
    SortPref { key, dir }
}

fn sort_pref() -> SortPref {
    *SORT.get_or_init(|| Mutex::new(load_sort_pref())).lock().unwrap()
}

// 点击表头：点同一列切换升降序，点新列重置为降序，并立即持久化
fn next_sort_pref(cur: SortPref, clicked: SortKey) -> SortPref {
    if clicked == cur.key {
        let dir = match cur.dir {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        };
        SortPref { key: clicked, dir }
    } else {
        SortPref { key: clicked, dir: SortDir::Desc }
    }
}

pub fn click_header(clicked: SortKey) {
    let cell = SORT.get_or_init(|| Mutex::new(load_sort_pref()));
    let mut guard = cell.lock().unwrap();
    let next = next_sort_pref(*guard, clicked);
    *guard = next;
    drop(guard);
    objc::defaults_set_string("XMonSortKey", next.key.as_name());
    objc::defaults_set_string("XMonSortDir", next.dir.as_name());
}

// 表头各列的显示文本（供自定义 view 的独立 label 更新，与数据列像素对齐）
// 排序列在文案后加空格 + 方向箭头（macOS Finder 风格），不贴着文字
pub fn header_labels(lang: Lang) -> Vec<String> {
    let pref = sort_pref();
    layout::COLUMNS
        .iter()
        .map(|col| match col.sort {
            Some(key) if key == pref.key => format!("{} {}", tr(lang, col.title), pref.dir.arrow()),
            _ => tr(lang, col.title).to_string(),
        })
        .collect()
}

// 抽出的排序逻辑：sample 与点击后立即重排共用
pub fn sort_apps(apps: &mut [AppStat]) {
    let pref = sort_pref();
    sort_apps_by(apps, pref.key, pref.dir);
}

fn sort_apps_by(apps: &mut [AppStat], key: SortKey, dir: SortDir) {
    apps.sort_by(|a, b| {
        let desc = match key {
            SortKey::Cpu => b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Mem => b.mem_kb.cmp(&a.mem_kb),
            SortKey::Count => b.count.cmp(&a.count),
            // 与显示口径一致：实时速率（B/s）
            SortKey::Disk => b.disk_rate().partial_cmp(&a.disk_rate()).unwrap_or(std::cmp::Ordering::Equal),
            SortKey::Net => b.net_rate().partial_cmp(&a.net_rate()).unwrap_or(std::cmp::Ordering::Equal),
        };
        let ord = match dir {
            SortDir::Desc => desc,
            SortDir::Asc => desc.reverse(),
        };
        ord.then_with(|| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal))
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
    // 网络读写速率（B/s）
    pub fn net_rate(&self) -> f64 {
        self.net_in + self.net_out
    }
    // 磁盘读写速率（B/s）
    pub fn disk_rate(&self) -> f64 {
        self.io_read + self.io_write
    }
}

pub struct AppStat {
    pub name: String,
    pub cpu: f64,
    pub mem_kb: u64,
    pub count: usize,
    pub main_pid: i32, // 0 表示未识别到主进程（不提供退出入口）
    pub tops: Vec<(f64, u64, String)>,
    pub io_read: f64,  // B/s
    pub io_write: f64, // B/s
    pub net_in: f64,  // B/s
    pub net_out: f64, // B/s
}

pub struct Snapshot {
    pub apps: Vec<AppStat>,
    pub system: Option<AppStat>,
    pub total_procs: usize,
    pub has_cpu: bool,
    pub mem: MemInfo,
    pub batt: crate::battery::BatteryInfo,
    pub storage: crate::storage::StorageInfo,
    pub sys_cpu: f64, // 整机 CPU 使用率（0..100，RunCat 口径）
    pub title_idx: usize, // 状态栏轮播索引（前3）
    pub settings: config::Settings, // 采样时的界面配置（看板开关、语言）
}

// 菜单行模型：渲染与菜单解耦，不再用字符串前缀/sentinel 编码语义
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    OpenActivity,
    QuitSelf,
}

pub enum Row {
    Header(String),                                // 表头（菜单用自定义 view；文本仅供 --dump）
    Sep,
    App { idx: usize, text: String },              // idx → Snapshot.apps
    Mem(String),                                   // 三栏看板行（内存/电池/存储）
    Text(String),                                  // 普通等宽行
    Settings(&'static str),                        // 设置子菜单入口（内容由 menu.rs 构建）
    Action { text: &'static str, action: RowAction },
}

impl Row {
    pub fn text(&self) -> &str {
        match self {
            Row::Header(t) | Row::App { text: t, .. } | Row::Mem(t) | Row::Text(t) => t,
            Row::Settings(t) => t,
            Row::Action { text, .. } => text,
            Row::Sep => "",
        }
    }
}

struct Prev {
    cpu_ns: u64,
    io_read: u64,
    io_write: u64,
    at: Instant,
}

pub struct Aggregator {
    meta: HashMap<i32, ProcMeta>,
    prev: HashMap<i32, Prev>,
    last_sample: Option<Instant>,
    host_cpu: sysload::HostCpu,
    title_idx: usize, // 状态栏轮播索引（前3名 CPU 占用者）
}

impl Aggregator {
    pub fn new() -> Self {
        Self {
            meta: HashMap::new(),
            prev: HashMap::new(),
            last_sample: None,
            host_cpu: sysload::HostCpu::new(),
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

    // 返回 (cpu_ns, resident_kb)；resident 只在 rusage 拿不到 footprint 时兜底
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

    // 返回 (io_read, io_write, phys_footprint_bytes)；
    // 内存口径对齐活动监视器「内存」列：ri_phys_footprint（含已压缩/换出的内存），
    // 而非常驻集 resident_size（RSS）
    fn get_rusage(pid: i32) -> Option<(u64, u64, u64)> {
        let mut info = RusageInfoV3::default();
        let ret = unsafe {
            proc_pid_rusage(
                pid,
                RUSAGE_INFO_V3,
                &mut info as *mut _ as *mut c_void,
            )
        };
        if ret == 0 {
            Some((
                info.ri_diskio_bytesread,
                info.ri_diskio_byteswritten,
                info.ri_phys_footprint,
            ))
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

    // 归属应用：从自身向上找父进程链，最终归属链上最外层的用户应用（如 WorkBuddy 拉起的
    // 独立 Computer Use.app 归到 WorkBuddy）；自身不是应用时向上找最近的应用
    fn resolve_app(&self, pid: i32) -> String {
        let mut current = pid;
        let mut seen = HashSet::new();
        let mut app: Option<String> = None;
        while seen.insert(current) {
            match self.meta.get(&current) {
                Some(m) if m.app != SYSTEM_APP => {
                    app = Some(m.app.clone());
                    current = m.ppid;
                }
                Some(m) if app.is_none() => current = m.ppid,
                _ => break,
            }
        }
        app.unwrap_or_else(|| SYSTEM_APP.to_string())
    }

    pub fn sample(&mut self) -> Snapshot {
        let pids = Self::list_pids();
        let now = Instant::now();
        let net = netinfo::read();
        // (cpu_ns, mem_kb, io_read, io_write)
        let mut samples: HashMap<i32, (u64, u64, u64, u64)> = HashMap::with_capacity(pids.len());

        for &pid in &pids {
            self.meta.entry(pid).or_insert_with(|| {
                let ppid = Self::get_ppid(pid);
                let path = Self::get_path(pid);
                let comm = path.rsplit('/').next().unwrap_or("").to_string();
                let app = Self::app_from_path(&path).unwrap_or_else(|| SYSTEM_APP.to_string());
                ProcMeta { ppid, app, comm }
            });
            if let Some((cpu_ns, resident_kb)) = Self::get_sample(pid) {
                let (io_read, io_write, footprint_bytes) = Self::get_rusage(pid).unwrap_or((0, 0, 0));
                let mem_kb = memory_kb(footprint_bytes, resident_kb);
                samples.insert(pid, (cpu_ns, mem_kb, io_read, io_write));
            }
        }

        self.meta.retain(|pid, _| samples.contains_key(pid));
        self.prev.retain(|pid, _| samples.contains_key(pid));

        let dt = self
            .last_sample
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        let has_cpu = (0.5..=120.0).contains(&dt);
        self.last_sample = Some(now);

        // 一次遍历建 app → 最小主进程 pid 映射（ppid==1 中取最小，不拿 helper 顶替），
        // 避免每个新 app 分组时都全量扫一遍 meta
        let mut main_pids: HashMap<&str, i32> = HashMap::new();
        for (&pid, m) in &self.meta {
            if m.ppid == 1 {
                main_pids
                    .entry(m.app.as_str())
                    .and_modify(|p| {
                        if pid < *p {
                            *p = pid;
                        }
                    })
                    .or_insert(pid);
            }
        }

        let mut groups: HashMap<String, AppStat> = HashMap::new();
        for (&pid, &(cpu_ns, mem_kb, io_read, io_write)) in &samples {
            let app = self.resolve_app(pid);
            let g = groups.entry(app.clone()).or_insert_with(|| {
                let main_pid = main_pids.get(app.as_str()).copied().unwrap_or(0);
                AppStat {
                    name: app,
                    cpu: 0.0,
                    mem_kb: 0,
                    count: 0,
                    main_pid,
                    tops: Vec::new(),
                    io_read: 0.0,
                    io_write: 0.0,
                    net_in: 0.0,
                    net_out: 0.0,
                }
            });
            g.mem_kb += mem_kb;
            g.count += 1;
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
            // 网络速率为 netinfo 每秒差分好的 B/s，直接取用
            let (net_in_rate, net_out_rate) = net.get(&pid).copied().unwrap_or((0.0, 0.0));
            g.cpu += cpu;
            g.io_read += read_rate;
            g.io_write += write_rate;
            g.net_in += net_in_rate;
            g.net_out += net_out_rate;
            let comm = self
                .meta
                .get(&pid)
                .map(|m| m.comm.clone())
                .unwrap_or_default();
            g.tops.push((cpu, mem_kb, comm));
            self.prev.insert(pid, Prev { cpu_ns, io_read, io_write, at: now });
        }

        for g in groups.values_mut() {
            g.tops.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            g.tops.truncate(3);
        }

        let mut ranked: Vec<AppStat> = groups.into_values().collect();
        sort_apps(&mut ranked);
        let system = ranked.iter().position(|a| a.name == SYSTEM_APP).map(|i| ranked.remove(i));
        let mem = meminfo::read();
        // 整机 CPU 使用率（决定状态栏指示点闪烁频率）
        let sys_cpu = self.host_cpu.usage();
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
            sys_cpu,
            title_idx: self.title_idx,
            settings: config::settings(),
        }
    }
}

impl Snapshot {
    // 状态栏文本：不含圆点（● 由 objc::setup_status_dot 创建的独立 CALayer 绘制，走 CA 呼吸动画）
    pub fn title(&self) -> String {
        let lang = self.settings.lang;
        if !self.has_cpu {
            return tr(lang, Msg::Sampling).to_string();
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
            Some(a) => crate::objc::fit_status_name(&a.name, &format!(" {:.0}%", a.cpu)),
            None => "0%".to_string(),
        }
    }

    // 生成菜单行模型：行数恒定（表头/应用段固定 APP_ROWS 行/看板无效也占位），
    // 菜单 build/update 据此按固定下标更新，不依赖字符串匹配。
    pub fn render_rows(&self) -> Vec<Row> {
        let lang = self.settings.lang;
        let mut rows = Vec::new();
        rows.push(Row::Header(header_labels(lang).join("\t")));
        rows.push(Row::Sep);

        let scale = self.apps.iter().map(|a| a.cpu).fold(25.0, f64::max);
        for i in 0..layout::APP_ROWS {
            match self.apps.get(i) {
                Some(a) => {
                    // 实时速率（B/s），无流量显示 "-"
                    let net = rate_cell(a.net_rate());
                    let disk = rate_cell(a.disk_rate());
                    let text = format!(
                        "{}\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
                        mini_bar(a.cpu / scale),
                        truncate(&a.name, NAME_W),
                        a.cpu,
                        human_mem(a.mem_kb),
                        a.count,
                        net,
                        disk,
                    );
                    rows.push(Row::App { idx: i, text });
                }
                None => rows.push(Row::Text(String::new())), // 空占位行，保持行数恒定
            }
        }

        let ucpu: f64 = self.apps.iter().map(|a| a.cpu).sum();
        let umem: u64 = self.apps.iter().map(|a| a.mem_kb).sum();
        let ucount: usize = self.apps.iter().map(|a| a.count).sum();
        let unet: f64 = self.apps.iter().map(|a| a.net_rate()).sum();
        let udisk: f64 = self.apps.iter().map(|a| a.disk_rate()).sum();
        rows.push(Row::Sep);
        rows.push(Row::Text(format!(
            "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
            tr(lang, Msg::UserAppsTotal),
            ucpu,
            human_mem(umem),
            ucount,
            rate_cell(unet),
            rate_cell(udisk)
        )));
        let (scpu, smem, scnt, snet, sdisk) = match &self.system {
            Some(s) => (s.cpu, s.mem_kb, s.count, s.net_rate(), s.disk_rate()),
            None => (0.0, 0, 0, 0.0, 0.0),
        };
        rows.push(Row::Text(format!(
            "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
            tr(lang, Msg::SystemBackground),
            scpu,
            human_mem(smem),
            scnt,
            rate_cell(snet),
            rate_cell(sdisk)
        )));
        // 整机负载行：CPU 为 host_statistics 整机口径（0~100%，与呼吸圆点同源）；
        // 内存取整机「已使用内存」（物理口径，≤ 物理内存），不能对上方各行
        // phys_footprint 求和——各进程占用含共享/压缩/换出页，相加会超过物理内存；
        // 进程数/网络/磁盘仍是上方所有行的合计（网络/磁盘为实时速率之和）
        let net_sum = unet + snet;
        let disk_sum = udisk + sdisk;
        let net_cell = rate_cell(net_sum);
        let disk_cell = rate_cell(disk_sum);
        let overall_mem = if self.mem.used_gb > 0.0 {
            format!("{:.2}G", self.mem.used_gb)
        } else {
            human_mem(umem + smem)
        };
        rows.push(Row::Text(format!(
            "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
            tr(lang, Msg::TotalLoad),
            self.sys_cpu,
            overall_mem,
            ucount + scnt,
            net_cell,
            disk_cell
        )));
        rows.push(Row::Sep);
        // 内存详情看板（对应活动监视器内存面板）
        rows.push(Row::Text(tr(lang, Msg::MemorySection).to_string()));
        for line in self.mem.render_lines(lang) {
            rows.push(Row::Mem(line));
        }
        if self.settings.show_battery {
            rows.push(Row::Sep);
            rows.push(Row::Text(tr(lang, Msg::BatterySection).to_string()));
            for line in self.batt.render_lines(lang) {
                rows.push(Row::Mem(line));
            }
        }
        if self.settings.show_storage {
            rows.push(Row::Sep);
            rows.push(Row::Text(tr(lang, Msg::StorageSection).to_string()));
            for line in self.storage.render_lines(lang) {
                rows.push(Row::Mem(line));
            }
        }
        rows.push(Row::Sep);
        rows.push(Row::Settings(tr(lang, Msg::Settings)));
        rows.push(Row::Action { text: tr(lang, Msg::OpenActivity), action: RowAction::OpenActivity });
        rows.push(Row::Action { text: tr(lang, Msg::QuitSelf), action: RowAction::QuitSelf });
        rows
    }
}

const NAME_W: usize = 24; // 按显示宽度：面板加宽后可显示更长名字

fn char_width(c: char) -> usize {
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
}


fn truncate(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw > max_width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out
}

// 优先 phys_footprint（与活动监视器同口径），拿不到时回退 resident_size
fn memory_kb(footprint_bytes: u64, resident_kb: u64) -> u64 {
    if footprint_bytes > 0 {
        footprint_bytes / 1024
    } else {
        resident_kb
    }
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

// 速率单元格：≥1 B/s 用 human_rate，否则显示 "-"（无活动）
fn rate_cell(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1.0 {
        human_rate(bytes_per_sec)
    } else {
        "-".to_string()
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
        ((fraction.sqrt() * W as f64) as usize).clamp(1, W)
    };
    // 固定 5 字符宽度：实心 ▰ / 空心 ▱ 协调配色
    format!("{}{}", "▰".repeat(whole), "▱".repeat(W - whole))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_from_path_handles_bundle_and_helper() {
        assert_eq!(
            Aggregator::app_from_path("/Applications/Safari.app/Contents/MacOS/Safari"),
            Some("Safari".to_string())
        );
        assert_eq!(
            Aggregator::app_from_path(
                "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)"
            ),
            Some("Google Chrome".to_string())
        );
        assert_eq!(Aggregator::app_from_path("/usr/sbin/syslogd"), None);
        // 末尾段是 .app 本身（无下级路径）不算应用
        assert_eq!(Aggregator::app_from_path("/Applications/Foo.app"), None);
    }

    #[test]
    fn resolve_app_merges_child_app_into_parent() {
        let mut agg = Aggregator::new();
        let meta = |ppid, app: &str| ProcMeta {
            ppid,
            app: app.to_string(),
            comm: String::new(),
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
        assert_eq!(truncate("abcdefghij", 4), "abcd");
        // 中文按 2 格算：3 个中文宽 6，上限 5 只能放 2 个
        assert_eq!(truncate("中文测试", 5), "中文");
        // 中文按 2 格算："ab"(2) + "中"(2) 正好 4
        assert_eq!(truncate("ab中文", 4), "ab中");
        assert_eq!(truncate("ab中文", 3), "ab");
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
        let labels = header_labels(Lang::Zh);
        assert_eq!(labels.len(), layout::COLUMNS.len());
        assert_eq!(labels[0], "应用");
        let cpu = &labels[1];
        assert!(
            cpu == "CPU ↓" || cpu == "CPU ↑",
            "排序列应带方向箭头，实际: {}",
            cpu
        );
        assert_eq!(labels[4].trim_end_matches(" ↓").trim_end_matches(" ↑"), "网络");
        assert_eq!(labels[5].trim_end_matches(" ↓").trim_end_matches(" ↑"), "磁盘");

        let en = header_labels(Lang::En);
        assert_eq!(en[0], "App");
        assert!(en[1].starts_with("CPU "));
        assert_eq!(en[4].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Net");
        assert_eq!(en[5].trim_end_matches(" ↓").trim_end_matches(" ↑"), "Disk");
    }

    #[test]
    fn sort_dir_toggles_and_resets_on_new_column() {
        let def = SortPref { key: SortKey::Cpu, dir: SortDir::Desc };
        // 点当前列切换方向
        let asc = next_sort_pref(def, SortKey::Cpu);
        assert_eq!((asc.key, asc.dir), (SortKey::Cpu, SortDir::Asc));
        let desc = next_sort_pref(asc, SortKey::Cpu);
        assert_eq!((desc.key, desc.dir), (SortKey::Cpu, SortDir::Desc));
        // 点新列重置为降序
        let mem = next_sort_pref(asc, SortKey::Mem);
        assert_eq!((mem.key, mem.dir), (SortKey::Mem, SortDir::Desc));
    }

    #[test]
    fn sort_names_roundtrip_for_persistence() {
        for key in [SortKey::Cpu, SortKey::Mem, SortKey::Count, SortKey::Disk, SortKey::Net] {
            assert_eq!(SortKey::from_name(key.as_name()), Some(key));
        }
        assert_eq!(SortKey::from_name("unknown"), None);
        assert_eq!(SortDir::from_name(SortDir::Asc.as_name()), Some(SortDir::Asc));
        assert_eq!(SortDir::from_name(SortDir::Desc.as_name()), Some(SortDir::Desc));
        assert_eq!(SortDir::from_name(""), None);
        assert_eq!(SortDir::Asc.arrow(), "↑");
        assert_eq!(SortDir::Desc.arrow(), "↓");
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
        assert!(SortKey::from_index(0).is_none());
        assert_eq!(SortKey::from_index(1), Some(SortKey::Cpu));
        assert_eq!(SortKey::from_index(4), Some(SortKey::Net));
        assert_eq!(SortKey::from_index(5), Some(SortKey::Disk));
        assert!(SortKey::from_index(6).is_none());
    }

    #[test]
    fn mini_bar_range() {
        assert_eq!(mini_bar(0.0), "▱▱▱▱▱");
        assert_eq!(mini_bar(1.0), "▰▰▰▰▰");
        assert_eq!(mini_bar(0.01).chars().count(), 5);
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
            cpu,
            mem_kb,
            count,
            main_pid: 0,
            tops: vec![],
            io_read: disk_rate,
            io_write: 0.0,
            net_in: net_rate,
            net_out: 0.0,
        }
    }

    fn names(apps: &[AppStat]) -> Vec<&str> {
        apps.iter().map(|a| a.name.as_str()).collect()
    }

    fn sample_snap(apps: Vec<AppStat>) -> Snapshot {
        let total_procs = apps.len();
        Snapshot {
            apps,
            system: None,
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
            title_idx: 0,
            settings: config::Settings {
                show_battery: true,
                show_storage: true,
                lang: Lang::Zh,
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
        let app = sample_app("A", 10.0, 1024, 1, 2048.0, 1_572_864.0);
        let mut snap = sample_snap(vec![app]);
        snap.system = Some(sample_app("系统/后台", 1.0, 0, 2, 1024.0, 512.0));
        let rows = snap.render_rows();
        let find = |label: &str| {
            rows.iter()
                .find_map(|r| match r {
                    Row::Text(t) if t.contains(label) => Some(t.clone()),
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
        let snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        let rows = snap.render_rows();
        assert_eq!(rows.iter().filter(|r| !matches!(r, Row::Sep)).count(), 31);
        assert_eq!(rows.iter().filter(|r| matches!(r, Row::Header(_))).count(), 1);
        assert_eq!(rows.iter().filter(|r| matches!(r, Row::Settings(_))).count(), 1);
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
            (layout::APP_ROWS - 1) + 3 + 3 // 占位应用行 + 用户/系统/整机合计 + 三个看板标题
        );
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Mem(_))).count(),
            4 + 2 + 1 // 内存 4 行 + 电池固定 2 行 + 存储固定 1 行
        );
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Action { .. })).count(),
            2
        );
    }

    #[test]
    fn render_rows_shows_overall_system_metrics() {
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.sys_cpu = 43.7;
        let rows = snap.render_rows();
        let row = rows
            .iter()
            .find_map(|r| match r {
                Row::Text(t) if t.contains("整机负载") => Some(t.clone()),
                _ => None,
            })
            .expect("缺少整机负载行");
        assert!(row.contains("43.7%"));
        assert!(row.contains("12.00G")); // 整机已使用内存（mem.used_gb），不是各行 footprint 之和
        assert!(row.contains("2p"));
        assert_eq!(row.matches('\t').count(), 6); // 与表格其余行同样 7 列
        snap.settings.lang = Lang::En;
        let rows = snap.render_rows();
        assert!(rows.iter().any(|r| matches!(r, Row::Text(t) if t.contains("Overall Load") && t.contains("43.7%"))));
    }

    #[test]
    fn hiding_panels_removes_their_rows() {
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        let full = snap.render_rows().iter().filter(|r| !matches!(r, Row::Sep)).count();
        snap.settings.show_battery = false;
        let no_batt = snap.render_rows();
        let no_batt_count = no_batt.iter().filter(|r| !matches!(r, Row::Sep)).count();
        assert_eq!(no_batt_count, full - 3); // 标题 + 2 行数据
        assert!(!no_batt.iter().any(|r| matches!(r, Row::Text(t) if t == "电池状态")));

        snap.settings.show_storage = false;
        let no_storage = snap.render_rows();
        assert_eq!(
            no_storage.iter().filter(|r| !matches!(r, Row::Sep)).count(),
            no_batt_count - 2 // 标题 + 1 行数据
        );
        assert!(!no_storage.iter().any(|r| matches!(r, Row::Text(t) if t == "存储状态")));
        // 核心内容与操作项仍在
        assert!(no_storage.iter().any(|r| matches!(r, Row::Settings(_))));
        assert_eq!(no_storage.iter().filter(|r| matches!(r, Row::Action { .. })).count(), 2);
    }

    #[test]
    fn english_settings_render_english_rows() {
        let mut snap = sample_snap(vec![sample_app("A", 12.0, 1024, 2, 0.0, 0.0)]);
        snap.settings.lang = Lang::En;
        let rows = snap.render_rows();
        assert!(rows.iter().any(|r| matches!(r, Row::Text(t) if t == "Memory")));
        assert!(rows.iter().any(|r| matches!(r, Row::Text(t) if t == "Battery")));
        assert!(rows.iter().any(|r| matches!(r, Row::Text(t) if t == "Storage")));
        assert!(rows.iter().any(|r| matches!(r, Row::Settings("Settings"))));
        assert!(rows.iter().any(|r| matches!(r, Row::Action { text, .. } if *text == "Quit X-Monitor")));
        let header = rows.iter().find_map(|r| match r {
            Row::Header(t) => Some(t.clone()),
            _ => None,
        });
        assert!(header.unwrap().starts_with("App\tCPU"));
    }

    #[test]
    fn title_rotates_and_always_shows_dot() {
        let mut snap = sample_snap(vec![
            sample_app("A", 50.0, 0, 1, 0.0, 0.0),
            sample_app("B", 20.0, 0, 1, 0.0, 0.0),
            sample_app("C", 80.0, 0, 1, 0.0, 0.0),
        ]);
        snap.title_idx = 0;
        assert_eq!(snap.title(), "C 80%");
        snap.title_idx = 1;
        assert_eq!(snap.title(), "A 50%");
        snap.title_idx = 2;
        assert_eq!(snap.title(), "B 20%");
        snap.has_cpu = false;
        assert_eq!(snap.title(), "采集中…");
        snap.settings.lang = Lang::En;
        assert_eq!(snap.title(), "Sampling…");
    }

    #[test]
    fn title_shortens_long_app_names_with_ellipsis() {
        // 11pt 下普通长度名字完整显示
        let mut snap = sample_snap(vec![sample_app("WorkBuddy", 40.0, 0, 1, 0.0, 0.0)]);
        snap.title_idx = 0;
        assert_eq!(snap.title(), "WorkBuddy 40%");
        // 超长名按实测宽度截断并保留百分比
        let mut long = sample_snap(vec![sample_app(
            "AnExtremelyLongApplicationNameForTesting",
            40.0,
            0,
            1,
            0.0,
            0.0,
        )]);
        long.title_idx = 0;
        let t = long.title();
        assert!(t.starts_with("An"));
        assert!(t.ends_with("… 40%"));
    }

    #[test]
    fn title_falls_back_to_top_when_all_below_ten() {
        let mut snap = sample_snap(vec![
            sample_app("A", 3.0, 0, 1, 0.0, 0.0),
            sample_app("B", 7.0, 0, 1, 0.0, 0.0),
        ]);
        snap.title_idx = 2;
        assert_eq!(snap.title(), "B 7%"); // 仅 1 项时索引钳到 0
    }
}
