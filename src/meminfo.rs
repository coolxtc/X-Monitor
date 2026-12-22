// 内存详情采集：host_statistics64 + sysctlbyname 纯 FFI，零子进程。
// 对应活动监视器内存看板的字段。

use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

// 字段仅为 C ABI 布局占位（部分未读取），不可增删或调整顺序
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
}

// struct xsw_usage（sys/sysctl.h）
#[repr(C)]
struct XswUsage {
    total: u64,
    avail: u64,
    used: u64,
    pagesize: u32,
    encrypted: i32,
}

#[link(name = "System", kind = "dylib")]
extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut c_void, count: *mut u32) -> i32;
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> i32;
}

const HOST_VM_INFO64: i32 = 4;

// 内存压力：档位取内核 kern.memorystatus_vm_pressure_level（1=正常 2=警告 4=紧张，
// 与活动监视器绿/黄/红同源），界面上只显示档位名称，不显示百分数。
// kern.memorystatus_level 虽被 memory_pressure 称为 "System-wide memory free percentage"，
// 但 XNU 实际口径是 (active + inactive + free + speculative) / 总页数——包含活跃应用内存
// 与文件缓存，并非真正空闲 RAM（实际 free 页常不足 1%），显示出来会让人误以为内存大量空闲，
// 因此不再展示，仅在读不到内核档位（0）时用于兜底分档。
const PRESSURE_STATE_NORMAL: u64 = 1;
const PRESSURE_STATE_WARNING: u64 = 2;
const PRESSURE_STATE_CRITICAL: u64 = 4;
const PRESSURE_WARN: u64 = 60;
const PRESSURE_CRITICAL: u64 = 30;

pub struct MemInfo {
    pub pressure_free: u64, // 内核可用非压缩内存比例（kern.memorystatus_level，非真正空闲 RAM）
    pub pressure_state: u64, // 内核压力档位（1/2/4；0=未知走兜底）
    pub physical_gb: f64,
    pub used_gb: f64,
    pub cached_gb: f64,
    pub swap_used_gb: f64,
    pub app_gb: f64,
    pub wired_gb: f64,
    pub compressed_gb: f64,
}

// 仅接受内核回写长度恰好等于目标类型宽度的结果，不依赖端序/零初始化
fn sysctl_u64(name: &CStr) -> Option<u64> {
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let ret = unsafe {
        sysctlbyname(
            name.as_ptr(),
            &mut value as *mut _ as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret == 0 && len == std::mem::size_of::<u64>() {
        Some(value)
    } else {
        None
    }
}

// 读 int 型 sysctl（kern.memorystatus_level / kern.memorystatus_vm_pressure_level 均为 4 字节）
fn sysctl_i32(name: &CStr) -> Option<i32> {
    let mut value: i32 = 0;
    let mut len = std::mem::size_of::<i32>();
    let ret = unsafe {
        sysctlbyname(
            name.as_ptr(),
            &mut value as *mut _ as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret == 0 && len == std::mem::size_of::<i32>() {
        Some(value)
    } else {
        None
    }
}

fn page_size() -> u64 {
    static PAGE_SIZE: OnceLock<u64> = OnceLock::new();
    *PAGE_SIZE.get_or_init(|| sysctl_u64(c"hw.pagesize").unwrap_or(4096))
}

// 物理内存恒定不变，读一次缓存
fn physical_gb() -> f64 {
    static PHYSICAL_GB: OnceLock<f64> = OnceLock::new();
    *PHYSICAL_GB.get_or_init(|| {
        sysctl_u64(c"hw.memsize").unwrap_or(16 * 1024 * 1024 * 1024) as f64
            / 1024.0
            / 1024.0
            / 1024.0
    })
}

fn pages_to_gb(pages: u64, page: u64) -> f64 {
    pages as f64 * page as f64 / 1024.0 / 1024.0 / 1024.0
}

// 直接读 vm.swapusage 结构体（xsw_usage），零子进程
fn read_swap_used_gb() -> f64 {
    let mut usage = XswUsage {
        total: 0,
        avail: 0,
        used: 0,
        pagesize: 0,
        encrypted: 0,
    };
    let mut len = std::mem::size_of::<XswUsage>();
    let ret = unsafe {
        sysctlbyname(
            c"vm.swapusage".as_ptr(),
            &mut usage as *mut _ as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret == 0 && len as usize == std::mem::size_of::<XswUsage>() {
        usage.used as f64 / 1024.0 / 1024.0 / 1024.0
    } else {
        0.0
    }
}

// 缓存 host port：mach_host_self() 每次调用都会递增 send right 引用，不能每周期重复取
pub fn host_port() -> u32 {
    static HOST_PORT: OnceLock<u32> = OnceLock::new();
    *HOST_PORT.get_or_init(|| unsafe { mach_host_self() })
}

fn vm_stats() -> Option<VmStatistics64> {
    let mut info = VmStatistics64::default();
    let mut count = (std::mem::size_of::<VmStatistics64>() / 4) as u32;
    let ret = unsafe {
        host_statistics64(
            host_port(),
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

// 返回 (used_gb, cached_gb, wired_gb, app_gb, compressed_gb)，纯函数便于单测
fn compute_usage(st: &VmStatistics64, page: u64) -> (f64, f64, f64, f64, f64) {
    let wired = pages_to_gb(st.wire_count as u64, page);
    let compressed = pages_to_gb(st.compressor_page_count as u64, page);
    let anon = pages_to_gb(st.internal_page_count as u64, page);
    let purge = pages_to_gb(st.purgeable_count as u64, page);
    let app = (anon - purge).max(0.0);
    let cached = pages_to_gb(st.external_page_count as u64, page) + purge;
    // 关键：已用含完整 anonymous，不扣 purgeable
    let used = anon + wired + compressed;
    (used, cached, wired, app, compressed)
}

pub fn read() -> MemInfo {
    let physical = physical_gb();
    // int 型 sysctl 负值视为无效，走现有兜底（level 缺省 100、state 缺省 0）
    let pressure_free = sysctl_i32(c"kern.memorystatus_level")
        .filter(|&v| v >= 0)
        .map_or(100, |v| v as u64);
    let pressure_state = sysctl_i32(c"kern.memorystatus_vm_pressure_level")
        .filter(|&v| v >= 0)
        .map_or(0, |v| v as u64);
    let page = page_size();

    // 活动监视器精确口径（实测对齐）：
    //   App 内存   = 匿名页(internal) - 可清除页(purgeable)
    //   已缓存文件 = 文件页(external) + 可清除页(purgeable)
    //   已使用内存 = 匿名页(internal, **不减 purgeable**) + 联动(wired) + 压缩(compressor_page_count)
    //   压缩器显示 = compressor_page_count × 页大小（非 compressor_bytes_used）
    let (used_gb, cached_gb, wired_gb, app_gb, compressed_gb) = vm_stats()
        .map(|st| compute_usage(&st, page))
        .unwrap_or((0.0, 0.0, 0.0, 0.0, 0.0));
    let swap_used = read_swap_used_gb();

    MemInfo {
        pressure_free,
        pressure_state,
        physical_gb: physical,
        used_gb,
        cached_gb,
        swap_used_gb: swap_used,
        app_gb,
        wired_gb,
        compressed_gb,
    }
}

impl MemInfo {
    pub fn render_lines(&self, lang: crate::i18n::Lang) -> Vec<String> {
        use crate::i18n::{tr, Msg};
        // 三栏布局：左栏只放内存压力（单独一列），中栏物理/已用/缓存/交换，右栏 App/联动/压缩
        let label = format!(
            "{}: {}",
            tr(lang, Msg::MemoryPressure),
            level_name(self.pressure_state, self.pressure_free, lang)
        );
        vec![
            format!(
                "{}\t{}: {:.2} GB\t{}: {:.2} GB",
                label,
                tr(lang, Msg::PhysicalMemory),
                self.physical_gb,
                tr(lang, Msg::AppMemory),
                self.app_gb
            ),
            format!(
                "\t{}: {:.2} GB\t{}: {:.2} GB",
                tr(lang, Msg::UsedMemory),
                self.used_gb,
                tr(lang, Msg::WiredMemory),
                self.wired_gb
            ),
            format!(
                "\t{}: {:.2} GB\t{}: {:.2} GB",
                tr(lang, Msg::CachedFiles),
                self.cached_gb,
                tr(lang, Msg::Compressed),
                self.compressed_gb
            ),
            format!("\t{}: {:.2} GB", tr(lang, Msg::SwapUsed), self.swap_used_gb),
        ]
    }
}

// state 为内核压力档位；未知时按空闲百分比兜底分档（状态栏内存模式与通知共用）
pub fn level_name(state: u64, free_percent: u64, lang: crate::i18n::Lang) -> &'static str {
    use crate::i18n::{tr, Msg};
    match state {
        PRESSURE_STATE_NORMAL => tr(lang, Msg::Normal),
        PRESSURE_STATE_WARNING => tr(lang, Msg::Warning),
        PRESSURE_STATE_CRITICAL => tr(lang, Msg::Critical),
        _ => {
            if free_percent >= PRESSURE_WARN {
                tr(lang, Msg::Normal)
            } else if free_percent >= PRESSURE_CRITICAL {
                tr(lang, Msg::Warning)
            } else {
                tr(lang, Msg::Critical)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn level_name_follows_kernel_state_with_free_fallback() {
        // 内核档位为准：即使空闲百分比很高，内核报警告/紧张也照实显示
        assert_eq!(level_name(PRESSURE_STATE_NORMAL, 70, Lang::Zh), "正常");
        assert_eq!(level_name(PRESSURE_STATE_WARNING, 70, Lang::Zh), "警告");
        assert_eq!(level_name(PRESSURE_STATE_CRITICAL, 70, Lang::Zh), "紧张");
        assert_eq!(
            level_name(PRESSURE_STATE_CRITICAL, 70, Lang::En),
            "Critical"
        );
        // 档位缺失（0）时按空闲百分比兜底
        assert_eq!(level_name(0, PRESSURE_WARN + 10, Lang::Zh), "正常");
        assert_eq!(level_name(0, PRESSURE_WARN, Lang::Zh), "正常");
        assert_eq!(level_name(0, PRESSURE_WARN - 1, Lang::Zh), "警告");
        assert_eq!(level_name(0, PRESSURE_CRITICAL, Lang::Zh), "警告");
        assert_eq!(level_name(0, PRESSURE_CRITICAL - 1, Lang::Zh), "紧张");
    }

    #[test]
    fn pages_to_gb_uses_page_size() {
        assert_eq!(pages_to_gb(262_144, 4096), 1.0);
        assert_eq!(pages_to_gb(0, 4096), 0.0);
    }

    #[test]
    fn compute_usage_matches_activity_monitor_formulas() {
        // page = 4096 时 262144 页 = 1 GiB
        let st = VmStatistics64 {
            wire_count: 131_072,           // 0.5 GiB
            purgeable_count: 65_536,       // 0.25 GiB
            compressor_page_count: 32_768, // 0.125 GiB
            external_page_count: 131_072,  // 0.5 GiB
            internal_page_count: 262_144,  // 1 GiB
            ..Default::default()
        };
        let (used, cached, wired, app, compressed) = compute_usage(&st, 4096);
        assert!((used - 1.625).abs() < 1e-9); // 匿名 + 联动 + 压缩（不扣 purgeable）
        assert!((cached - 0.75).abs() < 1e-9); // 文件页 + 可清除页
        assert!((wired - 0.5).abs() < 1e-9);
        assert!((app - 0.75).abs() < 1e-9); // 匿名 - 可清除页
        assert!((compressed - 0.125).abs() < 1e-9);
    }

    #[test]
    fn compute_usage_clamps_app_when_purgeable_exceeds_anon() {
        // 可清除页大于匿名页时 App 内存钳到 0，已用与缓存仍按各自公式计算
        let st = VmStatistics64 {
            purgeable_count: 65_536,      // 0.25 GiB
            internal_page_count: 32_768,  // 0.125 GiB
            external_page_count: 131_072, // 0.5 GiB
            ..Default::default()
        };
        let (used, cached, _, app, _) = compute_usage(&st, 4096);
        assert_eq!(app, 0.0);
        assert!((cached - 0.75).abs() < 1e-9);
        assert!((used - 0.125).abs() < 1e-9); // 已用不减 purgeable
    }

    #[test]
    fn sysctl_helpers_accept_real_kernel_keys() {
        // 长度校验后，u64 键（8 字节）与 int 键（4 字节）都应读成功
        assert!(sysctl_u64(c"hw.memsize").is_some_and(|v| v > 0));
        assert!(sysctl_u64(c"hw.pagesize").is_some_and(|v| v > 0));
        assert!(sysctl_i32(c"kern.memorystatus_level").is_some());
        assert!(sysctl_i32(c"kern.memorystatus_vm_pressure_level").is_some());
    }

    #[test]
    fn render_lines_is_fixed_four_rows() {
        let info = MemInfo {
            pressure_free: 68,
            pressure_state: PRESSURE_STATE_NORMAL,
            physical_gb: 16.0,
            used_gb: 12.39,
            cached_gb: 4.84,
            swap_used_gb: 3.48,
            app_gb: 5.96,
            wired_gb: 3.57,
            compressed_gb: 1.43,
        };
        let lines = info.render_lines(Lang::Zh);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("内存压力: 正常\t"));
        assert!(lines[0].contains("物理内存: 16.00 GB"));
        assert!(lines[1].contains("已使用内存: 12.39 GB"));
        assert!(lines[2].contains("已压缩: 1.43 GB"));
        assert!(lines[3].contains("已用交换: 3.48 GB"));

        let en = info.render_lines(Lang::En);
        assert_eq!(en.len(), 4);
        assert!(en[0].starts_with("Mem Pressure: Normal\t"));
        assert!(en[0].contains("Physical Memory: 16.00 GB"));
        assert!(en[1].contains("Memory Used: 12.39 GB"));
        assert!(en[2].contains("Compressed: 1.43 GB"));
        assert!(en[3].contains("Swap Used: 3.48 GB"));
    }
}
