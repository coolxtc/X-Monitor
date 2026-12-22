// 存储状态：statfs("/System/Volumes/Data") 数据卷，纯 FFI 零子进程
use std::ffi::c_void;

// macOS statfs 结构体（部分字段即可，但布局必须完整到用到的偏移）
// macOS LP64 statfs：前两个 short 字段，之后才是 long(8字节)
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
    // 后续字段不需要，但 statfs 会写入整个结构，分配足够空间
    _pad: [u8; 512],
}
impl StatFs {
    fn zeroed() -> Self {
        Self {
            f_otype: 0, f_oflags: 0, f_bsize: 0, f_iosize: 0, f_blocks: 0,
            f_bfree: 0, f_bavail: 0, f_files: 0, f_ffree: 0, _pad: [0; 512],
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
    pub free_gb: f64,
    pub used_pct: f64,
    pub valid: bool,
}

pub fn read() -> StorageInfo {
    let mut s = StatFs::zeroed();
    let path = c"/System/Volumes/Data".as_ptr();
    let ret = unsafe { statfs(path, &mut s as *mut StatFs as *mut c_void) };
    if ret != 0 || s.f_blocks == 0 {
        return StorageInfo::default();
    }
    let gb = 1_000_000_000.0; // 十进制 GB，与活动监视器一致（500GB 盘）
    let total = s.f_blocks as f64 * s.f_bsize as f64 / gb;
    let free = s.f_bavail as f64 * s.f_bsize as f64 / gb;
    let used = total - free;
    StorageInfo {
        total_gb: total,
        used_gb: used,
        free_gb: free,
        used_pct: if total > 0.0 { used / total * 100.0 } else { 0.0 },
        valid: true,
    }
}

impl StorageInfo {
    pub fn render_lines(&self) -> Vec<String> {
        if !self.valid {
            return vec!["储存: 不可用".to_string()];
        }
        // 16 格进度条：▰ 已用 / ▱ 可用，与活动监视器蓝色条对应
        let filled = ((self.used_pct / 100.0) * 16.0).round() as usize;
        let filled = filled.min(16);
        let bar = format!("{}{}", "▰".repeat(filled), "▱".repeat(16 - filled));
        // 三栏布局（与内存看板同 tabStops）：左=百分比，中=具体数值，右=进度条
        vec![
            format!("储存: {:.1}% 已使用\t{:.1} GB / {:.1} GB\t{}",
                self.used_pct, self.used_gb, self.total_gb, bar),
        ]
    }
}
