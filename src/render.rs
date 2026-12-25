// 菜单行渲染：由 sampler.rs 迁出，负责把 Snapshot 格式化为菜单行模型。

use crate::config;
use crate::i18n::{tr, Lang, Msg};
use crate::layout::{self, SortKey};
use crate::sampler::{Row, RowAction, Snapshot, SuspectApp, SuspectReason};

const NAME_W: usize = 21; // 名称列（193pt）扣除图标与间距（24pt）后的显示宽度

// 表头各列的显示文本（供自定义 view 的独立 label 更新，与数据列像素对齐）
// 排序列在文案后加空格 + 方向箭头（macOS Finder 风格），不贴着文字
pub fn header_labels(lang: Lang) -> Vec<String> {
    let pref = config::sort_pref();
    layout::columns()
        .iter()
        .map(|col| match col.sort {
            Some(key) if key == pref.key => format!("{} {}", tr(lang, col.title), pref.dir.arrow()),
            _ => tr(lang, col.title).to_string(),
        })
        .collect()
}

fn char_width(c: char) -> usize {
    let u = c as u32;
    // 东亚宽字符 + 全角 + emoji 按 2 格算
    if (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE10..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1FAFF).contains(&u)
        // 几何图形块（▰ █ ░ 等）：等宽字体下渲染为 2 格
        || (0x2500..=0x25FF).contains(&u)
    {
        2
    } else {
        1
    }
}

pub(crate) fn truncate(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw > max_width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out
}

pub fn human_mem(kb: u64) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.2}G", kb as f64 / 1024.0 / 1024.0)
    } else if kb >= 1024 {
        format!("{}M", kb / 1024)
    } else {
        format!("{}K", kb)
    }
}

// 速率单元格：≥1 B/s 用 human_rate，否则显示 "-"（无活动）
pub fn rate_cell(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1.0 {
        human_rate(bytes_per_sec)
    } else {
        "-".to_string()
    }
}

pub fn human_rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1}G", bytes_per_sec / 1024.0 / 1024.0 / 1024.0)
    } else if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{:.1}M", bytes_per_sec / 1024.0 / 1024.0)
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.0}K", bytes_per_sec / 1024.0)
    } else if bytes_per_sec > 0.1 {
        format!("{:.0}B", bytes_per_sec)
    } else {
        "·".to_string()
    }
}

pub(crate) fn mini_bar(fraction: f64) -> String {
    const W: usize = 5;
    // 平方根刻度：低占用也有区分度，同时保持相对关系直观
    let whole = if fraction <= 0.001 {
        0
    } else {
        ((fraction.sqrt() * W as f64) as usize).clamp(1, W)
    };
    // 固定 5 字符宽度：实心 ▰ / 空心 ▱ 协调配色
    format!("{}{}", "▰".repeat(whole), "▱".repeat(W - whole))
}

// 卡顿归因文案：单次 match 同时给出简短理由与悬停解释，保持两种文案逐条对应
pub(crate) fn suspect_texts(s: &SuspectApp, lang: Lang) -> (String, String) {
    let pairs = s
        .reasons
        .iter()
        .map(|(r, v)| match r {
            SuspectReason::SustainedCpu => (
                tr(lang, Msg::SuspectSustained).replace("{v}", v),
                tr(lang, Msg::ExplainSustainedCpu).replace("{v}", v),
            ),
            SuspectReason::PeakCpu => (
                tr(lang, Msg::SuspectPeak).replace("{v}", v),
                tr(lang, Msg::ExplainPeakCpu).replace("{v}", v),
            ),
            SuspectReason::PageThrash => (
                tr(lang, Msg::SuspectPageThrash).replace("{v}", v),
                tr(lang, Msg::ExplainPageThrash).replace("{v}", v),
            ),
            SuspectReason::DiskIo => (
                tr(lang, Msg::SuspectDisk).replace("{v}", v),
                tr(lang, Msg::ExplainDiskIo).replace("{v}", v),
            ),
            SuspectReason::ThreadStorm => (
                tr(lang, Msg::SuspectThreadStorm).replace("{v}", v),
                tr(lang, Msg::ExplainThreadStorm).replace("{v}", v),
            ),
            SuspectReason::Blocked => (
                tr(lang, Msg::SuspectBlocked).replace("{v}", v),
                tr(lang, Msg::ExplainBlocked).replace("{v}", v),
            ),
            SuspectReason::Throttled => (
                tr(lang, Msg::SuspectThrottled).to_string(),
                tr(lang, Msg::ExplainThrottled).to_string(),
            ),
        })
        .collect::<Vec<_>>();
    let reason = pairs
        .iter()
        .map(|(r, _)| r.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let tooltip = pairs
        .iter()
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (reason, tooltip)
}

// 按主因给出通用建议动作（不硬编码任何进程/bundle 名）
fn verdict_advice(reason: SuspectReason, lang: Lang) -> &'static str {
    match reason {
        SuspectReason::SustainedCpu | SuspectReason::PeakCpu => tr(lang, Msg::AdviceCpu),
        SuspectReason::PageThrash => tr(lang, Msg::AdviceMem),
        SuspectReason::DiskIo => tr(lang, Msg::AdviceDisk),
        SuspectReason::ThreadStorm | SuspectReason::Blocked | SuspectReason::Throttled => {
            tr(lang, Msg::AdviceBackground)
        }
    }
}

// 为尾部标记（如 "  ⓘ"）预留实测宽度后截断正文，保证拼接不超预算且不丢失标记
fn truncate_with_mark(body_src: &str, mark: &str, budget: f64) -> String {
    let font = crate::menu::FONT_SIZE;
    let mark_w = crate::objc::menu_text_width(mark, font);
    let body_budget = (budget - mark_w).max(0.0);
    let body = crate::objc::truncate_menu_text(body_src, body_budget, font);
    let text = format!("{body}{mark}");
    // 拼接后若仍有测量累积误差，只收紧 body，绝不吃掉尾部标记
    let overflow = crate::objc::menu_text_width(&text, font) - budget;
    if overflow > 0.0 {
        let body = crate::objc::truncate_menu_text(
            body_src,
            (body_budget - overflow - 2.0).max(0.0),
            font,
        );
        return format!("{body}{mark}");
    }
    text
}

// 看板行按实际段数逐段实测截断：非末段占 [tabs[i], tabs[i+1])，
// 末段（2 段行同样适用）占 [tabs[tabs.len()-1], data_end())
fn truncate_board_line(line: &str) -> String {
    let tabs = layout::board_tabs();
    let data_end = layout::data_end();
    let segs: Vec<&str> = line.split('\t').collect();
    let last = segs.len().saturating_sub(1);
    segs.iter()
        .enumerate()
        .map(|(i, seg)| {
            let col_w = if i == last {
                data_end - tabs[tabs.len() - 1]
            } else {
                tabs[i + 1] - tabs[i]
            };
            crate::objc::truncate_menu_text(seg, (col_w - 8.0).max(0.0), crate::menu::FONT_SIZE)
        })
        .collect::<Vec<_>>()
        .join("\t")
}

// 生成菜单行模型：行数恒定（表头/应用段固定 APP_ROWS 行/看板无效也占位），
// 菜单 build/update 据此按固定下标更新，不依赖字符串匹配。
pub fn render_rows(snap: &Snapshot) -> Vec<Row> {
    let lang = snap.settings.lang;
    let hidden = config::hidden_column_keys(snap.settings);
    // 表头与数据行共享同一份动态布局，避免外部直接调 render_rows 时表头停留在旧列集合
    layout::sync_table_tabs(&hidden);
    let cols = layout::visible_data_columns(&hidden);
    let mut rows = Vec::new();
    rows.push(Row::Header(header_labels(lang).join("\t")));
    rows.push(Row::Sep);

    let scale = snap.apps.iter().map(|a| a.cpu).fold(25.0, f64::max);
    for i in 0..layout::APP_ROWS {
        match snap.apps.get(i) {
            Some(a) => {
                let mut parts = vec![
                    mini_bar(a.cpu / scale),
                    truncate(a.display_or_name(), NAME_W),
                ];
                for &key in &cols {
                    parts.push(match key {
                        SortKey::Cpu => format!("{:.1}%", a.cpu),
                        SortKey::Mem => human_mem(a.mem_kb),
                        SortKey::Count => format!("{}p", a.count),
                        SortKey::Net => rate_cell(a.net_rate()),
                        SortKey::Disk => rate_cell(a.disk_rate()),
                    });
                }
                rows.push(Row::App {
                    idx: i,
                    text: parts.join("\t"),
                });
            }
            None => rows.push(Row::Text(String::new())), // 空占位行，保持行数恒定
        }
    }

    let ucpu: f64 = snap.apps.iter().map(|a| a.cpu).sum();
    let umem: u64 = snap.apps.iter().map(|a| a.mem_kb).sum();
    let ucount: usize = snap.apps.iter().map(|a| a.count).sum();
    let unet: f64 = snap.apps.iter().map(|a| a.net_rate()).sum();
    let udisk: f64 = snap.apps.iter().map(|a| a.disk_rate()).sum();
    let (scpu, smem, scnt, snet, sdisk) = match &snap.system {
        Some(s) => (s.cpu, s.mem_kb, s.count, s.net_rate(), s.disk_rate()),
        None => (0.0, 0, 0, 0.0, 0.0),
    };
    // 汇总行按当前可见列拼装：第一列固定为名称，后续与表头数据列一一对应
    let summary_row =
        |label: String, cpu: f64, mem: String, count: usize, net: f64, disk: f64| -> String {
            let mut parts = vec![String::new(), label];
            for &key in &cols {
                parts.push(match key {
                    SortKey::Cpu => format!("{:.1}%", cpu),
                    SortKey::Mem => mem.clone(),
                    SortKey::Count => format!("{}p", count),
                    SortKey::Net => rate_cell(net),
                    SortKey::Disk => rate_cell(disk),
                });
            }
            parts.join("\t")
        };
    rows.push(Row::Sep);
    rows.push(Row::Totals(summary_row(
        tr(lang, Msg::UserAppsTotal).to_string(),
        ucpu,
        human_mem(umem),
        ucount,
        unet,
        udisk,
    )));
    rows.push(Row::SystemSummary(summary_row(
        tr(lang, Msg::SystemBackground).to_string(),
        scpu,
        human_mem(smem),
        scnt,
        snet,
        sdisk,
    )));
    // 整机负载行：CPU 为 host_statistics 整机口径（0~100%，与呼吸圆点同源）；
    // 内存取整机「已使用内存」（物理口径，≤ 物理内存），不能对上方各行
    // phys_footprint 求和——各进程占用含共享/压缩/换出页，相加会超过物理内存；
    // 进程数/网络/磁盘仍是上方所有行的合计（网络/磁盘为实时速率之和）
    let net_sum = unet + snet;
    let disk_sum = udisk + sdisk;
    let overall_mem = if snap.mem.used_gb > 0.0 {
        format!("{:.2}G", snap.mem.used_gb)
    } else {
        human_mem(umem + smem)
    };
    rows.push(Row::Totals(summary_row(
        tr(lang, Msg::TotalLoad).to_string(),
        snap.sys_cpu,
        overall_mem,
        ucount + scnt,
        net_sum,
        disk_sum,
    )));
    // 卡顿分析小节：标题 + 2 个固定槽位，多余槽位用 setHidden 隐藏（行数与下标不变）
    rows.push(Row::Sep);
    rows.push(Row::LagHeading(tr(lang, Msg::SuspectHeading).to_string()));
    let has_verdict_override = snap.verdict_override.is_some();
    let slot_budget = crate::layout::data_end() - 8.0;
    let mark = "  ⓘ";
    for slot in 0..2 {
        let (hidden, text, tooltip) = match snap.suspects.get(slot) {
            Some(s) => {
                let (reason, tooltip) = suspect_texts(s, lang);
                (
                    // 主嫌疑人由一句话结论行统一呈现（理由 + 建议 + ⓘ），避免两行重复；
                    // 突发事后结论存在时恢复显示实时主嫌疑人，两者内容不同
                    slot == 0 && !has_verdict_override,
                    truncate_with_mark(
                        &format!("{} — {}", truncate(&s.display, 40), reason),
                        mark,
                        slot_budget,
                    ),
                    tooltip,
                )
            }
            None if slot == 0 => (
                false,
                crate::objc::truncate_menu_text(
                    tr(lang, Msg::SuspectNone),
                    slot_budget,
                    crate::menu::FONT_SIZE,
                ),
                String::new(),
            ),
            None => (true, String::new(), String::new()),
        };
        rows.push(Row::SuspectSlot {
            hidden: hidden || !snap.settings.show_lag_analysis,
            text,
            tooltip,
        });
    }
    // 一句话卡顿结论：直接派生自 suspects[0]，复用既有 2 帧确认 + 3 帧清除迟滞，
    // 不额外叠加拍数保持；恒定存在、无结论时隐藏，保持非 Sep 行数恒定
    let budget = crate::layout::data_end();
    let (verdict_hidden, verdict_text, verdict_tooltip) = match &snap.verdict_override {
        Some((text, tooltip)) if snap.settings.show_lag_analysis => (
            false,
            crate::objc::truncate_menu_text(text, budget - 8.0, crate::menu::FONT_SIZE),
            tooltip.clone(),
        ),
        _ => match snap.suspects.first() {
            Some(s) if snap.settings.show_lag_analysis => {
                let (reason, tooltip) = suspect_texts(s, lang);
                let advice = s
                    .reasons
                    .first()
                    .map(|(r, _)| verdict_advice(*r, lang))
                    .unwrap_or("");
                let body = truncate_with_mark(
                    &format!("{} — {} · {}", truncate(&s.display, 40), reason, advice),
                    mark,
                    budget - 8.0,
                );
                (false, body, tooltip)
            }
            _ => (true, String::new(), String::new()),
        },
    };
    rows.push(Row::LagVerdict {
        hidden: verdict_hidden,
        text: verdict_text,
        tooltip: verdict_tooltip,
    });
    rows.push(Row::Sep);
    // 内存详情看板（对应活动监视器内存面板）
    rows.push(Row::Text(tr(lang, Msg::MemorySection).to_string()));
    for line in snap.mem.render_lines(lang) {
        rows.push(Row::Mem(truncate_board_line(&line)));
    }
    if snap.settings.show_battery {
        rows.push(Row::Sep);
        rows.push(Row::Text(tr(lang, Msg::BatterySection).to_string()));
        for line in snap.batt.render_lines(lang) {
            rows.push(Row::Mem(truncate_board_line(&line)));
        }
    }
    if snap.settings.show_storage {
        rows.push(Row::Sep);
        rows.push(Row::Text(tr(lang, Msg::StorageSection).to_string()));
        for line in snap.storage.render_lines(lang) {
            rows.push(Row::Mem(truncate_board_line(&line)));
        }
    }
    rows.push(Row::Sep);
    rows.push(Row::Settings(tr(lang, Msg::Settings)));
    rows.push(Row::Action {
        text: tr(lang, Msg::OpenActivity).to_string(),
        action: RowAction::OpenActivity,
    });
    rows.push(Row::Action {
        // 版本号由 ACTION_TABS[1] 动态定位到面板右缘附近，便于一眼确认当前运行版本
        text: format!(
            "{}\tv{}",
            tr(lang, Msg::QuitSelf),
            env!("CARGO_PKG_VERSION")
        ),
        action: RowAction::QuitSelf,
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::meminfo::MemInfo;
    use crate::sampler::{AppStat, RotationView, SuspectApp, SuspectReason};

    fn mem_info(gb: f64) -> MemInfo {
        MemInfo {
            pressure_free: 0,
            pressure_state: 0,
            physical_gb: gb,
            used_gb: gb,
            cached_gb: gb,
            swap_used_gb: gb,
            app_gb: gb,
            wired_gb: gb,
            compressed_gb: gb,
        }
    }

    fn test_app(name: &str, cpu: f64, net_rate: f64) -> AppStat {
        AppStat {
            name: name.to_string(),
            display_name: name.to_string(),
            icon_path: String::new(),
            cpu,
            mem_kb: 1024 * 1024,
            count: 3,
            main_pid: 0,
            tops: Vec::new(),
            io_rate: 0.0,
            net_rate,
            pageins_delta: 0,
            csw_delta: 0,
            threadnum_delta: 0,
            numrunning: 0,
            throttled_procs: 0,
        }
    }

    fn test_snap(settings: Settings, apps: Vec<AppStat>) -> Snapshot {
        Snapshot {
            apps,
            system: None,
            peak: None,
            total_procs: 0,
            has_cpu: true,
            mem: mem_info(0.0),
            batt: Default::default(),
            storage: Default::default(),
            sys_cpu: 12.0,
            rotation: RotationView {
                current: None,
                candidates: Vec::new(),
                font_size: crate::menu::FONT_SIZE,
            },
            system_procs: Vec::new(),
            system_proc_count: 0,
            suspects: Vec::new(),
            verdict_override: None,
            settings,
        }
    }

    fn settings_with_hidden(hidden: &[SortKey]) -> Settings {
        let mut settings = config::settings();
        settings.hidden_columns = 0;
        for &key in hidden {
            let bit = layout::ALL_DATA_COLUMNS
                .iter()
                .position(|&k| k == key)
                .unwrap();
            settings.hidden_columns |= 1u8 << bit;
        }
        settings
    }

    fn first_row(rows: &[Row], pred: impl Fn(&Row) -> bool) -> &str {
        match rows.iter().find(|r| pred(r)) {
            Some(
                Row::Header(t) | Row::App { text: t, .. } | Row::Totals(t) | Row::SystemSummary(t),
            ) => t,
            _ => panic!("expected row not found"),
        }
    }

    fn summary_rows(rows: &[Row]) -> Vec<&str> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Totals(t) | Row::SystemSummary(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn render_rows_full_columns_align_header_and_data() {
        let _g = crate::layout::test_layout_lock();
        let settings = settings_with_hidden(&[]);
        layout::sync_table_tabs(&config::hidden_column_keys(settings));
        let snap = test_snap(settings, vec![test_app("Chrome", 25.0, 2048.0)]);
        let rows = render_rows(&snap);
        let header = first_row(&rows, |r| matches!(r, Row::Header(_)));
        let app = first_row(&rows, |r| matches!(r, Row::App { .. }));
        let labels = header_labels(snap.settings.lang);

        assert_eq!(labels.len(), 1 + layout::ALL_DATA_COLUMNS.len());
        assert_eq!(labels.len(), layout::columns().len());
        assert_eq!(header.matches('\t').count() + 1, labels.len());
        // 表头 App 一列对应数据行 bar + name 两段，故数据行比表头多一段
        assert_eq!(
            app.matches('\t').count() + 1,
            header.matches('\t').count() + 2
        );
        assert_eq!(
            app.matches('\t').count() + 1,
            2 + layout::ALL_DATA_COLUMNS.len()
        );
        let app_cells: Vec<&str> = app.split('\t').collect();
        assert_eq!(&app_cells[2..], &["25.0%", "1.00G", "3p", "2K", "-"]);
        for text in summary_rows(&rows) {
            assert_eq!(text.matches('\t').count() + 1, app_cells.len());
        }
    }

    #[test]
    fn render_rows_hidden_columns_keep_header_and_data_aligned() {
        let _g = crate::layout::test_layout_lock();
        let hidden = [SortKey::Cpu, SortKey::Net];
        let settings = settings_with_hidden(&hidden);
        layout::sync_table_tabs(&config::hidden_column_keys(settings));
        let snap = test_snap(settings, vec![test_app("Chrome", 25.0, 2048.0)]);
        let rows = render_rows(&snap);
        let header = first_row(&rows, |r| matches!(r, Row::Header(_)));
        let app = first_row(&rows, |r| matches!(r, Row::App { .. }));
        let header_cells: Vec<&str> = header.split('\t').collect();
        let app_cells: Vec<&str> = app.split('\t').collect();

        assert_eq!(header_cells.len(), 1 + 3);
        assert_eq!(app_cells.len(), 2 + 3);
        assert_eq!(header_labels(snap.settings.lang).len(), header_cells.len());
        assert_eq!(app_cells.len(), header_cells.len() + 1);
        assert!(!header_cells.iter().any(|c| c.contains("CPU")));
        assert!(!header_cells
            .iter()
            .any(|c| c.contains("Net") || c.contains("网络")));
        // 剩余可见列顺序为 Mem / Count / Disk
        assert_eq!(&app_cells[2..], &["1.00G", "3p", "-"]);
        for text in summary_rows(&rows) {
            assert_eq!(text.matches('\t').count() + 1, app_cells.len());
        }
    }

    #[test]
    fn render_rows_totals_match_visible_columns() {
        let _g = crate::layout::test_layout_lock();
        let settings = settings_with_hidden(&[]);
        layout::sync_table_tabs(&config::hidden_column_keys(settings));
        let snap = test_snap(settings, vec![test_app("Chrome", 25.0, 2048.0)]);
        let rows = render_rows(&snap);
        let totals = summary_rows(&rows);
        assert_eq!(totals.len(), 3);
        let data: Vec<Vec<&str>> = totals
            .iter()
            .map(|t| t.split('\t').skip(2).collect())
            .collect();
        assert_eq!(data[0], vec!["25.0%", "1.00G", "3p", "2K", "-"]);
        assert_eq!(data[1], vec!["0.0%", "0K", "0p", "-", "-"]);
        assert_eq!(data[2], vec!["12.0%", "1.00G", "3p", "2K", "-"]);
    }

    // 看板行按实际段数计算各段允许的栏宽：非末段取相邻 board_tabs 差值，末段到 data_end()
    fn board_col_widths(segs: usize) -> Vec<f64> {
        let tabs = layout::board_tabs();
        let data_end = layout::data_end();
        (0..segs)
            .map(|i| {
                if i + 1 < segs {
                    tabs[i + 1] - tabs[i]
                } else {
                    data_end - tabs[tabs.len() - 1]
                }
            })
            .collect()
    }

    #[test]
    fn render_rows_board_lines_fit_dynamic_board_tabs() {
        let _g = crate::layout::test_layout_lock();
        let combos: [(Lang, &[SortKey]); 3] = [
            (
                Lang::En,
                &[SortKey::Cpu, SortKey::Mem, SortKey::Net, SortKey::Disk],
            ),
            (Lang::Zh, &[SortKey::Cpu, SortKey::Net]),
            (Lang::En, &[]),
        ];
        for (lang, hidden) in combos {
            let mut settings = settings_with_hidden(hidden);
            settings.lang = lang;
            settings.show_battery = false;
            settings.show_storage = false;
            settings.show_lag_analysis = true;
            let mut snap = test_snap(settings, Vec::new());
            // 超长数值 + 中英混合标签，确保各栏都能触发截断
            snap.mem = mem_info(1e12);
            let rows = render_rows(&snap);
            let board: Vec<&str> = rows
                .iter()
                .filter_map(|r| match r {
                    Row::Mem(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(board.len(), 4);
            let mut truncated = false;
            for line in board {
                let segs: Vec<&str> = line.split('\t').collect();
                assert!((2..=3).contains(&segs.len()), "栏结构应保持不变：{line}");
                let widths = board_col_widths(segs.len());
                for (i, seg) in segs.iter().enumerate() {
                    let w = crate::objc::menu_text_width(seg, crate::menu::FONT_SIZE);
                    assert!(
                        w <= widths[i] - 4.0,
                        "lang={lang:?} hidden={hidden:?} col={i} width={w} budget={} seg={seg}",
                        widths[i]
                    );
                    truncated |= seg.ends_with('…');
                }
            }
            assert!(truncated, "应至少有一栏被截断：lang={lang:?}");
        }
    }

    // 紧界校验：正文实测宽度不超预算，再多放一个源串字符加省略号必然超预算；
    // 用真实 AppKit 宽度判定，可检出按字符数/显示宽度截断导致的欠填或溢出
    fn assert_tight_truncation(src: &str, text: &str, max_width: f64) {
        let font = crate::menu::FONT_SIZE;
        assert!(
            crate::objc::menu_text_width(text, font) <= max_width,
            "正文超出预算：{text}"
        );
        assert!(text.ends_with('…'), "长文本应已被截断：{text}");
        let prefix = text.strip_suffix('…').unwrap();
        assert!(src.starts_with(prefix), "截断结果与源串不一致：{text}");
        let next = src[prefix.len()..].chars().next().unwrap();
        assert!(
            crate::objc::menu_text_width(&format!("{prefix}{next}…"), font) > max_width,
            "截断未用满预算：{text}"
        );
    }

    fn assert_tight_verdict(src: &str, verdict: &str, budget: f64) {
        let font = crate::menu::FONT_SIZE;
        let mark = "  ⓘ";
        let body_budget = budget - crate::objc::menu_text_width(mark, font) - 8.0;
        assert!(verdict.ends_with(mark), "结论不应丢失提示标记：{verdict}");
        assert!(
            crate::objc::menu_text_width(verdict, font) <= budget,
            "卡顿结论超出 data_end：{verdict}"
        );
        assert_tight_truncation(src, verdict.strip_suffix(mark).unwrap(), body_budget);
    }

    #[test]
    fn render_rows_full_columns_verdict_uses_data_end_budget() {
        let _g = crate::layout::test_layout_lock();
        let mut settings = settings_with_hidden(&[]);
        settings.lang = Lang::En;
        settings.show_lag_analysis = true;
        let mut snap = test_snap(settings, vec![test_app("Chrome", 25.0, 2048.0)]);
        let suspect = SuspectApp {
            name: "VeryLongProcessNameForVerdictBudget".to_string(),
            display: "VeryLongProcessNameForVerdictBudget".to_string(),
            reasons: vec![
                (SuspectReason::SustainedCpu, "150".to_string()),
                (SuspectReason::PageThrash, "80".to_string()),
                (SuspectReason::DiskIo, "300".to_string()),
            ],
        };
        snap.suspects.push(suspect);
        let rows = render_rows(&snap);
        let verdict = rows
            .iter()
            .find_map(|r| match r {
                Row::LagVerdict {
                    hidden: false,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        let budget = layout::data_end();
        assert_eq!(budget, layout::HEADER_WIDTH - layout::HEADER_RIGHT_PAD);
        let (reason, _) = suspect_texts(&snap.suspects[0], snap.settings.lang);
        let advice = verdict_advice(SuspectReason::SustainedCpu, snap.settings.lang);
        let src = format!(
            "{} — {} · {}",
            truncate(&snap.suspects[0].display, 40),
            reason,
            advice
        );
        assert_tight_verdict(&src, verdict, budget);

        // 隐藏列后，最终截断预算同样随 data_end() 收缩
        let hidden = [SortKey::Cpu, SortKey::Mem, SortKey::Count, SortKey::Net];
        let mut narrow = settings_with_hidden(&hidden);
        narrow.lang = Lang::En;
        narrow.show_lag_analysis = true;
        let override_src =
            "An extremely long verdict sentence that must be truncated to the narrow panel";
        let mut snap = test_snap(narrow, Vec::new());
        snap.verdict_override = Some((override_src.to_string(), String::new()));
        let narrow_rows = render_rows(&snap);
        let narrow_verdict = narrow_rows
            .iter()
            .find_map(|r| match r {
                Row::LagVerdict {
                    hidden: false,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert_tight_truncation(override_src, narrow_verdict, layout::data_end() - 8.0);

        // 中英混合长名同样按真实 AppKit 宽度截断，不能退化成按字符数/显示宽度截断
        let mut mixed_settings = settings_with_hidden(&hidden);
        mixed_settings.lang = Lang::En;
        mixed_settings.show_lag_analysis = true;
        let mut mixed_snap = test_snap(mixed_settings, Vec::new());
        let display = "超长中文应用名VeryLongEnglishSuffixForMixedScriptVerdictBudget";
        mixed_snap.suspects.push(SuspectApp {
            name: display.to_string(),
            display: display.to_string(),
            reasons: vec![
                (SuspectReason::SustainedCpu, "150".to_string()),
                (SuspectReason::PageThrash, "80".to_string()),
                (SuspectReason::DiskIo, "300".to_string()),
            ],
        });
        let (reason, _) = suspect_texts(&mixed_snap.suspects[0], Lang::En);
        let advice = verdict_advice(SuspectReason::SustainedCpu, Lang::En);
        let mixed_src = format!("{} — {} · {}", truncate(display, 40), reason, advice);
        let mixed_rows = render_rows(&mixed_snap);
        let mixed_verdict = mixed_rows
            .iter()
            .find_map(|r| match r {
                Row::LagVerdict {
                    hidden: false,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(
            mixed_verdict.starts_with("超长中文应用名"),
            "中英混合名应保留中文前缀：{mixed_verdict}"
        );
        assert_tight_verdict(&mixed_src, mixed_verdict, layout::data_end());
        layout::sync_table_tabs(&[]);
    }

    // 窄面板下嫌疑人槽位按真实 AppKit 宽度截断，并保住尾部 ⓘ 标记
    #[test]
    fn render_rows_suspect_slots_fit_narrow_panel_and_keep_mark() {
        let _g = crate::layout::test_layout_lock();
        let hidden = [SortKey::Cpu, SortKey::Mem, SortKey::Count, SortKey::Net];
        let mut settings = settings_with_hidden(&hidden);
        settings.lang = Lang::En;
        settings.show_lag_analysis = true;
        layout::sync_table_tabs(&config::hidden_column_keys(settings));
        assert_eq!(layout::data_end(), 358.4);

        let cases = [
            (
                "ExtremelyLongBackgroundProcessNameForNarrowPanel",
                vec![
                    (SuspectReason::SustainedCpu, "150".to_string()),
                    (SuspectReason::PageThrash, "80".to_string()),
                    (SuspectReason::DiskIo, "300".to_string()),
                ],
            ),
            (
                "一个非常非常长的中文应用显示名称用于窄面板宽度约束测试",
                vec![
                    (SuspectReason::SustainedCpu, "150".to_string()),
                    (SuspectReason::PageThrash, "80".to_string()),
                    (SuspectReason::DiskIo, "300".to_string()),
                ],
            ),
        ];
        for (display, reasons) in cases {
            let mut snap = test_snap(settings, Vec::new());
            snap.suspects.push(SuspectApp {
                name: display.to_string(),
                display: display.to_string(),
                reasons,
            });
            let rows = render_rows(&snap);
            let slot = rows
                .iter()
                .find_map(|r| match r {
                    Row::SuspectSlot { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .unwrap();
            assert!(slot.ends_with("  ⓘ"), "槽位丢失提示标记：{slot}");
            assert!(
                crate::objc::menu_text_width(slot, crate::menu::FONT_SIZE) <= layout::data_end(),
                "槽位超出 data_end：{slot}"
            );
        }

        // Msg::SuspectNone 占位槽也走同一宽度预算
        let snap = test_snap(settings, Vec::new());
        let rows = render_rows(&snap);
        let slot = rows
            .iter()
            .find_map(|r| match r {
                Row::SuspectSlot { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(
            crate::objc::menu_text_width(slot, crate::menu::FONT_SIZE) <= layout::data_end() - 8.0,
            "占位槽超出预算：{slot}"
        );
        layout::sync_table_tabs(&[]);
    }

    // 窄面板下自动生成结论（非 verdict_override）保留 ⓘ 且不超 data_end()
    #[test]
    fn render_rows_narrow_auto_verdict_keeps_mark() {
        let _g = crate::layout::test_layout_lock();
        let hidden = [SortKey::Cpu, SortKey::Mem, SortKey::Count, SortKey::Net];
        let mut settings = settings_with_hidden(&hidden);
        settings.lang = Lang::En;
        settings.show_lag_analysis = true;
        layout::sync_table_tabs(&config::hidden_column_keys(settings));
        assert_eq!(layout::data_end(), 358.4);

        let mut snap = test_snap(settings, Vec::new());
        snap.suspects.push(SuspectApp {
            name: "ExtremelyLongBackgroundProcessNameForNarrowPanel".to_string(),
            display: "ExtremelyLongBackgroundProcessNameForNarrowPanel".to_string(),
            reasons: vec![
                (SuspectReason::SustainedCpu, "150".to_string()),
                (SuspectReason::PageThrash, "80".to_string()),
                (SuspectReason::DiskIo, "300".to_string()),
            ],
        });
        let rows = render_rows(&snap);
        let verdict = rows
            .iter()
            .find_map(|r| match r {
                Row::LagVerdict {
                    hidden: false,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(verdict.ends_with("  ⓘ"), "自动结论丢失提示标记：{verdict}");
        assert!(
            crate::objc::menu_text_width(verdict, crate::menu::FONT_SIZE) <= layout::data_end(),
            "自动结论超出 data_end：{verdict}"
        );
        layout::sync_table_tabs(&[]);
    }
}
