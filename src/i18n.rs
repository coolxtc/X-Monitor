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

// 由宏生成 Msg 与 ALL：新增变体时编译期强制纳入穷举清单，避免测试遗漏
macro_rules! define_msg {
    ($($variant:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Msg {
            $($variant,)+
        }

        impl Msg {
            // 仅单测穷举使用，非测试构建不直接读取
            #[cfg_attr(not(test), allow(dead_code))]
            pub const ALL: &'static [Msg] = &[$(Msg::$variant),+];
        }
    };
}

define_msg!(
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
    SettingsDisplay,
    SettingsStatusBar,
    SettingsAlerts,
    SettingsGeneral,
    LangZh,
    LangEn,
    ShowBattery,
    ShowStorage,
    LaunchAtLogin,
    Language,
    SettingsHiddenColumns,
    HideCpu,
    HideMem,
    HideProc,
    HideNet,
    HideDisk,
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
    AdviceCpu,
    AdviceMem,
    AdviceDisk,
    AdviceBackground,
    BurstVerdict,
    BurstVerdictTooltip,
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
    AlertAppCpu,
    AlertMem,
    AlertLeak,
    // 告警图形化设置（设置 › 告警规则）
    AlertRules,
    AlertRulesDesc,
    AlertCpuHeading,
    AlertAppCpuHeading,
    AlertForSecsHeading,
    AlertCooldownHeading,
    AlertRepeatHeading,
    LeakAlert,
    LeakDesc,
    // 应用图标设置
    ShowAppIcons,
    ShowTotals,
    ShowLagAnalysis,
    IconStyle,
    IconColor,
    IconMono,
    // 设置选项的格式化标签（{v} 为选项数值）
    AlertCpuOption,
    AlertForSecsOption,
    AlertCooldownOption,
    RotateSecondsOption,
    DotBreath,
);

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
            TopProcHint => "仅列出 CPU 最高的 {k} 个进程",
            UserAppsTotal => "用户应用合计",
            TotalLoad => "整机负载",
            MemorySection => "内存详情",
            BatterySection => "电池状态",
            StorageSection => "存储状态",
            OpenActivity => "打开活动监视器 ↗",
            QuitSelf => "退出 X-Monitor",
            QuitVerb => "退出",
            Settings => "设置",
            SettingsDisplay => "显示与外观",
            SettingsStatusBar => "状态栏",
            SettingsAlerts => "告警",
            SettingsGeneral => "通用",
            LangZh => "简体中文",
            LangEn => "English",
            ShowBattery => "显示电池",
            ShowStorage => "显示存储",
            LaunchAtLogin => "开机自启",
            Language => "语言",
            SettingsHiddenColumns => "隐藏列",
            HideCpu => "隐藏 CPU 列",
            HideMem => "隐藏内存列",
            HideProc => "隐藏进程数列",
            HideNet => "隐藏网络列",
            HideDisk => "隐藏磁盘列",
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
            AdviceCpu => "可尝试退出该应用",
            AdviceMem => "内存紧张，考虑关闭高内存应用",
            AdviceDisk => "等待磁盘任务完成",
            AdviceBackground => "检查后台任务或系统限制",
            BurstVerdict => "刚才 {s} 秒峰值：{app}（CPU {cpu}%）",
            BurstVerdictTooltip => "1s 监听检测到 CPU 突增（≥35% 且 +20pp）或新 Firing（整机 CPU ≥35% / 内存压力 ≥2 Warn/Critical 绝对档位）后触发的 {s} 秒突发采样窗口 CPU 峰值；窗口结束后 6 秒内回看，随后恢复实时结论。",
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
            AlertCpu => "整机 CPU 持续 {s} 秒高于 {t}%，当前 {v}%，最高：{app}",
            AlertAppCpu => "应用「{app}」CPU 持续 {s} 秒高于 {t}%，当前 {v}%",
            AlertMem => "内存压力持续偏高，当前 {v}，最高：{app}",
            AlertLeak => "「{app}」内存持续增长 {delta}（{from} → {to}），可能存在泄漏",
            AlertRules => "告警规则",
            AlertRulesDesc => "需先开启「高负载通知」；以下修改即时生效",
            AlertCpuHeading => "整机 CPU 阈值（低于阈值 10 个百分点退出）",
            AlertAppCpuHeading => "App CPU 阈值（单核口径，低于阈值 30 个百分点退出）",
            AlertForSecsHeading => "持续时长（越限持续该时长才告警）",
            AlertCooldownHeading => "通知冷却（同类通知最短间隔）",
            AlertRepeatHeading => "持续告警重发间隔（同一次告警未解除时）",
            LeakAlert => "内存泄漏观察哨",
            LeakDesc => "10 分钟增长 ≥512 MiB 时提醒；仅内存窗口、不落盘",
            ShowAppIcons => "显示应用图标",
            ShowTotals => "显示合计行",
            ShowLagAnalysis => "显示卡顿分析",
            IconStyle => "图标色调",
            IconColor => "彩色",
            IconMono => "黑白",
            AlertCpuOption => "{v}%",
            AlertForSecsOption => "{v} 秒",
            AlertCooldownOption => "{v} 分钟",
            RotateSecondsOption => "{v} 秒",
            DotBreath => "圆点呼吸动画",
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
            TopProcHint => "Top {k} processes by CPU only",
            UserAppsTotal => "User Apps Total",
            TotalLoad => "Overall Load",
            MemorySection => "Memory",
            BatterySection => "Battery",
            StorageSection => "Storage",
            OpenActivity => "Open Activity Monitor ↗",
            QuitSelf => "Quit X-Monitor",
            QuitVerb => "Quit",
            Settings => "Settings",
            SettingsDisplay => "Display & Appearance",
            SettingsStatusBar => "Status Bar",
            SettingsAlerts => "Alerts",
            SettingsGeneral => "General",
            LangZh => "简体中文",
            LangEn => "English",
            ShowBattery => "Show Battery",
            ShowStorage => "Show Storage",
            LaunchAtLogin => "Launch at Login",
            Language => "Language",
            SettingsHiddenColumns => "Hidden Columns",
            HideCpu => "Hide CPU Column",
            HideMem => "Hide Memory Column",
            HideProc => "Hide Processes Column",
            HideNet => "Hide Network Column",
            HideDisk => "Hide Disk Column",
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
            AdviceCpu => "Try quitting the app",
            AdviceMem => "Close a heavy app",
            AdviceDisk => "Wait for disk tasks",
            AdviceBackground => "Check background job",
            BurstVerdict => "Peak in last {s}s: {app} (CPU {cpu}%)",
            BurstVerdictTooltip => "CPU peak from the {s}s burst window triggered by a 1s watch CPU jump (≥35% & +20pp) or a new Firing (CPU ≥35% / mem pressure ≥2 Warn/Critical band); shown for 6s after the window ends, then live verdict resumes.",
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
            AlertCpu => "CPU above {t}% for {s}s (now {v}%), top: {app}",
            AlertAppCpu => "App {app} CPU above {t}% for {s}s (now {v}%)",
            AlertMem => "Memory pressure is high (now {v}), top: {app}",
            AlertLeak => "{app} memory grew by {delta} ({from} → {to}); possible leak",
            AlertRules => "Alert Rules",
            AlertRulesDesc => "Requires High-Load Alerts on; changes apply immediately",
            AlertCpuHeading => "System CPU Threshold (exit 10 pts below)",
            AlertAppCpuHeading => "App CPU Threshold (single-core %, exit 30 pts below)",
            AlertForSecsHeading => "Duration (must exceed threshold continuously)",
            AlertCooldownHeading => "Cooldown (min gap per alert type)",
            AlertRepeatHeading => "Repeat Interval (while alert stays active)",
            LeakAlert => "Memory Leak Watch",
            LeakDesc => "Alerts on ≥512 MiB growth in 10 min; in-memory only",
            ShowAppIcons => "Show App Icons",
            ShowTotals => "Show Totals",
            ShowLagAnalysis => "Show Lag Analysis",
            IconStyle => "Icon Style",
            IconColor => "Color",
            IconMono => "Monochrome",
            AlertCpuOption => "{v}%",
            AlertForSecsOption => "{v} s",
            AlertCooldownOption => "{v} min",
            RotateSecondsOption => "{v}s",
            DotBreath => "Dot Breathing Animation",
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
        assert_eq!(tr(Lang::Zh, SettingsHiddenColumns), "隐藏列");
        assert_eq!(tr(Lang::En, SettingsHiddenColumns), "Hidden Columns");
        assert_eq!(tr(Lang::Zh, HideCpu), "隐藏 CPU 列");
        assert_eq!(tr(Lang::En, HideCpu), "Hide CPU Column");
        assert_eq!(tr(Lang::Zh, HideMem), "隐藏内存列");
        assert_eq!(tr(Lang::En, HideMem), "Hide Memory Column");
        assert_eq!(tr(Lang::Zh, HideProc), "隐藏进程数列");
        assert_eq!(tr(Lang::En, HideProc), "Hide Processes Column");
        assert_eq!(tr(Lang::Zh, HideNet), "隐藏网络列");
        assert_eq!(tr(Lang::En, HideNet), "Hide Network Column");
        assert_eq!(tr(Lang::Zh, HideDisk), "隐藏磁盘列");
        assert_eq!(tr(Lang::En, HideDisk), "Hide Disk Column");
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
        // Msg::ALL 由 define_msg! 生成：新增变体自动纳入穷举
        for &msg in Msg::ALL {
            let zh = placeholders(tr(Lang::Zh, msg));
            let en = placeholders(tr(Lang::En, msg));
            assert_eq!(
                zh, en,
                "中英文占位符不一致：{:?}（中文 {:?}，英文 {:?}）",
                msg, zh, en
            );
        }
        // CPU 通知正文必须包含持续秒数占位符
        assert!(placeholders(tr(Lang::Zh, AlertCpu)).contains("s"));
        assert!(placeholders(tr(Lang::En, AlertCpu)).contains("s"));
        assert!(Msg::ALL.contains(&ShowAppIcons));
        assert!(Msg::ALL.contains(&RotateSecondsOption));
        assert!(Msg::ALL.contains(&SettingsHiddenColumns));
        for msg in [HideCpu, HideMem, HideProc, HideNet, HideDisk] {
            assert!(Msg::ALL.contains(&msg));
        }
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

    #[test]
    fn burst_verdict_tooltip_covers_both_trigger_branches() {
        let zh = tr(Lang::Zh, Msg::BurstVerdictTooltip);
        let en = tr(Lang::En, Msg::BurstVerdictTooltip);
        for text in [zh, en] {
            assert!(
                placeholders(text).contains("s"),
                "tooltip 缺少 {{s}} 占位符：{text}"
            );
            assert!(text.contains("35%"), "tooltip 缺少 CPU ≥35% 判据：{text}");
            assert!(text.contains("20pp"), "tooltip 缺少 +20pp 判据：{text}");
            assert!(text.contains("≥2"), "tooltip 缺少内存压力 ≥2 档位：{text}");
            assert!(
                text.contains("Warn/Critical"),
                "tooltip 缺少 Warn/Critical 绝对档位说明：{text}"
            );
        }
        assert!(zh.contains("新 Firing"));
        assert!(en.contains("new Firing"));
    }
}
