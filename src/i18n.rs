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

    // 系统首选语言（如 "zh-Hans-CN" / "en-US"）→ 界面语言：zh 开头用中文，其余英文
    pub fn from_preferred(preferred: Option<&str>) -> Self {
        match preferred {
            Some(tag) if tag.to_ascii_lowercase().starts_with("zh") => Lang::Zh,
            _ => Lang::En,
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
    BatteryPower,
    MaxCapacity,
    CycleCount,
    Temperature,
    NotAvailable,
    // 存储看板
    StorageLabel,
    UsedWord,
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
            BatteryPower => "电池",
            MaxCapacity => "最大容量",
            CycleCount => "循环次数",
            Temperature => "温度",
            NotAvailable => "不可用",
            StorageLabel => "储存",
            UsedWord => "已使用",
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
            BatteryPower => "Battery",
            MaxCapacity => "Max Capacity",
            CycleCount => "Cycle Count",
            Temperature => "Temperature",
            NotAvailable => "N/A",
            StorageLabel => "Storage",
            UsedWord => "used",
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
    fn lang_from_system_preferred_language() {
        assert_eq!(Lang::from_preferred(Some("zh-Hans-CN")), Lang::Zh);
        assert_eq!(Lang::from_preferred(Some("zh-Hant")), Lang::Zh);
        assert_eq!(Lang::from_preferred(Some("en-US")), Lang::En);
        assert_eq!(Lang::from_preferred(Some("ja-JP")), Lang::En);
        assert_eq!(Lang::from_preferred(None), Lang::En);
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
}
