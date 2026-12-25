// 界面布局唯一来源：列名、排序列/排序键、表头像素位置、tabStops。
// 采样渲染（sampler）、菜单构建（menu）、富文本排版（objc）、配置（config）都从这里取常量/类型。

use crate::i18n::Msg;
use std::sync::{Mutex, OnceLock};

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

// 表头容器宽度上限（pt）：5 列全显时的最大宽度，隐藏列时按 panel_width() 收缩
pub const HEADER_WIDTH: f64 = 760.0;
// 数据列右边界到面板右缘的右留白（pt）：panel_width() = data_end() + HEADER_RIGHT_PAD
pub const HEADER_RIGHT_PAD: f64 = 40.0;
pub const HEADER_HEIGHT: f64 = 20.0;
// 应用行名称前的图标尺寸（pt）与图标间距（等宽 13pt 空格约 7.8pt）
pub const APP_ICON_SIZE: f64 = 16.0;
pub const APP_ICON_GAP: f64 = 8.0;
// 表头文字起点比数据列起点右移 11pt（columns()[i].x == table_tabs()[i + 1] + HEADER_TEXT_OFFSET）
pub const HEADER_TEXT_OFFSET: f64 = 11.0;

// 排序键：表头点击直接切换；顺序与 ALL_DATA_COLUMNS / 显示顺序一致
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Count,
    Net,
    Disk,
}

// 全部可显示数据列，顺序即显示顺序（隐藏列的位掩码索引以此为准）
pub const ALL_DATA_COLUMNS: [SortKey; 5] = [
    SortKey::Cpu,
    SortKey::Mem,
    SortKey::Count,
    SortKey::Net,
    SortKey::Disk,
];

impl SortKey {
    // 偏好设置持久化用的稳定标识
    pub fn as_name(self) -> &'static str {
        match self {
            SortKey::Cpu => "cpu",
            SortKey::Mem => "mem",
            SortKey::Count => "count",
            SortKey::Net => "net",
            SortKey::Disk => "disk",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "cpu" => Some(SortKey::Cpu),
            "mem" => Some(SortKey::Mem),
            "count" => Some(SortKey::Count),
            "net" => Some(SortKey::Net),
            "disk" => Some(SortKey::Disk),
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

#[derive(Clone, Copy, PartialEq)]
pub struct Column {
    pub title: Msg,
    pub sort: Option<SortKey>,
    // 表头 view 内相对位置：x/w
    pub x: f64,
    pub w: f64,
}

// 5 列全显时的看板三栏 tabStops 基准：左 / 中 / 右，隐藏列时按 data_end()/DATA_END 等比收缩
pub const BOARD_TABS: [f64; 3] = [0.0, 260.0, 520.0];
// 5 列全显时的底部动作行 tabStops 基准：左侧动作名 / 版本号（左对齐 tab 贴近菜单右缘）
pub const ACTION_TABS: [f64; 2] = [0.0, 710.0];
// 详情子菜单（Top 子进程 / 系统后台进程）tabStops：进程名 / PID / CPU / 内存
pub const SUB_TABS: [f64; 4] = [0.0, 240.0, 305.0, 375.0];
// 进程名列截断预算：必须明显小于第一列 tabStop，避免 tab 跳到下一列造成整行错位
pub const SUB_NAME_MAX_W: f64 = SUB_TABS[1] - SUB_TABS[0] - 20.0;
// 系统/后台详情子菜单最多展示的进程数（按 CPU 降序）
pub const SYSTEM_PROC_ROWS: usize = 20;

// 数据行 tabStops 前三项固定：bar / name / 数据列起点
const BASE_TABS: [f64; 3] = [0.0, 64.0, 268.0];
// 数据列起点与 5 列全显时的右边界（720.0）：单列宽固定为 (720 - 268) / 5 = 90.4pt
const DATA_START: f64 = BASE_TABS[2];
const DATA_END: f64 = HEADER_WIDTH - HEADER_RIGHT_PAD;
pub const COL_WIDTH: f64 = (DATA_END - DATA_START) / ALL_DATA_COLUMNS.len() as f64;

// 注入 objc 层的纯数值排版参数：objc.rs 不反向依赖本模块，尺寸真相源仍在这里
pub const STATUS_METRICS: crate::objc::StatusMetrics = crate::objc::StatusMetrics {
    width: STATUS_WIDTH,
    width_dot: STATUS_WIDTH_DOT,
    side_pad: STATUS_SIDE_PAD,
    font_min: STATUS_FONT_SIZE_MIN,
    font_max: STATUS_FONT_SIZE_MAX,
};

// 列顺序即表头顺序；表头相对数据行整体右移（setView 后 AppKit 重置 origin，偏移加在 cell 相对 x 上）。
// 列起点由数据列 tabStop + HEADER_TEXT_OFFSET 推导，列宽由相邻 tabStop 差值减去偏移推导，
// 每列固定 COL_WIDTH；隐藏列时面板、看板三栏与动作行 tabStops 随可见列数一起收缩。
struct TableLayout {
    tabs: &'static [f64],
    columns: &'static [Column],
    board: &'static [f64],
    action: &'static [f64],
    end: f64,
    width: f64,
}

struct DerivedLayout {
    tabs: Vec<f64>,
    columns: Vec<Column>,
    board: [f64; 3],
    action: [f64; 2],
    end: f64,
    width: f64,
}

impl DerivedLayout {
    fn leak(self) -> TableLayout {
        TableLayout {
            tabs: Box::leak(self.tabs.into_boxed_slice()),
            columns: Box::leak(self.columns.into_boxed_slice()),
            board: Box::leak(Box::new(self.board)),
            action: Box::leak(Box::new(self.action)),
            end: self.end,
            width: self.width,
        }
    }
}

static TABLE_LAYOUT: OnceLock<Mutex<TableLayout>> = OnceLock::new();

// 动态布局是进程级全局缓存，跨模块单测共用一把锁避免并行测试互相改变可见列集合
#[cfg(test)]
static TEST_LAYOUT_LOCK: Mutex<()> = Mutex::new(());

// 退出临界区时复位全局布局，防止测试遗留的隐藏列集合影响后续测试；
// 持锁字段在 Drop 主体之后释放，且 sync_table_tabs 只锁 TABLE_LAYOUT，不会死锁
#[cfg(test)]
pub struct TestLayoutGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for TestLayoutGuard {
    fn drop(&mut self) {
        sync_table_tabs(&[]);
    }
}

#[cfg(test)]
pub fn test_layout_lock() -> TestLayoutGuard {
    TestLayoutGuard {
        _lock: TEST_LAYOUT_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

fn layout_state() -> &'static Mutex<TableLayout> {
    TABLE_LAYOUT.get_or_init(|| Mutex::new(derive_layout(&[]).leak()))
}

fn column_title(key: SortKey) -> Msg {
    match key {
        SortKey::Cpu => Msg::ColCpu,
        SortKey::Mem => Msg::ColMem,
        SortKey::Count => Msg::ColProc,
        SortKey::Net => Msg::ColNet,
        SortKey::Disk => Msg::ColDisk,
    }
}

fn derive_layout(hidden: &[SortKey]) -> DerivedLayout {
    let mut visible = visible_data_columns(hidden);
    if visible.is_empty() {
        // 防御非法配置（全部隐藏）：至少显示一列，避免面板过窄
        visible.extend_from_slice(&ALL_DATA_COLUMNS);
    }
    let end = DATA_START + COL_WIDTH * visible.len() as f64;
    let mut tabs = Vec::with_capacity(3 + visible.len());
    tabs.extend_from_slice(&BASE_TABS);
    let app_x = BASE_TABS[1] + APP_ICON_SIZE + APP_ICON_GAP + HEADER_TEXT_OFFSET;
    let mut columns = Vec::with_capacity(1 + visible.len());
    columns.push(Column {
        title: Msg::ColApp,
        sort: None,
        x: app_x,
        w: DATA_START - app_x,
    });
    for (i, &key) in visible.iter().enumerate() {
        let tab_end = DATA_START + COL_WIDTH * (i + 1) as f64;
        tabs.push(tab_end);
        columns.push(Column {
            title: column_title(key),
            sort: Some(key),
            x: tabs[2 + i] + HEADER_TEXT_OFFSET,
            w: tab_end - tabs[2 + i] - HEADER_TEXT_OFFSET,
        });
    }
    let r = end / DATA_END;
    let board = [BOARD_TABS[0], BOARD_TABS[1] * r, BOARD_TABS[2] * r];
    let action = [ACTION_TABS[0], end - (DATA_END - ACTION_TABS[1])];
    DerivedLayout {
        tabs,
        columns,
        board,
        action,
        end,
        width: end + HEADER_RIGHT_PAD,
    }
}

// 按 Visible 列重算 tabStops、表头列宽与面板宽度；幂等，变化时清 objc 属性缓存防止复用旧 tabStops
pub fn sync_table_tabs(hidden: &[SortKey]) {
    let layout = derive_layout(hidden);
    let mut guard = layout_state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.tabs == layout.tabs.as_slice()
        && guard.columns == layout.columns.as_slice()
        && guard.board == layout.board.as_slice()
        && guard.action == layout.action.as_slice()
        && guard.end == layout.end
        && guard.width == layout.width
    {
        return;
    }
    *guard = layout.leak();
    drop(guard);
    crate::objc::clear_table_attrs_cache();
}

pub fn data_end() -> f64 {
    layout_state().lock().unwrap_or_else(|e| e.into_inner()).end
}

pub fn panel_width() -> f64 {
    layout_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .width
}

pub fn table_tabs() -> &'static [f64] {
    layout_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
}

pub fn board_tabs() -> &'static [f64] {
    layout_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .board
}

pub fn action_tabs() -> &'static [f64] {
    layout_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .action
}

pub fn columns() -> &'static [Column] {
    layout_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .columns
}

pub fn menu_tabs() -> crate::objc::MenuTabs {
    crate::objc::MenuTabs {
        action: action_tabs(),
        table: table_tabs(),
        board: board_tabs(),
        sub: &SUB_TABS,
    }
}

pub fn visible_data_columns(hidden: &[SortKey]) -> Vec<SortKey> {
    ALL_DATA_COLUMNS
        .iter()
        .copied()
        .filter(|key| !hidden.contains(key))
        .collect()
}

pub fn sort_key_at_header_index(i: usize) -> Option<SortKey> {
    columns().get(i).and_then(|c| c.sort)
}

// 应用列表头位置随图标开关变化：开图标时右移 16+8pt 并等宽收窄，右边界不变
pub fn app_column(show_app_icons: bool) -> (f64, f64) {
    let cols = columns();
    if show_app_icons {
        (cols[0].x, cols[0].w)
    } else {
        let x = BASE_TABS[1] + HEADER_TEXT_OFFSET;
        (x, cols[0].x + cols[0].w - x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_guard() -> TestLayoutGuard {
        test_layout_lock()
    }

    #[test]
    fn header_columns_fit_within_header_width() {
        let _g = test_guard();
        sync_table_tabs(&[]);
        let cols = columns();
        let tabs = table_tabs();
        assert_eq!(data_end(), 720.0);
        assert_eq!(panel_width(), 760.0);
        assert_eq!(board_tabs(), &[0.0, 260.0, 520.0]);
        assert_eq!(action_tabs(), &[0.0, 710.0]);
        assert_eq!(tabs.len(), 3 + ALL_DATA_COLUMNS.len());
        assert_eq!(tabs[0], BASE_TABS[0]);
        assert_eq!(tabs[1], BASE_TABS[1]);
        assert_eq!(tabs[2], DATA_START);
        assert_eq!(*tabs.last().unwrap(), data_end());
        assert_eq!(cols.len(), 1 + ALL_DATA_COLUMNS.len());
        let mt = menu_tabs();
        assert_eq!(mt.table, tabs);
        assert_eq!(mt.board, board_tabs());
        assert_eq!(mt.action, action_tabs());
        assert_eq!(mt.sub, &SUB_TABS);
        let mut prev_end = 0.0;
        for (i, col) in cols.iter().enumerate() {
            assert!(col.x >= prev_end, "col {} overlaps previous", i);
            assert!(col.x + col.w <= data_end(), "col {} overflow", i);
            prev_end = col.x + col.w;
        }
        let (x, w) = app_column(false);
        assert_eq!(x, BASE_TABS[1] + HEADER_TEXT_OFFSET);
        assert_eq!(x + w, cols[0].x + cols[0].w);
        assert_eq!(x + w, DATA_START);
        assert!(x >= 0.0 && x + w <= data_end());
    }

    #[test]
    fn column_widths_derive_from_tabs() {
        let _g = test_guard();
        sync_table_tabs(&[]);
        let cols = columns();
        let tabs = table_tabs();
        // 名称列含图标缩进，扣除图标与间距后应等于原始 268 - 64 - 11 = 193
        assert_eq!(
            cols[0].w + APP_ICON_SIZE + APP_ICON_GAP,
            193.0,
            "app column raw width"
        );
        let step = COL_WIDTH;
        assert!((step - 90.4).abs() < 1e-9);
        for (i, &key) in ALL_DATA_COLUMNS.iter().enumerate() {
            assert_eq!(cols[i + 1].sort, Some(key));
            assert!((tabs[3 + i] - tabs[2 + i] - step).abs() < 1e-9);
            assert_eq!(cols[i + 1].x, tabs[2 + i] + HEADER_TEXT_OFFSET);
            assert!((cols[i + 1].w - (step - HEADER_TEXT_OFFSET)).abs() < 1e-9);
        }
        assert_eq!(cols[5].x + cols[5].w, data_end());
        assert_eq!(sort_key_at_header_index(0), None);
        for (i, &key) in ALL_DATA_COLUMNS.iter().enumerate() {
            assert_eq!(sort_key_at_header_index(i + 1), Some(key));
        }
        assert_eq!(sort_key_at_header_index(6), None);

        // 隐藏列后：列宽仍为 90.4pt，tabStops 与面板宽度随可见列数一起收缩
        let hidden = [SortKey::Cpu, SortKey::Net];
        let visible = visible_data_columns(&hidden);
        assert_eq!(visible, vec![SortKey::Mem, SortKey::Count, SortKey::Disk]);
        sync_table_tabs(&hidden);
        let tabs = table_tabs();
        let cols = columns();
        assert_eq!(tabs.len(), 3 + visible.len());
        assert_eq!(*tabs.last().unwrap(), data_end());
        assert_eq!(data_end(), 720.0 - 2.0 * COL_WIDTH);
        assert_eq!(panel_width(), data_end() + HEADER_RIGHT_PAD);
        assert!(board_tabs()[2] < data_end());
        assert!(action_tabs()[1] < data_end());
        assert_eq!(cols.len(), 1 + visible.len());
        assert_eq!(cols[0].x + cols[0].w, DATA_START);
        for (i, &key) in visible.iter().enumerate() {
            assert_eq!(cols[i + 1].sort, Some(key));
            assert!((tabs[3 + i] - tabs[2 + i] - COL_WIDTH).abs() < 1e-9);
            assert_eq!(cols[i + 1].x, tabs[2 + i] + HEADER_TEXT_OFFSET);
            assert_eq!(
                cols[i + 1].w,
                tabs[3 + i] - tabs[2 + i] - HEADER_TEXT_OFFSET
            );
            assert!(cols[i + 1].x + cols[i + 1].w <= data_end());
        }
        assert_eq!(cols[3].x + cols[3].w, data_end());
        assert_eq!(sort_key_at_header_index(3), Some(SortKey::Disk));
        assert_eq!(sort_key_at_header_index(4), None);
        let mt = menu_tabs();
        assert_eq!(mt.table, tabs);
        assert_eq!(mt.board, board_tabs());
        assert_eq!(mt.action, action_tabs());

        // 隐藏 1~4 列时每多隐藏一列，data_end() 精确递减 COL_WIDTH
        for hide_count in 1..ALL_DATA_COLUMNS.len() {
            let hidden = &ALL_DATA_COLUMNS[..hide_count];
            sync_table_tabs(hidden);
            assert_eq!(data_end(), DATA_START + COL_WIDTH * (5 - hide_count) as f64);
            assert_eq!(*table_tabs().last().unwrap(), data_end());
            assert_eq!(panel_width(), data_end() + HEADER_RIGHT_PAD);
            assert!(board_tabs()[2] < data_end());
            assert!(action_tabs()[1] < data_end());
            let mt = menu_tabs();
            assert_eq!(mt.table, table_tabs());
            assert_eq!(mt.board, board_tabs());
            assert_eq!(mt.action, action_tabs());
            for col in columns() {
                assert!(col.x + col.w <= data_end(), "col overflow");
            }
        }
        sync_table_tabs(&[]);
    }

    #[test]
    fn sort_names_roundtrip_for_persistence() {
        for key in ALL_DATA_COLUMNS {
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
