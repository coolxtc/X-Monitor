// 界面文案表：简体中文 / English。
// 纯静态表，无运行时分配；语言由 Settings 决定，随配置持久化。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn as_name(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "zh" => Some(Lang::Zh),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    // 表头列（英文用短词，保证带方向箭头后不超出列宽）
    ColApp,
    ColCpu,
    ColMem,
    ColProc,
    ColNet,
    ColDisk,
    // 应用区
    SystemBackground,
    SystemProcCount,
    SubHeader,
    TopProcHint,
    UserAppsTotal,
    TotalLoad,
    // 看板标题
    MemorySection,
    BatterySection,
    StorageSection,
    // 底部动作
    OpenActivity,
    QuitSelf,
    QuitVerb,
    // 设置子菜单
    Settings,
    ShowBattery,
    ShowStorage,
    LaunchAtLogin,
    Language,
    // 状态栏
    Sampling,
    // 内存看板
    MemoryPressure,
    Normal,
    Warning,
    Critical,
    PhysicalMemory,
    UsedMemory,
    WiredMemory,
    CachedFiles,
    Compressed,
    SwapUsed,
    AppMemory,
    // 电池看板
    Battery,
    PowerSource,
    PowerAdapter,
    MaxCapacity,
    CycleCount,
    Temperature,
    NotAvailable,
    // 存储看板
    StorageLabel,
    StorageUsedTotal,
    StorageFree,
    StorageHealth,
    StorageWear,
    StoragePowerOn,
    SmartVerified,
    SmartFailing,
    // 峰值行 / 状态栏模式 / 通知 / 应用子菜单动作
    PeakLabel,
    SuspectHeading,
    SuspectNone,
    SuspectSustained,
    SuspectPeak,
    SuspectDisk,
    SuspectPageThrash,
    SuspectThreadStorm,
    SuspectBlocked,
    SuspectThrottled,
    ExplainSustainedCpu,
    ExplainPeakCpu,
    ExplainPageThrash,
    ExplainDiskIo,
    ExplainThreadStorm,
    ExplainBlocked,
    ExplainThrottled,
    TopApp,
    StatusBarMode,
    StatusRotate,
    RotateInterval,
    StatusCpu,
    StatusDot,
    MemShort,
    NotifyAlert,
    ForceQuitVerb,
    CopyDetails,
    AlertCpu,
    AlertMem,
    AlertLeak,
    // 告警图形化设置（设置 › 告警规则）
    AlertRules,
    AlertRulesDesc,
    AlertCpuHeading,
    AlertStreakHeading,
    AlertCooldownHeading,
    LeakAlert,
    LeakDesc,
    // 应用图标设置
    ShowAppIcons,
    ShowTotals,
    ShowLagAnalysis,
    IconStyle,
    IconColor,
    IconMono,
}

pub fn tr(lang: Lang, msg: Msg) -> &'static str {
    use Msg::*;
    match lang {
        Lang::Zh => match msg {
            ColApp => "应用",
            ColCpu => "CPU",
            ColMem => "内存",
            ColProc => "进程",
            ColNet => "网络",
            ColDisk => "磁盘",
            SystemBackground => "系统/后台",
            SystemProcCount => "共 {n} 个进程（按 CPU 降序，前 {k} 项）",
            SubHeader => "进程\tPID\tCPU\t内存",
            TopProcHint => "仅列出 CPU 最高的 3 个进程",
            UserAppsTotal => "用户应用合计",
            TotalLoad => "整机负载",
            MemorySection => "内存详情",
            BatterySection => "电池状态",
            StorageSection => "存储状态",
            OpenActivity => "打开活动监视器 ↗",
            QuitSelf => "退出 X-Monitor",
            QuitVerb => "退出",
            Settings => "设置",
            ShowBattery => "显示电池",
            ShowStorage => "显示存储",
            LaunchAtLogin => "开机自启",
            Language => "语言",
            Sampling => "采集中…",
            MemoryPressure => "内存压力",
            Normal => "正常",
            Warning => "警告",
            Critical => "紧张",
            PhysicalMemory => "物理内存",
            UsedMemory => "已使用内存",
            WiredMemory => "联动内存",
            CachedFiles => "已缓存文件",
            Compressed => "已压缩",
            SwapUsed => "已用交换",
            AppMemory => "App 内存",
            Battery => "电池",
            PowerSource => "电源",
            PowerAdapter => "电源适配器",
            MaxCapacity => "最大容量",
            CycleCount => "循环次数",
            Temperature => "温度",
            NotAvailable => "不可用",
            StorageLabel => "存储",
            StorageUsedTotal => "已用/总量",
            StorageFree => "可用",
            StorageHealth => "健康度",
            StorageWear => "寿命消耗: {n}%",
            StoragePowerOn => "通电: {n} 小时",
            SmartVerified => "正常",
            SmartFailing => "异常",
            PeakLabel => "1 分钟峰值",
            SuspectHeading => "卡顿分析",
            SuspectNone => "当前无明显卡顿嫌疑",
            SuspectSustained => "CPU 持续 {v}%",
            SuspectPeak => "1 分钟峰值 {v}%",
            SuspectDisk => "磁盘 {v}",
            SuspectPageThrash => "换页加剧 {v}",
            SuspectThreadStorm => "线程激增 {v}",
            SuspectBlocked => "等待阻塞 {v}",
            SuspectThrottled => "系统节流",
            ExplainSustainedCpu => "• CPU 持续高：60 秒均值 ≥50%（当前 {v}%），持续占用 CPU 调度，可能让前台掉帧。",
            ExplainPeakCpu => "• 1 分钟峰值：窗口内最高 ≥80%（当前 {v}%），短时突发占用，可能引起瞬时卡顿。",
            ExplainPageThrash => "• 换页加剧：采样间隔换入 {v} 页且系统内存压力高，物理内存不足、正在 swap。",
            ExplainDiskIo => "• 磁盘 I/O 高：{v} 且整机 I/O 繁忙，可能阻塞前台读写。",
            ExplainThreadStorm => "• 线程激增：线程数 {v} 但运行线程 ≤2，常见于线程风暴或锁争。",
            ExplainBlocked => "• 等待阻塞：上下文切换 {v} 次且 CPU 很低，线程可能在等锁或 I/O。",
            ExplainThrottled => "• 系统节流：macOS 因资源不足限制了该进程，通常为连带症状。",
            TopApp => "最高",
            StatusBarMode => "状态栏显示",
            StatusRotate => "应用轮播",
            RotateInterval => "轮播间隔",
            StatusCpu => "整机 CPU",
            StatusDot => "仅圆点",
            MemShort => "内存",
            NotifyAlert => "高负载通知",
            ForceQuitVerb => "强制退出",
            CopyDetails => "复制进程详情",
            AlertCpu => "整机 CPU 持续高于 {t}% 连续 {s} 次，当前 {v}%，最高：{app}",
            AlertMem => "内存压力持续偏高，当前 {v}，最高：{app}",
            AlertLeak => "「{app}」内存持续增长 {delta}（{from} → {to}），可能存在泄漏",
            AlertRules => "告警规则",
            AlertRulesDesc => "需先开启「高负载通知」；以下修改即时生效",
            AlertCpuHeading => "CPU 阈值（低于阈值 10% 才解除）",
            AlertStreakHeading => "连续次数（5s/10s 采样，3 次约 15–30 秒）",
            AlertCooldownHeading => "通知冷却（同类通知最短间隔）",
            LeakAlert => "内存泄漏观察哨",
            LeakDesc => "10 分钟增长 ≥512 MiB 时提醒；仅内存窗口、不落盘",
            ShowAppIcons => "显示应用图标",
            ShowTotals => "显示合计行",
            ShowLagAnalysis => "显示卡顿分析",
            IconStyle => "图标色调",
            IconColor => "彩色",
            IconMono => "黑白",
        },
        Lang::En => match msg {
            ColApp => "App",
            ColCpu => "CPU",
            ColMem => "Mem",
            ColProc => "Proc",
            ColNet => "Net",
            ColDisk => "Disk",
            SystemBackground => "System/Background",
            SystemProcCount => "{n} processes (top {k} by CPU)",
            SubHeader => "Process\tPID\tCPU\tMem",
            TopProcHint => "Top 3 processes by CPU only",
            UserAppsTotal => "User Apps Total",
            TotalLoad => "Overall Load",
            MemorySection => "Memory",
            BatterySection => "Battery",
            StorageSection => "Storage",
            OpenActivity => "Open Activity Monitor ↗",
            QuitSelf => "Quit X-Monitor",
            QuitVerb => "Quit",
            Settings => "Settings",
            ShowBattery => "Show Battery",
            ShowStorage => "Show Storage",
            LaunchAtLogin => "Launch at Login",
            Language => "Language",
            Sampling => "Sampling…",
            MemoryPressure => "Mem Pressure",
            Normal => "Normal",
            Warning => "Warning",
            Critical => "Critical",
            PhysicalMemory => "Physical Memory",
            UsedMemory => "Memory Used",
            WiredMemory => "Wired Memory",
            CachedFiles => "Cached Files",
            Compressed => "Compressed",
            SwapUsed => "Swap Used",
            AppMemory => "App Memory",
            Battery => "Battery",
            PowerSource => "Power Source",
            PowerAdapter => "Power Adapter",
            MaxCapacity => "Max Capacity",
            CycleCount => "Cycle Count",
            Temperature => "Temperature",
            NotAvailable => "N/A",
            StorageLabel => "Storage",
            StorageUsedTotal => "Used / Total",
            StorageFree => "Free",
            StorageHealth => "Health",
            StorageWear => "Wear: {n}%",
            StoragePowerOn => "Power on: {n} h",
            SmartVerified => "Verified",
            SmartFailing => "Failing",
            PeakLabel => "1m Peak",
            SuspectHeading => "Lag Analysis",
            SuspectNone => "No obvious lag suspects",
            SuspectSustained => "CPU sustained {v}%",
            SuspectPeak => "1m Peak {v}%",
            SuspectDisk => "Disk {v}",
            SuspectPageThrash => "Page-ins {v}",
            SuspectThreadStorm => "Thread surge {v}",
            SuspectBlocked => "Wait/stall {v}",
            SuspectThrottled => "Throttled",
            ExplainSustainedCpu => "• Sustained CPU: 60s average ≥50% (now {v}%), competing for CPU scheduling.",
            ExplainPeakCpu => "• 1m Peak: ≥80% within the window (now {v}%), a burst that can cause brief stalls.",
            ExplainPageThrash => "• Page-ins: {v} pages with high memory pressure; swapping indicates RAM shortage.",
            ExplainDiskIo => "• Disk I/O: {v} with busy system I/O, can block foreground reads/writes.",
            ExplainThreadStorm => "• Thread surge: {v} threads with ≤2 running, often thread storm or lock contention.",
            ExplainBlocked => "• Wait/stall: {v} context switches at low CPU, likely waiting on locks or I/O.",
            ExplainThrottled => "• Throttled: macOS limited this process due to resource starvation.",
            TopApp => "Top",
            StatusBarMode => "Status Bar",
            StatusRotate => "App Rotation",
            RotateInterval => "Rotation Interval",
            StatusCpu => "Total CPU",
            StatusDot => "Dot Only",
            MemShort => "Mem",
            NotifyAlert => "High-Load Alerts",
            ForceQuitVerb => "Force Quit",
            CopyDetails => "Copy Details",
            AlertCpu => "CPU above {t}% for {s} samples (now {v}%), top: {app}",
            AlertMem => "Memory pressure is high (now {v}), top: {app}",
            AlertLeak => "{app} memory grew by {delta} ({from} → {to}); possible leak",
            AlertRules => "Alert Rules",
            AlertRulesDesc => "Requires High-Load Alerts on; changes apply immediately",
            AlertCpuHeading => "CPU Threshold (exit at threshold − 10%)",
            AlertStreakHeading => "Consecutive Samples (3 ≈ 15–30s at 5s/10s)",
            AlertCooldownHeading => "Cooldown (min gap per alert type)",
            LeakAlert => "Memory Leak Watch",
            LeakDesc => "Alerts on ≥512 MiB growth in 10 min; in-memory only",
            ShowAppIcons => "Show App Icons",
            ShowTotals => "Show Totals",
            ShowLagAnalysis => "Show Lag Analysis",
            IconStyle => "Icon Style",
            IconColor => "Color",
            IconMono => "Monochrome",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_names_roundtrip() {
        assert_eq!(Lang::from_name("zh"), Some(Lang::Zh));
        assert_eq!(Lang::from_name("en"), Some(Lang::En));
        assert_eq!(Lang::from_name("fr"), None);
        assert_eq!(Lang::from_name(Lang::Zh.as_name()), Some(Lang::Zh));
        assert_eq!(Lang::from_name(Lang::En.as_name()), Some(Lang::En));
    }

    #[test]
    fn translations_differ_between_languages() {
        use Msg::*;
        assert_eq!(tr(Lang::Zh, ColApp), "应用");
        assert_eq!(tr(Lang::En, ColApp), "App");
        assert_eq!(tr(Lang::Zh, Settings), "设置");
        assert_eq!(tr(Lang::En, Settings), "Settings");
        assert_eq!(tr(Lang::Zh, Sampling), "采集中…");
        assert_eq!(tr(Lang::En, Sampling), "Sampling…");
        // CPU 缩写两种语言一致
        assert_eq!(tr(Lang::Zh, ColCpu), tr(Lang::En, ColCpu));
    }

    // 提取文案中 {...} 占位符名，用于中英文一致性校验
    fn placeholders(s: &str) -> std::collections::BTreeSet<&str> {
        let mut set = std::collections::BTreeSet::new();
        let mut rest = s;
        while let Some(start) = rest.find('{') {
            let tail = &rest[start + 1..];
            match tail.find('}') {
                Some(end) => {
                    set.insert(&tail[..end]);
                    rest = &tail[end + 1..];
                }
                None => break,
            }
        }
        set
    }

    #[test]
    fn zh_and_en_placeholders_match_for_all_messages() {
        use Msg::*;
        // 穷举全部 Msg 变体，避免新增文案漏测
        let all = [
            ColApp,
            ColCpu,
            ColMem,
            ColProc,
            ColNet,
            ColDisk,
            SystemBackground,
            SystemProcCount,
            SubHeader,
            TopProcHint,
            UserAppsTotal,
            TotalLoad,
            MemorySection,
            BatterySection,
            StorageSection,
            OpenActivity,
            QuitSelf,
            QuitVerb,
            Settings,
            ShowBattery,
            ShowStorage,
            LaunchAtLogin,
            Language,
            Sampling,
            MemoryPressure,
            Normal,
            Warning,
            Critical,
            PhysicalMemory,
            UsedMemory,
            WiredMemory,
            CachedFiles,
            Compressed,
            SwapUsed,
            AppMemory,
            Battery,
            PowerSource,
            PowerAdapter,
            MaxCapacity,
            CycleCount,
            Temperature,
            NotAvailable,
            StorageLabel,
            StorageUsedTotal,
            StorageFree,
            StorageHealth,
            StorageWear,
            StoragePowerOn,
            SmartVerified,
            SmartFailing,
            PeakLabel,
            SuspectHeading,
            SuspectNone,
            SuspectSustained,
            SuspectPeak,
            SuspectDisk,
            SuspectPageThrash,
            SuspectThreadStorm,
            SuspectBlocked,
            SuspectThrottled,
            ExplainSustainedCpu,
            ExplainPeakCpu,
            ExplainPageThrash,
            ExplainDiskIo,
            ExplainThreadStorm,
            ExplainBlocked,
            ExplainThrottled,
            TopApp,
            StatusBarMode,
            StatusRotate,
            RotateInterval,
            StatusCpu,
            StatusDot,
            MemShort,
            NotifyAlert,
            ForceQuitVerb,
            CopyDetails,
            AlertCpu,
            AlertMem,
            AlertLeak,
            AlertRules,
            AlertRulesDesc,
            AlertCpuHeading,
            AlertStreakHeading,
            AlertCooldownHeading,
            LeakAlert,
            LeakDesc,
        ];
        for msg in all {
            let zh = placeholders(tr(Lang::Zh, msg));
            let en = placeholders(tr(Lang::En, msg));
            assert_eq!(
                zh, en,
                "中英文占位符不一致：{:?}（中文 {:?}，英文 {:?}）",
                msg, zh, en
            );
        }
        // CPU 通知正文必须包含连续采样次数占位符
        assert!(placeholders(tr(Lang::Zh, AlertCpu)).contains("s"));
        assert!(placeholders(tr(Lang::En, AlertCpu)).contains("s"));
    }

    #[test]
    fn leak_desc_uses_mib_unit() {
        for lang in [Lang::Zh, Lang::En] {
            let desc = tr(lang, Msg::LeakDesc);
            assert!(
                desc.contains("512 MiB"),
                "{:?} 文案缺少 512 MiB：{}",
                lang,
                desc
            );
            assert!(!desc.contains("512MB"));
            assert!(!desc.contains("512 MB"));
        }
    }
}
