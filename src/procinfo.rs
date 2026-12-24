// 进程级低成本监控：通过 libSystem 的 proc_pidinfo / proc_pidpath 读取任务统计、
// 父进程与节流标志、可执行路径，以及 getloadavg 读取系统负载均值。
// 全部为只读 syscall，单次采样无额外依赖，可在采样主线程直接调用。

use std::ffi::{c_void, CStr};
use std::mem::size_of;

// sys/proc_info.h: PROC_PIDTASKINFO = 4, PROC_PIDT_SHORTBSDINFO = 13
const PROC_PIDTASKINFO: i32 = 4;
const PROC_PIDT_SHORTBSDINFO: i32 = 13;
const MAXCOMLEN: usize = 16;
// proc_pidpath 缓冲区上限：sys/proc_info.h 定义 PROC_PIDPATHINFO_MAXSIZE = 4 * MAXPATHLEN = 4096
const PROC_PIDPATHINFO_MAXSIZE: u32 = 4096;

// sys/proc_info.h: PROC_FLAG_PA_THROTTLE / PROC_FLAG_PA_SUSP（供调用方判定节能/挂起状态）
pub const PROC_FLAG_PA_THROTTLE: u32 = 0x800;
pub const PROC_FLAG_PA_SUSP: u32 = 0x1000;

#[link(name = "proc")]
extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, buffersize: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
}

#[link(name = "System")]
extern "C" {
    fn getloadavg(loadavg: *mut f64, nelem: i32) -> i32;
}

// 严格对应 struct proc_taskinfo：6 个 uint64_t + 12 个 int32_t = 96 字节，不可增删或调序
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

/// 进程级累积指标；计数类字段由 i32 转 u64（先转 u32 避免符号扩展）。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskInfo {
    pub pageins: u64,    // pti_pageins，实际换入页数
    pub csw: u64,        // pti_csw，上下文切换次数
    pub threadnum: u64,  // pti_threadnum，线程总数
    pub numrunning: u64, // pti_numrunning，运行中线程数
}

// i32 计数先经 u32 再转 u64，避免负数被符号扩展成巨大的 u64
fn wide(v: i32) -> u64 {
    v as u32 as u64
}

/// 读取指定 pid 的累积任务统计；进程已退出或调用失败时返回 None。
pub fn read_task_info(pid: i32) -> Option<TaskInfo> {
    let mut info = ProcTaskInfo::default();
    let size = size_of::<ProcTaskInfo>() as i32;
    let ret = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDTASKINFO,
            0,
            &mut info as *mut ProcTaskInfo as *mut c_void,
            size,
        )
    };
    if ret <= 0 || ret != size {
        return None;
    }
    Some(TaskInfo {
        pageins: wide(info.pti_pageins),
        csw: wide(info.pti_csw),
        threadnum: wide(info.pti_threadnum),
        numrunning: wide(info.pti_numrunning),
    })
}

// 严格对应 struct proc_bsdshortinfo（不可增删或调序）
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

/// 单次 proc_pidinfo(PROC_PIDT_SHORTBSDINFO) 读取的 ppid 与节流/挂起标志
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcBsdInfo {
    pub ppid: i32,
    pub throttled: bool,
}

/// 单次读取 ppid 与节流/挂起标志；失败返回 None（不伪造 ppid=1）
pub fn read_bsd_info(pid: i32) -> Option<ProcBsdInfo> {
    let mut info = ProcBsdShortInfo::default();
    let size = size_of::<ProcBsdShortInfo>() as i32;
    let ret = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDT_SHORTBSDINFO,
            0,
            &mut info as *mut ProcBsdShortInfo as *mut c_void,
            size,
        )
    };
    if ret != size {
        return None;
    }
    Some(ProcBsdInfo {
        ppid: info.pbsi_ppid as i32,
        throttled: (info.pbsi_flags & (PROC_FLAG_PA_THROTTLE | PROC_FLAG_PA_SUSP)) != 0,
    })
}

/// 读取可执行文件路径；失败返回空串。
pub fn read_path(pid: i32) -> String {
    // 用栈缓冲避免每次采样堆分配 4096B
    let mut buf = [0u8; PROC_PIDPATHINFO_MAXSIZE as usize];
    let ret = unsafe {
        proc_pidpath(
            pid,
            buf.as_mut_ptr() as *mut c_void,
            PROC_PIDPATHINFO_MAXSIZE,
        )
    };
    if ret <= 0 {
        return String::new();
    }
    // 长度夹到缓冲上限，按第一个 NUL 截断再转字符串
    let len = (ret as usize).min(buf.len());
    match CStr::from_bytes_until_nul(&buf[..len]) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => String::from_utf8_lossy(&buf[..len]).into_owned(),
    }
}

/// 返回 1/5/15 分钟系统负载均值；getloadavg 失败时返回 None。
pub fn load_avg() -> Option<(f64, f64, f64)> {
    let mut avg = [0.0f64; 3];
    let ret = unsafe { getloadavg(avg.as_mut_ptr(), avg.len() as i32) };
    if ret < 0 {
        return None;
    }
    Some((avg[0], avg[1], avg[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_taskinfo_layout_is_96_bytes() {
        assert_eq!(size_of::<ProcTaskInfo>(), 96);
    }

    #[test]
    fn load_avg_is_available() {
        assert!(load_avg().is_some());
    }

    #[test]
    fn wide_does_not_sign_extend() {
        assert_eq!(wide(-1), u32::MAX as u64);
        assert_eq!(wide(42), 42);
    }

    #[test]
    fn read_task_info_of_current_process() {
        let info = read_task_info(std::process::id() as i32);
        assert!(info.is_some());
        assert!(info.unwrap().threadnum >= 1);
    }

    #[test]
    fn read_bsd_info_and_path_of_current_process() {
        let info = read_bsd_info(std::process::id() as i32);
        assert!(info.is_some_and(|i| i.ppid > 0));
        assert!(!read_path(std::process::id() as i32).is_empty());
    }
}
