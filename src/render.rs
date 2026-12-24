// 菜单行渲染：由 sampler.rs 迁出，负责把 Snapshot 格式化为菜单行模型。

use crate::config;
use crate::i18n::{tr, Lang, Msg};
use crate::layout;
use crate::sampler::{Row, RowAction, Snapshot, SuspectApp, SuspectReason};

const NAME_W: usize = 21; // 名称列（193pt）扣除图标与间距（24pt）后的显示宽度

// 表头各列的显示文本（供自定义 view 的独立 label 更新，与数据列像素对齐）
// 排序列在文案后加空格 + 方向箭头（macOS Finder 风格），不贴着文字
pub fn header_labels(lang: Lang) -> Vec<String> {
    let pref = config::sort_pref();
    layout::COLUMNS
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

// 生成菜单行模型：行数恒定（表头/应用段固定 APP_ROWS 行/看板无效也占位），
// 菜单 build/update 据此按固定下标更新，不依赖字符串匹配。
pub fn render_rows(snap: &Snapshot) -> Vec<Row> {
    let lang = snap.settings.lang;
    let mut rows = Vec::new();
    rows.push(Row::Header(header_labels(lang).join("\t")));
    rows.push(Row::Sep);

    let scale = snap.apps.iter().map(|a| a.cpu).fold(25.0, f64::max);
    for i in 0..layout::APP_ROWS {
        match snap.apps.get(i) {
            Some(a) => {
                // 实时速率（B/s），无流量显示 "-"
                let net = rate_cell(a.net_rate());
                let disk = rate_cell(a.disk_rate());
                let text = format!(
                    "{}\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
                    mini_bar(a.cpu / scale),
                    truncate(a.display_or_name(), NAME_W),
                    a.cpu,
                    human_mem(a.mem_kb),
                    a.count,
                    net,
                    disk,
                );
                rows.push(Row::App { idx: i, text });
            }
            None => rows.push(Row::Text(String::new())), // 空占位行，保持行数恒定
        }
    }

    let ucpu: f64 = snap.apps.iter().map(|a| a.cpu).sum();
    let umem: u64 = snap.apps.iter().map(|a| a.mem_kb).sum();
    let ucount: usize = snap.apps.iter().map(|a| a.count).sum();
    let unet: f64 = snap.apps.iter().map(|a| a.net_rate()).sum();
    let udisk: f64 = snap.apps.iter().map(|a| a.disk_rate()).sum();
    rows.push(Row::Sep);
    rows.push(Row::Totals(format!(
        "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
        tr(lang, Msg::UserAppsTotal),
        ucpu,
        human_mem(umem),
        ucount,
        rate_cell(unet),
        rate_cell(udisk)
    )));
    let (scpu, smem, scnt, snet, sdisk) = match &snap.system {
        Some(s) => (s.cpu, s.mem_kb, s.count, s.net_rate(), s.disk_rate()),
        None => (0.0, 0, 0, 0.0, 0.0),
    };
    rows.push(Row::SystemSummary(format!(
        "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
        tr(lang, Msg::SystemBackground),
        scpu,
        human_mem(smem),
        scnt,
        rate_cell(snet),
        rate_cell(sdisk)
    )));
    // 整机负载行：CPU 为 host_statistics 整机口径（0~100%，与呼吸圆点同源）；
    // 内存取整机「已使用内存」（物理口径，≤ 物理内存），不能对上方各行
    // phys_footprint 求和——各进程占用含共享/压缩/换出页，相加会超过物理内存；
    // 进程数/网络/磁盘仍是上方所有行的合计（网络/磁盘为实时速率之和）
    let net_sum = unet + snet;
    let disk_sum = udisk + sdisk;
    let net_cell = rate_cell(net_sum);
    let disk_cell = rate_cell(disk_sum);
    let overall_mem = if snap.mem.used_gb > 0.0 {
        format!("{:.2}G", snap.mem.used_gb)
    } else {
        human_mem(umem + smem)
    };
    rows.push(Row::Totals(format!(
        "\t{}\t{:.1}%\t{}\t{}p\t{}\t{}",
        tr(lang, Msg::TotalLoad),
        snap.sys_cpu,
        overall_mem,
        ucount + scnt,
        net_cell,
        disk_cell
    )));
    // 卡顿分析小节：标题 + 2 个固定槽位，多余槽位用 setHidden 隐藏（行数与下标不变）
    rows.push(Row::Sep);
    rows.push(Row::LagHeading(tr(lang, Msg::SuspectHeading).to_string()));
    for slot in 0..2 {
        let (hidden, text, tooltip) = match snap.suspects.get(slot) {
            Some(s) => {
                let (reason, tooltip) = suspect_texts(s, lang);
                (
                    false,
                    format!("{} — {}  ⓘ", truncate(&s.display, 40), reason),
                    tooltip,
                )
            }
            None if slot == 0 => (false, tr(lang, Msg::SuspectNone).to_string(), String::new()),
            None => (true, String::new(), String::new()),
        };
        rows.push(Row::SuspectSlot {
            hidden: hidden || !snap.settings.show_lag_analysis,
            text,
            tooltip,
        });
    }
    rows.push(Row::Sep);
    // 内存详情看板（对应活动监视器内存面板）
    rows.push(Row::Text(tr(lang, Msg::MemorySection).to_string()));
    for line in snap.mem.render_lines(lang) {
        rows.push(Row::Mem(line));
    }
    if snap.settings.show_battery {
        rows.push(Row::Sep);
        rows.push(Row::Text(tr(lang, Msg::BatterySection).to_string()));
        for line in snap.batt.render_lines(lang) {
            rows.push(Row::Mem(line));
        }
    }
    if snap.settings.show_storage {
        rows.push(Row::Sep);
        rows.push(Row::Text(tr(lang, Msg::StorageSection).to_string()));
        for line in snap.storage.render_lines(lang) {
            rows.push(Row::Mem(line));
        }
    }
    rows.push(Row::Sep);
    rows.push(Row::Settings(tr(lang, Msg::Settings)));
    rows.push(Row::Action {
        text: tr(lang, Msg::OpenActivity).to_string(),
        action: RowAction::OpenActivity,
    });
    rows.push(Row::Action {
        // 版本号由 ACTION_TABS[1] 的左对齐 tab 定位到 610pt，便于一眼确认当前运行版本
        text: format!(
            "{}\tv{}",
            tr(lang, Msg::QuitSelf),
            env!("CARGO_PKG_VERSION")
        ),
        action: RowAction::QuitSelf,
    });
    rows
}
