// 内存详情采集：host_statistics64 + sysctlbyname 纯 FFI，零子进程。
// 对应活动监视器内存看板的字段。

use std::ffi::{c_char, c_void};

#[repr(C)]
#[derive(Default, Clone, Copy)]
#[allow(dead_code)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
    swapped_count: u64,
}

#[link(name = "System", kind = "dylib")]
extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics64(
        host: u32,
        flavor: i32,
        info: *mut c_void,
        count: *mut u32,
    ) -> i32;
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> i32;
}

const HOST_VM_INFO64: i32 = 4;
const PAGE_SIZE: u64 = 4096;

fn page_gb(pages: u64) -> f64 {
    pages as f64 * PAGE_SIZE as f64 / 1024.0 / 1024.0 / 1024.0
}

pub struct MemInfo {
    pub pressure: String,
    pub pressure_level: u64,
    pub physical_gb: f64,
    pub used_gb: f64,
    pub cached_gb: f64,
    pub swap_used_gb: f64,
    pub app_gb: f64,
    pub wired_gb: f64,
    pub compressed_mb: f64,
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let ret = unsafe {
        sysctlbyname(
            c.as_ptr(),
            &mut value as *mut _ as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret == 0 {
        Some(value)
    } else {
        None
    }
}

// sysctlbyname 读 swapusage 返回二进制结构（非字符串），改用 sysctl 子进程。
// 缓存 30 秒：swap 变化慢，避免每轮 fork（~5ms）。
static SWAP_CACHE: std::sync::OnceLock<std::sync::Mutex<(f64, std::time::Instant)>> =
    std::sync::OnceLock::new();

fn read_swap_usage() -> f64 {
    let cache = SWAP_CACHE.get_or_init(|| {
        std::sync::Mutex::new((0.0, std::time::Instant::now() - std::time::Duration::from_secs(31)))
    });
    {
        let c = cache.lock().unwrap();
        if c.1.elapsed() < std::time::Duration::from_secs(30) {
            return c.0;
        }
    }
    let value = read_swap_usage_fresh();
    if let Ok(mut c) = cache.lock() {
        *c = (value, std::time::Instant::now());
    }
    value
}

fn read_swap_usage_fresh() -> f64 {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .arg("-n")
        .arg("vm.swapusage")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let parts: Vec<&str> = out.split_whitespace().collect();
    for i in 0..parts.len().saturating_sub(2) {
        if parts[i] == "used" {
            let s = parts[i + 2]; // "used" "=" "7036.75M"
            if !s.ends_with('M') && !s.ends_with('G') {
                continue;
            }
            let num = if let Some(v) = s.strip_suffix('M') {
                v.parse::<f64>().unwrap_or(0.0) / 1024.0
            } else if let Some(v) = s.strip_suffix('G') {
                v.parse::<f64>().unwrap_or(0.0)
            } else {
                0.0
            };
            return num;
        }
    }
    0.0
}

fn vm_stats() -> Option<VmStatistics64> {
    let mut info = VmStatistics64::default();
    let mut count = (std::mem::size_of::<VmStatistics64>() / 4) as u32;
    let ret = unsafe {
        host_statistics64(
            mach_host_self(),
            HOST_VM_INFO64,
            &mut info as *mut _ as *mut c_void,
            &mut count,
        )
    };
    if ret == 0 {
        Some(info)
    } else {
        None
    }
}

pub fn read() -> MemInfo {
    let physical = sysctl_u64("hw.memsize").unwrap_or(16 * 1024 * 1024 * 1024) as f64 / 1024.0 / 1024.0 / 1024.0;
    let pressure_level = sysctl_u64("kern.memorystatus_level").unwrap_or(100);

    // 活动监视器精确口径（实测对齐）：
    //   App 内存   = 匿名页(internal) - 可清除页(purgeable)
    //   已缓存文件 = 文件页(external) + 可清除页(purgeable)
    //   已使用内存 = 匿名页(internal, **不减 purgeable**) + 联动(wired) + 压缩(compressor_page_count)
    //   压缩器显示 = compressor_page_count × 页大小（非 compressor_bytes_used）
    let (used_gb, cached_gb, wired_gb, app_gb, compressed_gb) = if let Some(st) = vm_stats() {
        let wired = page_gb(st.wire_count as u64);
        let compressed = page_gb(st.compressor_page_count as u64);
        let anon = page_gb(st.internal_page_count as u64);
        let purge = page_gb(st.purgeable_count as u64);
        let app = (anon - purge).max(0.0);
        let cached = page_gb(st.external_page_count as u64) + purge;
        // 关键：已用含完整 anonymous，不扣 purgeable
        let used = anon + wired + compressed;
        (used, cached, wired, app, compressed)
    } else {
        (0.0, 0.0, 0.0, 0.0, 0.0)
    };
    let swap_used = read_swap_usage();

    // kern.memorystatus_level = 系统空闲内存百分比（与 memory_pressure 命令一致）
    // 活动监视器压力图：≥60% 绿(正常)，30-60% 黄(警告)，<30% 红(紧张)
    let pressure = if pressure_level >= 60 {
        "正常"
    } else if pressure_level >= 30 {
        "警告"
    } else {
        "紧张"
    };

    MemInfo {
        pressure: pressure.to_string(),
        pressure_level,
        physical_gb: physical,
        used_gb,
        cached_gb,
        swap_used_gb: swap_used,
        app_gb,
        wired_gb,
        compressed_mb: compressed_gb * 1024.0,
    }
}

impl MemInfo {
    pub fn render_lines(&self) -> Vec<String> {
        // 三栏紧凑布局（tab 分隔，tabStops 定位）：每栏 2-3 行，消除左栏空白
        // 左=内存压力·物理内存·已用交换 / 中=已使用·已缓存·已压缩 / 右=App·联动
        let label = format!("内存压力: {} ({}%)", level_name(self.pressure_level), self.pressure_level);
        vec![
            format!("{}\t已使用内存: {:.2} GB\tApp 内存: {:.2} GB", label, self.used_gb, self.app_gb),
            format!("物理内存: {:.2} GB\t已缓存文件: {:.2} GB\t联动内存: {:.2} GB",
                self.physical_gb, self.cached_gb, self.wired_gb),
            format!("已用交换: {:.2} GB\t已压缩: {:.2} GB",
                self.swap_used_gb, self.compressed_mb / 1024.0),
        ]
    }
}

fn level_name(level: u64) -> &'static str {
    if level >= 60 { "正常" } else if level >= 30 { "警告" } else { "紧张" }
}
