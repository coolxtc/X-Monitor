// 界面布局唯一来源：列名、排序列/排序键、表头像素位置、tabStops。
// 采样渲染（sampler）、菜单构建（menu）、富文本排版（objc）、配置（config）都从这里取常量/类型。

use crate::i18n::Msg;

pub const APP_ROWS: usize = 14;

// 状态栏项固定宽度（pt）：轮播时宽度不变，菜单栏其他图标不跳动。
pub const STATUS_WIDTH: f64 = 128.0;
// 状态栏文本字号范围（pt）：按文本实测宽度动态选择——短文本放大填满固定宽度
// （上限 13pt 与系统菜单栏默认字号一致，避免突兀），长文本缩小以多显示几个字
// （下限 11pt），连 11pt 都放不下才按 11pt 截断加「…」。
pub const STATUS_FONT_SIZE_MAX: f64 = 13.0;
pub const STATUS_FONT_SIZE_MIN: f64 = 11.0;
// 「仅圆点」模式下的状态栏项宽度（pt）：8pt 圆点 + 两侧各 10pt 点击余量
pub const STATUS_WIDTH_DOT: f64 = 28.0;
// 状态栏文本左右保底边距（pt）：截断预算 = STATUS_WIDTH - 2*边距 - 圆点 - 间距
// 只留极小 padding，其余宽度尽量用于把应用名多显示几位
pub const STATUS_SIDE_PAD: f64 = 0.5;

// 表头容器尺寸（pt）与表头文字相对数据列的右移偏移
pub const HEADER_WIDTH: f64 = 660.0;
// 数据列右边界到 HEADER_WIDTH 的右留白（pt）：最后一列宽由该留白与 TABLE_TABS 推导
pub const HEADER_RIGHT_PAD: f64 = 40.0;
pub const HEADER_HEIGHT: f64 = 20.0;
// 应用行名称前的图标尺寸（pt）与图标间距（等宽 13pt 空格约 7.8pt）
pub const APP_ICON_SIZE: f64 = 16.0;
pub const APP_ICON_GAP: f64 = 8.0;
// 表头文字起点比数据列起点右移 11pt（COLUMNS[i].x == TABLE_TABS[i + 1] + HEADER_TEXT_OFFSET）
pub const HEADER_TEXT_OFFSET: f64 = 11.0;

// 排序键：表头点击直接切换
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Count,
    Disk,
    Net,
}

impl SortKey {
    pub fn from_index(i: usize) -> Option<Self> {
        COLUMNS.get(i).and_then(|c| c.sort)
    }

    // 偏好设置持久化用的稳定标识
    pub fn as_name(self) -> &'static str {
        match self {
            SortKey::Cpu => "cpu",
            SortKey::Mem => "mem",
            SortKey::Count => "count",
            SortKey::Disk => "disk",
            SortKey::Net => "net",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "cpu" => Some(SortKey::Cpu),
            "mem" => Some(SortKey::Mem),
            "count" => Some(SortKey::Count),
            "disk" => Some(SortKey::Disk),
            "net" => Some(SortKey::Net),
            _ => None,
        }
    }
}

// 排序方向：默认降序（大的在前），再点同一列取反
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    pub fn as_name(self) -> &'static str {
        match self {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "asc" => Some(SortDir::Asc),
            "desc" => Some(SortDir::Desc),
            _ => None,
        }
    }

    pub fn arrow(self) -> &'static str {
        match self {
            SortDir::Asc => "↑",
            SortDir::Desc => "↓",
        }
    }
}

pub struct Column {
    pub title: Msg,
    pub sort: Option<SortKey>,
    // 表头 view 内相对位置：x/w
    pub x: f64,
    pub w: f64,
}

// 数据行（应用表格）tabStops：bar / name / CPU / 内存 / 进程 / 网络 / 磁盘
pub const TABLE_TABS: [f64; 7] = [0.0, 64.0, 268.0, 348.0, 418.0, 484.0, 550.0];
// 内存/电池/存储看板 tabStops：左 / 中 / 右
pub const BOARD_TABS: [f64; 3] = [0.0, 230.0, 465.0];
// 底部动作行 tabStops：左侧动作名 / 版本号（左对齐 tab 定位到 610pt，贴近菜单右缘）
pub const ACTION_TABS: [f64; 2] = [0.0, 610.0];
// 详情子菜单（Top 子进程 / 系统后台进程）tabStops：进程名 / PID / CPU / 内存
pub const SUB_TABS: [f64; 4] = [0.0, 240.0, 305.0, 375.0];
// 进程名列截断预算：必须明显小于第一列 tabStop，避免 tab 跳到下一列造成整行错位
pub const SUB_NAME_MAX_W: f64 = SUB_TABS[1] - SUB_TABS[0] - 20.0;
// 系统/后台详情子菜单最多展示的进程数（按 CPU 降序）
pub const SYSTEM_PROC_ROWS: usize = 20;

// 列顺序即表头顺序；表头相对数据行整体右移（setView 后 AppKit 重置 origin，偏移加在 cell 相对 x 上）。
// 列起点由数据列 tabStop + HEADER_TEXT_OFFSET 推导，列宽由相邻 tabStop 差值减去偏移推导，
// 末列右边界停在 HEADER_WIDTH - HEADER_RIGHT_PAD；改 TABLE_TABS 时表头自动跟随。
pub const COLUMNS: [Column; 6] = [
    Column {
        title: Msg::ColApp,
        sort: None,
        x: TABLE_TABS[1] + APP_ICON_SIZE + APP_ICON_GAP + HEADER_TEXT_OFFSET,
        w: TABLE_TABS[2] - TABLE_TABS[1] - HEADER_TEXT_OFFSET - APP_ICON_SIZE - APP_ICON_GAP,
    },
    Column {
        title: Msg::ColCpu,
        sort: Some(SortKey::Cpu),
        x: TABLE_TABS[2] + HEADER_TEXT_OFFSET,
        w: TABLE_TABS[3] - TABLE_TABS[2] - HEADER_TEXT_OFFSET,
    },
    Column {
        title: Msg::ColMem,
        sort: Some(SortKey::Mem),
        x: TABLE_TABS[3] + HEADER_TEXT_OFFSET,
        w: TABLE_TABS[4] - TABLE_TABS[3] - HEADER_TEXT_OFFSET,
    },
    Column {
        title: Msg::ColProc,
        sort: Some(SortKey::Count),
        x: TABLE_TABS[4] + HEADER_TEXT_OFFSET,
        w: TABLE_TABS[5] - TABLE_TABS[4] - HEADER_TEXT_OFFSET,
    },
    Column {
        title: Msg::ColNet,
        sort: Some(SortKey::Net),
        x: TABLE_TABS[5] + HEADER_TEXT_OFFSET,
        w: TABLE_TABS[6] - TABLE_TABS[5] - HEADER_TEXT_OFFSET,
    },
    Column {
        title: Msg::ColDisk,
        sort: Some(SortKey::Disk),
        x: TABLE_TABS[6] + HEADER_TEXT_OFFSET,
        w: HEADER_WIDTH - HEADER_RIGHT_PAD - TABLE_TABS[6] - HEADER_TEXT_OFFSET,
    },
];

// 注入 objc 层的纯数值排版参数：objc.rs 不反向依赖本模块，尺寸真相源仍在这里
pub const STATUS_METRICS: crate::objc::StatusMetrics = crate::objc::StatusMetrics {
    width: STATUS_WIDTH,
    width_dot: STATUS_WIDTH_DOT,
    side_pad: STATUS_SIDE_PAD,
    font_min: STATUS_FONT_SIZE_MIN,
    font_max: STATUS_FONT_SIZE_MAX,
};
pub const MENU_TABS: crate::objc::MenuTabs = crate::objc::MenuTabs {
    action: &ACTION_TABS,
    table: &TABLE_TABS,
    board: &BOARD_TABS,
    sub: &SUB_TABS,
};

// 应用列表头位置随图标开关变化：开图标时右移 16+8pt 并等宽收窄，右边界不变
pub fn app_column(show_app_icons: bool) -> (f64, f64) {
    if show_app_icons {
        (COLUMNS[0].x, COLUMNS[0].w)
    } else {
        let x = TABLE_TABS[1] + HEADER_TEXT_OFFSET;
        (x, COLUMNS[0].x + COLUMNS[0].w - x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_columns_fit_within_header_width() {
        let mut prev_end = 0.0;
        for (i, col) in COLUMNS.iter().enumerate() {
            assert!(col.x >= prev_end, "col {} overlaps previous", i);
            assert!(col.x + col.w <= HEADER_WIDTH, "col {} overflow", i);
            prev_end = col.x + col.w;
        }
        let (x, w) = app_column(false);
        assert_eq!(x, TABLE_TABS[1] + HEADER_TEXT_OFFSET);
        assert_eq!(x + w, COLUMNS[0].x + COLUMNS[0].w);
        assert!(x >= 0.0 && x + w <= HEADER_WIDTH);
    }

    #[test]
    fn column_widths_derive_from_tabs() {
        // 名称列含图标缩进，扣除图标与间距后应等于原始 193 - 16 - 8
        assert_eq!(
            COLUMNS[0].w + APP_ICON_SIZE + APP_ICON_GAP,
            193.0,
            "app column raw width"
        );
        for (i, expected) in [69.0, 59.0, 55.0, 55.0, 59.0].iter().enumerate() {
            assert_eq!(COLUMNS[i + 1].w, *expected, "col {} width", i + 1);
        }
        assert_eq!(COLUMNS[5].x + COLUMNS[5].w, HEADER_WIDTH - HEADER_RIGHT_PAD);
    }

    #[test]
    fn sort_names_roundtrip_for_persistence() {
        for key in [
            SortKey::Cpu,
            SortKey::Mem,
            SortKey::Count,
            SortKey::Disk,
            SortKey::Net,
        ] {
            assert_eq!(SortKey::from_name(key.as_name()), Some(key));
        }
        assert_eq!(SortKey::from_name("unknown"), None);
        assert_eq!(
            SortDir::from_name(SortDir::Asc.as_name()),
            Some(SortDir::Asc)
        );
        assert_eq!(
            SortDir::from_name(SortDir::Desc.as_name()),
            Some(SortDir::Desc)
        );
        assert_eq!(SortDir::from_name(""), None);
        assert_eq!(SortDir::Asc.arrow(), "↑");
        assert_eq!(SortDir::Desc.arrow(), "↓");
    }
}
