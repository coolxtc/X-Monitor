// 存储状态：容量用 statfs 数据卷 /System/Volumes/Data（失败回退根卷 /），纯 FFI；
// 健康信息（S.M.A.R.T. / 寿命消耗 / 通电时长）来自低频 diskutil -plist 缓存，
// 主线程只读缓存；TTL 过期时由后台线程 stale-while-revalidate 刷新（5 分钟 TTL），
// 不在 5s/10s 采样主循环或菜单展开回调里同步 fork。
// 统一使用 INODE64 布局（__DARWIN_STRUCT_STATFS64）：
// x86_64 同时保留 legacy `_statfs` 与 `_statfs$INODE64`，SDK 默认链接后者；
// arm64 只保留 `_statfs`，且它就是 INODE64 布局。按架构选符号，避免 Apple Silicon 上字段错位。
// 缓冲区按完整 struct statfs 大小 2168 字节分配，不依赖当前内核实际写入长度。
use std::ffi::c_void;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const HEALTH_TTL: Duration = Duration::from_secs(300);
const HEALTH_RETRY_TTL: Duration = Duration::from_secs(20); // 探测失败后的短负 TTL，避免反复 fork
const DISKUTIL_TIMEOUT: Duration = Duration::from_secs(5);
const DATA_VOLUME: &str = "/System/Volumes/Data";

const STATFS_INODE64_SIZE: usize = 2168;
const STATFS_FIELDS_SIZE: usize = 48; // 到 f_ffree 结束

#[repr(C)]
struct StatFs {
    f_bsize: u32,
    f_iosize: i32,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    // 后续字段不需要，但 statfs 可能写出整个结构体
    _pad: [u8; STATFS_INODE64_SIZE - STATFS_FIELDS_SIZE],
}
impl StatFs {
    fn zeroed() -> Self {
        Self {
            f_bsize: 0,
            f_iosize: 0,
            f_blocks: 0,
            f_bfree: 0,
            f_bavail: 0,
            f_files: 0,
            f_ffree: 0,
            _pad: [0; STATFS_INODE64_SIZE - STATFS_FIELDS_SIZE],
        }
    }
}

extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "statfs$INODE64")]
    #[cfg_attr(target_arch = "aarch64", link_name = "statfs")]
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
    pub wear_pct: Option<i64>,
    pub power_on_hours: Option<i64>,
}

// 成功结果（含时刻）与失败时刻分开保存：失败不覆盖上次成功值，也不会锁 300s
#[derive(Default)]
struct HealthCache {
    last_ok: Option<(Instant, HealthInfo)>,
    last_fail_at: Option<Instant>,
    in_flight: bool,
}

impl HealthCache {
    fn needs_refresh(&self, #[cfg(test)] force: bool, now: Instant) -> bool {
        if self.in_flight {
            return false;
        }
        #[cfg(test)]
        if force {
            return true;
        }
        // 上次成功值仍在 TTL 内则直接命中
        if self
            .last_ok
            .as_ref()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) < HEALTH_TTL)
        {
            return false;
        }
        // 最近一次探测刚失败：仅短负 TTL 内抑制重试，不缓存 300s
        !self
            .last_fail_at
            .is_some_and(|at| now.saturating_duration_since(at) < HEALTH_RETRY_TTL)
    }

    fn claim_refresh(&mut self, #[cfg(test)] force: bool, now: Instant) -> bool {
        if !self.needs_refresh(
            #[cfg(test)]
            force,
            now,
        ) {
            return false;
        }
        self.in_flight = true;
        true
    }

    fn finish_refresh(&mut self, result: Option<HealthInfo>, now: Instant) {
        self.in_flight = false;
        match result {
            Some(info) => {
                self.last_ok = Some((now, info));
                self.last_fail_at = None;
            }
            None => self.last_fail_at = Some(now),
        }
    }

    fn snapshot(&self) -> HealthInfo {
        self.last_ok
            .as_ref()
            .map(|(_, info)| info.clone())
            .unwrap_or_default()
    }
}

static HEALTH: OnceLock<Mutex<HealthCache>> = OnceLock::new();

fn health_cell() -> &'static Mutex<HealthCache> {
    HEALTH.get_or_init(|| Mutex::new(HealthCache::default()))
}

pub fn health() -> HealthInfo {
    health_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot()
}

// 后台刷新守卫：无论正常完成还是 panic unwind 都释放 in_flight；
// 异常退出按一次探测失败记短负 TTL，避免 probe_health 的 ObjC FFI panic 后永久短路
struct RefreshGuard<'a> {
    cell: &'a Mutex<HealthCache>,
    finished: bool,
}

impl RefreshGuard<'_> {
    fn finish(&mut self, result: Option<HealthInfo>, now: Instant) {
        self.finished = true;
        let mut guard = self.cell.lock().unwrap_or_else(|e| e.into_inner());
        guard.finish_refresh(result, now);
    }
}

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut guard = self.cell.lock().unwrap_or_else(|e| e.into_inner());
            guard.finish_refresh(None, Instant::now());
        }
    }
}

// 菜单展开/设置变更时调用；主线程只读缓存，TTL 过期时触发后台 stale-while-revalidate，
// in_flight 合并并发请求防惊群
pub fn refresh_health() {
    let cell = health_cell();
    let claimed = {
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        guard.claim_refresh(
            #[cfg(test)]
            false,
            Instant::now(),
        )
    };
    if !claimed {
        return;
    }
    let mut guard = RefreshGuard {
        cell,
        finished: false,
    };
    std::thread::spawn(move || {
        let result = probe_health();
        guard.finish(result, Instant::now());
    });
}

// 纯逻辑驱动（时钟与探测函数可注入），与 refresh_health 共用 claim/finish 状态机
#[cfg(test)]
fn refresh_with<P>(cell: &Mutex<HealthCache>, force: bool, now: Instant, probe: P) -> bool
where
    P: FnOnce() -> Option<HealthInfo>,
{
    let claimed = {
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        guard.claim_refresh(force, now)
    };
    if !claimed {
        return false;
    }
    let result = probe();
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    guard.finish_refresh(result, now);
    true
}

// 仅允许固定数据卷路径或 diskN 整盘标识作为 diskutil 参数，拒绝 plist 中的任意字符串
fn is_disk_target(target: &str) -> bool {
    if target == DATA_VOLUME {
        return true;
    }
    target
        .strip_prefix("disk")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn run_diskutil_plist(target: &str) -> crate::objc::Id {
    if !is_disk_target(target) {
        return std::ptr::null_mut();
    }
    let mut child = match Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist", target])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return std::ptr::null_mut(),
    };
    let deadline = Instant::now() + DISKUTIL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return std::ptr::null_mut();
                }
                let mut out = Vec::new();
                if let Some(mut stdout) = child.stdout.take() {
                    if stdout.read_to_end(&mut out).is_err() {
                        return std::ptr::null_mut();
                    }
                }
                return crate::objc::plist_dict_from_bytes(&out);
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return std::ptr::null_mut();
            }
        }
    }
}

// 从卷定位物理整盘：APFS 容器的 ParentWholeDisk 再往上一层才是物理盘
fn whole_disk_from_volume(vol: crate::objc::Id) -> Option<String> {
    let first = crate::objc::plist_string(vol, "ParentWholeDisk")?;
    if !is_disk_target(&first) {
        return None;
    }
    let container = run_diskutil_plist(&first);
    if container.is_null() {
        return Some(first);
    }
    let parent = crate::objc::plist_string(container, "ParentWholeDisk");
    crate::objc::release(container);
    match parent {
        Some(p) if p != first && is_disk_target(&p) => Some(p),
        _ => Some(first),
    }
}

fn probe_health() -> Option<HealthInfo> {
    let vol = run_diskutil_plist(DATA_VOLUME);
    if vol.is_null() {
        return None;
    }
    let whole = whole_disk_from_volume(vol);
    crate::objc::release(vol);
    let whole = whole?;
    let disk = run_diskutil_plist(&whole);
    if disk.is_null() {
        return None;
    }
    let mut info = HealthInfo {
        smart: sanitize_smart(crate::objc::plist_string(disk, "SMARTStatus")),
        wear_pct: None,
        power_on_hours: None,
    };
    let smart = crate::objc::plist_dict_value(disk, "SMARTDeviceSpecificKeysMayVaryNotGuaranteed");
    if !smart.is_null() {
        info.wear_pct = clamp_wear(crate::objc::plist_i64(smart, "PERCENTAGE_USED"));
        info.power_on_hours = clamp_power_on(
            crate::objc::plist_i64(smart, "POWER_ON_HOURS_0")
                .or_else(|| crate::objc::plist_i64(smart, "POWER_ON_HOURS_1")),
        );
        crate::objc::release(smart);
    }
    crate::objc::release(disk);
    Some(info)
}

// 外部 plist 字段不可信：SMART 状态限长并过滤控制字符，寿命百分比夹到 0..=100，通电时长非负限幅
fn sanitize_smart(raw: Option<String>) -> Option<String> {
    raw.map(|s| {
        if s == "Verified" || s == "Failing" {
            s
        } else {
            // 过滤 \t/\n/\r 等 ASCII 控制字符，避免破坏三栏 tab 排版
            s.chars().filter(|c| !c.is_control()).take(32).collect()
        }
    })
}

fn clamp_wear(raw: Option<i64>) -> Option<i64> {
    raw.map(|v| v.clamp(0, 100))
}

fn clamp_power_on(raw: Option<i64>) -> Option<i64> {
    raw.map(|v| v.clamp(0, 1_000_000))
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

    fn verified() -> HealthInfo {
        HealthInfo {
            smart: Some("Verified".to_string()),
            wear_pct: Some(12),
            power_on_hours: Some(10733),
        }
    }

    #[test]
    fn statfs_buffer_covers_inode64_struct() {
        // INODE64 struct statfs 实测 sizeof 为 2168，字段偏移须与内核 ABI 一致
        assert_eq!(std::mem::size_of::<StatFs>(), STATFS_INODE64_SIZE);
        assert_eq!(std::mem::offset_of!(StatFs, f_bsize), 0);
        assert_eq!(std::mem::offset_of!(StatFs, f_iosize), 4);
        assert_eq!(std::mem::offset_of!(StatFs, f_blocks), 8);
        assert_eq!(std::mem::offset_of!(StatFs, f_bfree), 16);
        assert_eq!(std::mem::offset_of!(StatFs, f_bavail), 24);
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
        let info = verified();
        let zh = info.render_line(Lang::Zh);
        assert_eq!(zh, "健康度: 正常\t寿命消耗: 12%\t通电: 10733 小时");
        let en = info.render_line(Lang::En);
        assert_eq!(en, "Health: Verified\tWear: 12%\tPower on: 10733 h");
        let empty = HealthInfo::default().render_line(Lang::En);
        assert_eq!(empty, "Health: N/A\tN/A\tN/A");
    }

    #[test]
    fn external_health_fields_are_sanitized() {
        assert_eq!(clamp_wear(Some(-5)), Some(0));
        assert_eq!(clamp_wear(Some(250)), Some(100));
        assert_eq!(clamp_wear(Some(42)), Some(42));
        assert_eq!(clamp_wear(None), None);
        assert_eq!(clamp_power_on(Some(-1)), Some(0));
        assert_eq!(clamp_power_on(Some(i64::MAX)), Some(1_000_000));
        assert_eq!(
            sanitize_smart(Some("Verified".into())).as_deref(),
            Some("Verified")
        );
        assert_eq!(
            sanitize_smart(Some("Failing".into())).as_deref(),
            Some("Failing")
        );
        let long = "x".repeat(100);
        assert_eq!(sanitize_smart(Some(long)).unwrap().len(), 32);
        let dirty = "OK\tbad\nnext\r\x01end";
        assert_eq!(
            sanitize_smart(Some(dirty.into())).as_deref(),
            Some("OKbadnextend")
        );
        let info = HealthInfo {
            smart: sanitize_smart(Some("Veri\tified\n".into())),
            ..Default::default()
        };
        assert_eq!(info.render_line(Lang::En).matches('\t').count(), 2);
    }

    #[test]
    fn disk_target_whitelist_rejects_arbitrary_plist_string() {
        assert!(is_disk_target(DATA_VOLUME));
        assert!(is_disk_target("disk0"));
        assert!(is_disk_target("disk12"));
        assert!(!is_disk_target(""));
        assert!(!is_disk_target("disk"));
        assert!(!is_disk_target("disk0s2"));
        assert!(!is_disk_target("/dev/disk0"));
        assert!(!is_disk_target("disk0; rm -rf /"));
        assert!(!is_disk_target("disk0\n-x"));
    }

    #[test]
    fn health_cache_hits_ttl_and_coalesces_in_flight() {
        let cell = Mutex::new(HealthCache::default());
        let now = Instant::now();
        let calls = std::cell::Cell::new(0usize);
        let ok = || {
            calls.set(calls.get() + 1);
            Some(verified())
        };
        assert!(refresh_with(&cell, false, now, ok));
        assert_eq!(cell.lock().unwrap().snapshot(), verified());
        assert_eq!(calls.get(), 1);
        // TTL 内不重复探测
        assert!(!refresh_with(
            &cell,
            false,
            now + HEALTH_TTL - Duration::from_secs(1),
            ok
        ));
        assert_eq!(calls.get(), 1);
        // force 强制刷新
        assert!(refresh_with(&cell, true, now + Duration::from_secs(10), ok));
        assert_eq!(calls.get(), 2);
        // in_flight 期间合并并发请求
        cell.lock().unwrap().in_flight = true;
        assert!(!refresh_with(
            &cell,
            true,
            now + Duration::from_secs(20),
            ok
        ));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn health_failure_keeps_stale_ok_and_retries_after_short_negative_ttl() {
        let cell = Mutex::new(HealthCache::default());
        let now = Instant::now();
        assert!(refresh_with(&cell, false, now, || Some(verified())));

        // 探测失败：保留上次成功值，不写 300s 负缓存
        let fail_at = now + HEALTH_TTL + Duration::from_secs(1);
        assert!(refresh_with(&cell, false, fail_at, || None));
        assert_eq!(cell.lock().unwrap().snapshot(), verified());
        assert!(!refresh_with(
            &cell,
            false,
            fail_at + HEALTH_RETRY_TTL - Duration::from_secs(1),
            || Some(HealthInfo {
                smart: Some("Failing".to_string()),
                ..Default::default()
            })
        ));

        // 短负 TTL 过后重试并成功刷新
        let retry_at = fail_at + HEALTH_RETRY_TTL + Duration::from_secs(1);
        let updated = HealthInfo {
            smart: Some("Failing".to_string()),
            wear_pct: Some(30),
            power_on_hours: Some(20000),
        };
        assert!(refresh_with(&cell, false, retry_at, || Some(
            updated.clone()
        )));
        assert_eq!(cell.lock().unwrap().snapshot(), updated);
        // 成功后 300s TTL 重新生效
        assert!(!refresh_with(
            &cell,
            false,
            retry_at + HEALTH_TTL - Duration::from_secs(1),
            || None
        ));
    }

    #[test]
    fn health_probe_failure_without_prior_success_stays_empty() {
        let cell = Mutex::new(HealthCache::default());
        let now = Instant::now();
        assert!(refresh_with(&cell, false, now, || None));
        assert_eq!(cell.lock().unwrap().snapshot(), HealthInfo::default());
        // force 可绕过短负 TTL 立即重试
        assert!(refresh_with(
            &cell,
            true,
            now + Duration::from_secs(1),
            || { Some(verified()) }
        ));
        assert_eq!(cell.lock().unwrap().snapshot(), verified());
    }

    #[test]
    fn refresh_guard_releases_in_flight_on_unwind() {
        let cell = Mutex::new(HealthCache::default());
        {
            let mut guard = cell.lock().unwrap();
            assert!(guard.claim_refresh(false, Instant::now()));
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = RefreshGuard {
                cell: &cell,
                finished: false,
            };
            let _ = &mut guard;
            panic!("simulated ObjC panic");
        }));
        let cache = cell.lock().unwrap();
        assert!(!cache.in_flight);
        assert!(cache.last_fail_at.is_some());
    }
}
