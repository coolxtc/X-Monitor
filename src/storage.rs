// 存储状态：容量用 statfs 数据卷 /System/Volumes/Data（失败回退根卷 /），纯 FFI；
// 健康信息（S.M.A.R.T. / 寿命消耗 / 通电时长 / 设备型号）来自低频 diskutil -plist 缓存，
// 仅在菜单展开时刷新（5 分钟 TTL），不在 5s/10s 采样主循环里 fork。
// 注意：链接的是 legacy `statfs` ABI（i16/i16 开头 + 8 字节 long 字段），不是 INODE64 新布局。
// 缓冲区按 legacy struct statfs 完整大小 2168 字节分配，不依赖当前内核实际写入长度；
// 改动布局前先对照 /usr/include/sys/mount.h 实测 sizeof/offset。
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const HEALTH_TTL: Duration = Duration::from_secs(300);

const STATFS_LEGACY_SIZE: usize = 2168;
const STATFS_FIELDS_SIZE: usize = 64; // 到 f_ffree 结束（含对齐）

#[repr(C)]
struct StatFs {
    f_otype: i16,
    f_oflags: i16,
    f_bsize: i64,
    f_iosize: i64,
    f_blocks: i64,
    f_bfree: i64,
    f_bavail: i64,
    f_files: i64,
    f_ffree: i64,
    // 后续字段不需要，但 statfs 可能写出整个结构体
    _pad: [u8; STATFS_LEGACY_SIZE - STATFS_FIELDS_SIZE],
}
impl StatFs {
    fn zeroed() -> Self {
        Self {
            f_otype: 0,
            f_oflags: 0,
            f_bsize: 0,
            f_iosize: 0,
            f_blocks: 0,
            f_bfree: 0,
            f_bavail: 0,
            f_files: 0,
            f_ffree: 0,
            _pad: [0; STATFS_LEGACY_SIZE - STATFS_FIELDS_SIZE],
        }
    }
}

extern "C" {
    fn statfs(path: *const std::ffi::c_char, buf: *mut c_void) -> i32;
}

#[derive(Default, Clone, Copy)]
pub struct StorageInfo {
    pub total_gb: f64,
    pub used_gb: f64,
    pub used_pct: f64,
    pub valid: bool,
}

// 单卷 statfs；返回失败或 f_blocks 为 0 视为无效
fn statfs_volume(path: *const std::ffi::c_char) -> Option<StorageInfo> {
    let mut s = StatFs::zeroed();
    let ret = unsafe { statfs(path, &mut s as *mut StatFs as *mut c_void) };
    if ret != 0 || s.f_blocks == 0 {
        return None;
    }
    let gb = 1_000_000_000.0; // 十进制 GB，与活动监视器一致（500GB 盘）
    let total = s.f_blocks as f64 * s.f_bsize as f64 / gb;
    let free = s.f_bavail as f64 * s.f_bsize as f64 / gb;
    let used = total - free;
    Some(StorageInfo {
        total_gb: total,
        used_gb: used,
        used_pct: if total > 0.0 {
            used / total * 100.0
        } else {
            0.0
        },
        valid: true,
    })
}

pub fn read() -> StorageInfo {
    // 非标准 APFS 布局/单卷系统下数据卷可能不存在，回退根卷
    statfs_volume(c"/System/Volumes/Data".as_ptr())
        .or_else(|| statfs_volume(c"/".as_ptr()))
        .unwrap_or_default()
}

// 磁盘健康信息（来自 diskutil -plist，低频缓存）
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct HealthInfo {
    pub smart: Option<String>,
    pub solid_state: Option<bool>,
    pub wear_pct: Option<i64>,
    pub power_on_hours: Option<i64>,
}

static HEALTH: OnceLock<Mutex<(Option<HealthInfo>, Option<Instant>)>> = OnceLock::new();

pub fn health() -> HealthInfo {
    HEALTH
        .get_or_init(|| Mutex::new((None, None)))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .clone()
        .unwrap_or_default()
}

// 菜单展开时调用；TTL 内不重复 fork diskutil
pub fn refresh_health(force: bool) {
    let cell = HEALTH.get_or_init(|| Mutex::new((None, None)));
    {
        let guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        if !force {
            if let (Some(_), Some(at)) = &*guard {
                if at.elapsed() < HEALTH_TTL {
                    return;
                }
            }
        }
    }
    let info = probe_health();
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    *guard = (Some(info), Some(Instant::now()));
}

fn run_diskutil_plist(target: &str) -> crate::objc::Id {
    match std::process::Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist", target])
        .output()
    {
        Ok(out) if out.status.success() => crate::objc::plist_dict_from_bytes(&out.stdout),
        _ => std::ptr::null_mut(),
    }
}

// 从卷定位物理整盘：APFS 容器的 ParentWholeDisk 再往上一层才是物理盘
fn whole_disk_from_volume(vol: crate::objc::Id) -> Option<String> {
    let first = crate::objc::plist_string(vol, "ParentWholeDisk")?;
    let container = run_diskutil_plist(&first);
    if container.is_null() {
        return Some(first);
    }
    let parent = crate::objc::plist_string(container, "ParentWholeDisk");
    crate::objc::release(container);
    match parent {
        Some(p) if p != first => Some(p),
        _ => Some(first),
    }
}

fn probe_health() -> HealthInfo {
    let vol = run_diskutil_plist("/System/Volumes/Data");
    if vol.is_null() {
        return HealthInfo::default();
    }
    let whole = whole_disk_from_volume(vol);
    crate::objc::release(vol);
    let Some(whole) = whole else {
        return HealthInfo::default();
    };
    let disk = run_diskutil_plist(&whole);
    if disk.is_null() {
        return HealthInfo::default();
    }
    let mut info = HealthInfo {
        smart: crate::objc::plist_string(disk, "SMARTStatus"),
        solid_state: crate::objc::plist_bool(disk, "SolidState"),
        wear_pct: None,
        power_on_hours: None,
    };
    let smart = crate::objc::plist_dict_value(disk, "SMARTDeviceSpecificKeysMayVaryNotGuaranteed");
    if !smart.is_null() {
        info.wear_pct = crate::objc::plist_i64(smart, "PERCENTAGE_USED");
        info.power_on_hours = crate::objc::plist_i64(smart, "POWER_ON_HOURS_0")
            .or_else(|| crate::objc::plist_i64(smart, "POWER_ON_HOURS_1"));
        crate::objc::release(smart);
    }
    crate::objc::release(disk);
    info
}

impl HealthInfo {
    // 固定输出 1 行（按 BOARD_TABS 三栏），无效时显示占位，保持菜单行数恒定
    pub fn render_line(&self, lang: crate::i18n::Lang) -> String {
        use crate::i18n::{tr, Msg};
        let smart = match self.smart.as_deref() {
            Some("Verified") => tr(lang, Msg::SmartVerified).to_string(),
            Some("Failing") => tr(lang, Msg::SmartFailing).to_string(),
            Some(s) => s.to_string(),
            None => tr(lang, Msg::NotAvailable).to_string(),
        };
        let wear = self.wear_pct.map_or_else(
            || tr(lang, Msg::NotAvailable).to_string(),
            |w| tr(lang, Msg::StorageWear).replace("{n}", &w.to_string()),
        );
        let power_on = self.power_on_hours.map_or_else(
            || tr(lang, Msg::NotAvailable).to_string(),
            |h| tr(lang, Msg::StoragePowerOn).replace("{n}", &h.to_string()),
        );
        format!(
            "{}: {}\t{}\t{}",
            tr(lang, Msg::StorageHealth),
            smart,
            wear,
            power_on
        )
    }
}

impl StorageInfo {
    // 固定输出 2 行（容量 + 健康；无效时占位），保证菜单项数量恒定
    pub fn render_lines(&self, lang: crate::i18n::Lang) -> Vec<String> {
        use crate::i18n::{tr, Msg};
        let first = if !self.valid {
            format!(
                "{}: {}",
                tr(lang, Msg::StorageLabel),
                tr(lang, Msg::NotAvailable)
            )
        } else {
            // 三栏均带 label 与冒号，与内存看板风格一致
            let free = (self.total_gb - self.used_gb).max(0.0);
            format!(
                "{}: {:.1}%\t{}: {:.1} / {:.1} GB\t{}: {:.1} GB",
                tr(lang, Msg::StorageLabel),
                self.used_pct,
                tr(lang, Msg::StorageUsedTotal),
                self.used_gb,
                self.total_gb,
                tr(lang, Msg::StorageFree),
                free
            )
        };
        vec![first, health().render_line(lang)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn statfs_buffer_covers_legacy_struct() {
        // legacy struct statfs 实测 sizeof 为 2168，缓冲区必须完整覆盖
        assert_eq!(std::mem::size_of::<StatFs>(), STATFS_LEGACY_SIZE);
    }

    #[test]
    fn invalid_storage_renders_placeholder() {
        let lines = StorageInfo::default().render_lines(Lang::Zh);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "存储: 不可用");
        let en = StorageInfo::default().render_lines(Lang::En);
        assert_eq!(en[0], "Storage: N/A");
    }

    #[test]
    fn valid_storage_renders_usage_and_space() {
        let info = StorageInfo {
            total_gb: 500.0,
            used_gb: 383.0,
            used_pct: 76.6,
            valid: true,
        };
        let lines = info.render_lines(Lang::Zh);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            "存储: 76.6%\t已用/总量: 383.0 / 500.0 GB\t可用: 117.0 GB"
        );
        let en = info.render_lines(Lang::En);
        assert_eq!(
            en[0],
            "Storage: 76.6%\tUsed / Total: 383.0 / 500.0 GB\tFree: 117.0 GB"
        );
    }

    #[test]
    fn health_line_renders_smart_and_wear() {
        let info = HealthInfo {
            smart: Some("Verified".to_string()),
            solid_state: Some(true),
            wear_pct: Some(12),
            power_on_hours: Some(10733),
        };
        let zh = info.render_line(Lang::Zh);
        assert_eq!(zh, "健康度: 正常\t寿命消耗: 12%\t通电: 10733 小时");
        let en = info.render_line(Lang::En);
        assert_eq!(en, "Health: Verified\tWear: 12%\tPower on: 10733 h");
        let empty = HealthInfo::default().render_line(Lang::En);
        assert_eq!(empty, "Health: N/A\tN/A\tN/A");
    }
}
