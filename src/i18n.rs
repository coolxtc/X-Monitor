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
    UsedWord,
    // 峰值行 / 状态栏模式 / 通知 / 应用子菜单动作
    PeakLabel,
    TopApp,
    StatusBarMode,
    StatusRotate,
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
            UsedWord => "已使用",
            PeakLabel => "1 分钟峰值",
            TopApp => "最高",
            StatusBarMode => "状态栏显示",
            StatusRotate => "应用轮播",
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
            UsedWord => "used",
            PeakLabel => "1m Peak",
            TopApp => "Top",
            StatusBarMode => "Status Bar",
            StatusRotate => "App Rotation",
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
            UsedWord,
            PeakLabel,
            TopApp,
            StatusBarMode,
            StatusRotate,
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
