// 存储状态：statfs 数据卷 /System/Volumes/Data，失败回退根卷 /，纯 FFI 零子进程
// 注意：链接的是 legacy `statfs` ABI（i16/i16 开头 + 8 字节 long 字段），不是 INODE64 新布局。
// 缓冲区按 legacy struct statfs 完整大小 2168 字节分配，不依赖当前内核实际写入长度；
// 改动布局前先对照 /usr/include/sys/mount.h 实测 sizeof/offset。
use std::ffi::c_void;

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

impl StorageInfo {
    // 固定输出 1 行（无效时占位），保证菜单项数量恒定
    pub fn render_lines(&self, lang: crate::i18n::Lang) -> Vec<String> {
        use crate::i18n::{tr, Msg};
        if !self.valid {
            return vec![format!(
                "{}: {}",
                tr(lang, Msg::StorageLabel),
                tr(lang, Msg::NotAvailable)
            )];
        }
        // 16 格进度条：▰ 已用 / ▱ 可用，与活动监视器蓝色条对应
        let filled = ((self.used_pct / 100.0) * 16.0).round() as usize;
        let filled = filled.min(16);
        let bar = format!("{}{}", "▰".repeat(filled), "▱".repeat(16 - filled));
        // 三栏布局（与内存看板同 tabStops）：左=百分比，中=具体数值，右=进度条
        vec![format!(
            "{}: {:.1}% {}\t{:.1} GB / {:.1} GB\t{}",
            tr(lang, Msg::StorageLabel),
            self.used_pct,
            tr(lang, Msg::UsedWord),
            self.used_gb,
            self.total_gb,
            bar
        )]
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
        assert_eq!(lines, vec!["存储: 不可用".to_string()]);
        let en = StorageInfo::default().render_lines(Lang::En);
        assert_eq!(en, vec!["Storage: N/A".to_string()]);
    }

    #[test]
    fn valid_storage_renders_bar() {
        let info = StorageInfo {
            total_gb: 500.0,
            used_gb: 383.0,
            used_pct: 76.6,
            valid: true,
        };
        let lines = info.render_lines(Lang::Zh);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("76.6%"));
        assert!(lines[0].contains("383.0 GB / 500.0 GB"));
        assert_eq!(lines[0].matches('▰').count(), 12);
        assert_eq!(lines[0].matches('▱').count(), 4);
        let en = info.render_lines(Lang::En);
        assert!(en[0].starts_with("Storage: 76.6% used"));
    }

    #[test]
    fn storage_bar_clamps_extreme_percent() {
        let over = StorageInfo {
            total_gb: 1.0,
            used_gb: 2.0,
            used_pct: 150.0,
            valid: true,
        };
        let line = &over.render_lines(Lang::Zh)[0];
        assert_eq!(line.matches('▰').count(), 16);
        assert_eq!(line.matches('▱').count(), 0);

        let zero = StorageInfo {
            total_gb: 1.0,
            used_gb: 0.0,
            used_pct: 0.0,
            valid: true,
        };
        let line = &zero.render_lines(Lang::Zh)[0];
        assert_eq!(line.matches('▰').count(), 0);
        assert_eq!(line.matches('▱').count(), 16);
    }
}
