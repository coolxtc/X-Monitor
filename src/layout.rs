// 界面布局唯一来源：列名、排序列、表头像素位置、tabStops。
// 采样渲染（sampler）、菜单构建（menu）、富文本排版（objc）都从这里取常量。

use crate::i18n::Msg;
use crate::sampler::SortKey;

pub const APP_ROWS: usize = 14;

// 状态栏项固定宽度（pt）：轮播时宽度不变，菜单栏其他图标不跳动。
pub const STATUS_WIDTH: f64 = 128.0;
// 状态栏文本字号范围（pt）：按文本实测宽度动态选择——短文本放大填满固定宽度
// （上限 13pt 与系统菜单栏默认字号一致，避免突兀），长文本缩小以多显示几个字
// （下限 9pt），连 9pt 都放不下才按 9pt 截断加「…」。
pub const STATUS_FONT_SIZE_MAX: f64 = 13.0;
pub const STATUS_FONT_SIZE_MIN: f64 = 9.0;
// 状态栏文本左右保底边距（pt）：截断预算 = STATUS_WIDTH - 2*边距 - 圆点 - 间距
// 只留极小 padding，其余宽度尽量用于把应用名多显示几位
pub const STATUS_SIDE_PAD: f64 = 0.5;

pub struct Column {
    pub title: Msg,
    pub sort: Option<SortKey>,
    // 表头 view 内相对位置：x/w（menu.rs 的 HEADER_COLS）
    pub x: f64,
    pub w: f64,
}

// 列顺序即表头顺序；表头相对数据行整体右移（setView 后 AppKit 重置 origin，偏移加在 cell 相对 x 上）
pub const COLUMNS: [Column; 6] = [
    Column { title: Msg::ColApp, sort: None, x: 75.0, w: 193.0 },
    Column { title: Msg::ColCpu, sort: Some(SortKey::Cpu), x: 279.0, w: 69.0 },
    Column { title: Msg::ColMem, sort: Some(SortKey::Mem), x: 359.0, w: 59.0 },
    Column { title: Msg::ColProc, sort: Some(SortKey::Count), x: 429.0, w: 55.0 },
    Column { title: Msg::ColNet, sort: Some(SortKey::Net), x: 495.0, w: 55.0 },
    Column { title: Msg::ColDisk, sort: Some(SortKey::Disk), x: 561.0, w: 59.0 },
];

// 数据行（应用表格）tabStops：bar / name / CPU / 内存 / 进程 / 网络 / 磁盘
pub const TABLE_TABS: [f64; 7] = [0.0, 64.0, 268.0, 348.0, 418.0, 484.0, 550.0];
// 内存/电池/存储看板 tabStops：左 / 中 / 右
pub const BOARD_TABS: [f64; 3] = [0.0, 230.0, 465.0];
