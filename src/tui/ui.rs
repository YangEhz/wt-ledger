// INPUT: TUI 状态机 App 的当前状态与终端绘制帧 Frame。
// OUTPUT: Tokyo Night 风格圆角卡片 Ratatui 界面渲染，并精确回填可点击区域 ClickRegions。
// POS: TUI 视图渲染层，纯展示无副作用，对齐 Web 原型的排版、分组、胶囊标签与键帽底栏。

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::git::resolve_worktree_abs;
use crate::model::Status;
use crate::tui::app::{
    App, AuditKind, AuditRow, BranchRow, CardAction, ClickRegions, Focus, Modal, RepoCard, Tab,
    ToastLevel,
};
use crate::update::UpdateNotice;

// Tokyo Night palette aligned with src/web/index.html
const BG_BASE: Color = Color::Rgb(20, 22, 31); // #14161f
const BG_PANEL: Color = Color::Rgb(26, 29, 42); // #1a1d2a
const BG_CARD: Color = Color::Rgb(20, 22, 31); // #14161f
const BG_SELECTED: Color = Color::Rgb(40, 48, 77); // #28304d
const BG_KEYCAP: Color = Color::Rgb(41, 46, 66); // #292e42
const BORDER_DIM: Color = Color::Rgb(51, 57, 82); // #333952
const BORDER_CARD: Color = Color::Rgb(40, 46, 69); // #282e45
const BORDER_FOCUS: Color = Color::Rgb(122, 162, 247); // #7aa2f7
const BORDER_DASH: Color = Color::Rgb(43, 48, 71); // #2b3047
const FG_PRIMARY: Color = Color::Rgb(192, 202, 245); // #c0caf5
const FG_SUMMARY: Color = Color::Rgb(169, 177, 214); // #a9b1d6
const FG_MUTED: Color = Color::Rgb(108, 118, 153); // #6c7699
const COLOR_CYAN: Color = Color::Rgb(125, 207, 255); // #7dcfff
const COLOR_NOTES: Color = Color::Rgb(115, 218, 202); // #73daca
const COLOR_GREEN: Color = Color::Rgb(158, 206, 106); // #9ece6a
const COLOR_YELLOW: Color = Color::Rgb(224, 175, 104); // #e0af68
const COLOR_RED: Color = Color::Rgb(247, 118, 142); // #f7768e
const COLOR_PURPLE: Color = Color::Rgb(187, 154, 247); // #bb9af7
const COLOR_PICK: Color = Color::Rgb(42, 195, 222); // #2ac3de

// Pill badge dark backgrounds
const BG_BADGE_READY: Color = Color::Rgb(34, 56, 41); // #223829
const BG_BADGE_ACTIVE: Color = Color::Rgb(35, 45, 71); // #232d47
const BG_BADGE_MERGED: Color = Color::Rgb(45, 38, 64); // #2d2640
const BG_BADGE_ARCHIVED: Color = Color::Rgb(42, 44, 56); // #2a2c38
const BG_BADGE_DIRTY: Color = Color::Rgb(63, 49, 29); // #3f311d
const BG_BADGE_DANGER: Color = Color::Rgb(66, 33, 43); // #42212b
const BG_BADGE_RELEASE: Color = Color::Rgb(59, 35, 56); // #3b2338
const BG_BADGE_PICK: Color = Color::Rgb(30, 59, 58); // #1e3b3a
const BG_BADGE_MAIN: Color = Color::Rgb(38, 43, 64); // #262b40
const BG_BTN_DANGER: Color = Color::Rgb(59, 32, 41); // #3b2029

enum ListSlot {
    GroupHeader(String),
    BranchItem(usize),
}

/// Render the full TUI dashboard and update `app.click_regions` for mouse hit-testing.
pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_BASE)), area);

    app.click_regions = ClickRegions::default();
    if area.width < 12 || area.height < 8 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .spacing(1)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(4),
        ])
        .split(area);

    render_header(frame, app, chunks[0]);
    render_body(frame, app, chunks[1]);
    render_footer(frame, app, chunks[2]);

    if let Some(modal) = app.modal.clone() {
        render_modal(frame, &modal, area);
    }
}

fn render_header(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let block = rounded_panel_block(BORDER_DIM, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height == 0 {
        return;
    }

    let compact_tabs = inner.width < 96;
    let tabs_meta = if compact_tabs {
        [
            (
                Tab::Active,
                format!(" [1] 活跃({}) ", app.active_rows.len()),
            ),
            (Tab::Audit, format!(" [2] 巡检({}) ", app.audit_rows.len())),
            (Tab::Done, format!(" [3] 归档({}) ", app.done_rows.len())),
        ]
    } else {
        [
            (
                Tab::Active,
                format!(" [1] 活跃 / 待发版 ({}) ", app.active_rows.len()),
            ),
            (Tab::Audit, format!(" [2] 巡检 ({}) ", app.audit_rows.len())),
            (
                Tab::Done,
                format!(" [3] 已发版 / 归档 ({}) ", app.done_rows.len()),
            ),
        ]
    };

    let brand = format!(" wtl v{} ", env!("CARGO_PKG_VERSION"));
    let mut x = inner.x;
    let right_end = inner.x.saturating_add(inner.width);

    let brand_w = (display_width(&brand) as u16).min(inner.width);
    frame.render_widget(
        Paragraph::new(Span::styled(
            brand,
            Style::default()
                .fg(COLOR_CYAN)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(x, inner.y, brand_w, 1),
    );
    x = x.saturating_add(brand_w).saturating_add(1);

    for (tab, label) in tabs_meta {
        let w = display_width(&label) as u16;
        if x.saturating_add(w) > right_end {
            break;
        }
        let rect = Rect::new(x, inner.y, w, 1);
        let style = if app.tab == tab {
            Style::default()
                .fg(BG_BASE)
                .bg(BORDER_FOCUS)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(FG_MUTED).bg(BG_PANEL)
        };
        frame.render_widget(Paragraph::new(Span::styled(label, style)), rect);
        app.click_regions.tabs.push((rect, tab));
        x = x.saturating_add(w).saturating_add(1);
    }

    let avail_right = right_end.saturating_sub(x) as usize;
    if avail_right < 4 {
        return;
    }

    let machines_str = collect_header_machines(app);
    let synced_text = format!("{machines_str} · synced ");
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut right_w = 0usize;

    if !app.picked.is_empty() {
        let pick_label = format!(" 已勾选发版 {} 项 ", app.picked.len());
        let pw = display_width(&pick_label);
        if pw < avail_right {
            right_spans.push(pill_span(pick_label, COLOR_PICK, BG_BADGE_PICK));
            right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
            right_w += pw + 1;
        }
    }

    let rem_for_update = avail_right.saturating_sub(right_w);
    match &app.update_notice {
        UpdateNotice::Installed(ver) => {
            let full = format!(" ✓ Update installed ({ver}) · Restart to update ");
            let compact = format!(" ✓ {ver} · Restart ");
            let chosen = if display_width(&full) <= rem_for_update {
                Some(full)
            } else if display_width(&compact) <= rem_for_update {
                Some(compact)
            } else {
                None
            };
            if let Some(label) = chosen {
                let uw = display_width(&label);
                right_spans.push(pill_span(label, COLOR_GREEN, BG_BADGE_READY));
                right_w += uw;
                if right_w < avail_right {
                    right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
                    right_w += 1;
                }
            }
        }
        UpdateNotice::Available(ver) => {
            let label = format!(" ↑ {ver} · wtl update ");
            let uw = display_width(&label);
            if uw <= rem_for_update {
                right_spans.push(pill_span(label, COLOR_YELLOW, BG_BADGE_DIRTY));
                right_w += uw;
                if right_w < avail_right {
                    right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
                    right_w += 1;
                }
            }
        }
        UpdateNotice::None => {}
    }

    let rem = avail_right.saturating_sub(right_w);
    if rem >= 4 {
        let synced_fit = truncate_to_width(&synced_text, rem);
        right_w += display_width(&synced_fit);
        right_spans.push(Span::styled(
            synced_fit,
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        ));
    }

    if right_w > 0 {
        let rw = (right_w as u16).min(right_end.saturating_sub(x));
        let rect = Rect::new(right_end.saturating_sub(rw), inner.y, rw, 1);
        frame.render_widget(Paragraph::new(Line::from(right_spans)), rect);
    }
}

fn collect_header_machines(app: &App) -> String {
    if app.audit_summary.is_empty() {
        app.current_machine.clone()
    } else {
        app.audit_summary
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn render_body(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .spacing(1)
        .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
        .split(area);

    app.click_regions.left_panel = cols[0];
    app.click_regions.right_panel = cols[1];

    match app.tab {
        Tab::Active | Tab::Done => {
            render_branch_list(frame, app, cols[0]);
            render_branch_detail(frame, app, cols[1]);
        }
        Tab::Audit => {
            render_audit_list(frame, app, cols[0]);
            render_audit_detail(frame, app, cols[1]);
        }
    }
}

fn render_left_title_bar(frame: &mut Frame<'_>, app: &App, title: &str, area: Rect) {
    if area.height == 0 || area.width < 6 {
        return;
    }
    let width = area.width as usize;
    let left_label = format!(" {title}");
    let left_w = display_width(&left_label);

    let active_search = app.searching || !app.search_query.is_empty();
    let max_search_w = width.saturating_sub(left_w + 2);
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut right_w = 0usize;

    if max_search_w >= 8 {
        if active_search {
            let cursor = if app.searching { "█" } else { "" };
            let inner_limit = max_search_w.saturating_sub(6); // "▏ / " + " ▕"
            let q_disp = truncate_to_width(&app.search_query, inner_limit);
            let content = format!("{q_disp}{cursor}");
            let border_fg = COLOR_CYAN;
            right_spans.push(Span::styled(
                "▏",
                Style::default().fg(border_fg).bg(BG_BASE),
            ));
            right_spans.push(Span::styled(
                " / ",
                Style::default()
                    .fg(COLOR_CYAN)
                    .bg(BG_BASE)
                    .add_modifier(Modifier::BOLD),
            ));
            right_spans.push(Span::styled(
                content,
                Style::default()
                    .fg(FG_PRIMARY)
                    .bg(BG_BASE)
                    .add_modifier(Modifier::BOLD),
            ));
            right_spans.push(Span::styled(" ", Style::default().bg(BG_BASE)));
            right_spans.push(Span::styled(
                "▕",
                Style::default().fg(border_fg).bg(BG_BASE),
            ));
            right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
        } else {
            let placeholder = truncate_to_width(
                " / 搜索分支、备注或摘要... ",
                max_search_w.saturating_sub(1),
            );
            right_spans.push(Span::styled(
                placeholder,
                Style::default().fg(FG_MUTED).bg(BG_BASE),
            ));
            right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
        }
        right_w = spans_width(&right_spans);
    }

    let left_fit = truncate_to_width(&left_label, width.saturating_sub(right_w + 1));
    let left_fit_w = display_width(&left_fit);
    let pad = width.saturating_sub(left_fit_w + right_w);

    let mut spans = vec![
        Span::styled(
            left_fit,
            Style::default()
                .fg(COLOR_CYAN)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(pad), Style::default().bg(BG_PANEL)),
    ];
    spans.extend(right_spans);

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_divider(frame: &mut Frame<'_>, area: Rect, color: Color, bg: Color) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let line = "─".repeat(area.width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(line, Style::default().fg(color).bg(bg))),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

fn render_branch_list(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Left;
    let border_color = if focused { BORDER_FOCUS } else { BORDER_DIM };
    let block = rounded_panel_block(border_color, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width < 6 {
        return;
    }

    let title = format!("需求分支 ({})", app.current_branch_rows().len());
    render_left_title_bar(
        frame,
        app,
        &title,
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_divider(
        frame,
        Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
        BORDER_DIM,
        BG_PANEL,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y.saturating_add(2),
        inner.width,
        inner.height.saturating_sub(2),
    );

    let rows: Vec<BranchRow> = app.current_branch_rows().to_vec();
    if rows.is_empty() || list_area.height < 2 {
        frame.render_widget(
            Paragraph::new("  无匹配分支记录").style(Style::default().fg(FG_MUTED).bg(BG_PANEL)),
            list_area,
        );
        return;
    }

    let slots = build_branch_slots(&rows);
    let heights: Vec<u16> = slots
        .iter()
        .map(|s| match s {
            ListSlot::GroupHeader(_) => 1,
            ListSlot::BranchItem(_) => 4,
        })
        .collect();

    let selected_slot = slots
        .iter()
        .position(|s| matches!(s, ListSlot::BranchItem(i) if *i == app.left_selected))
        .unwrap_or(0);
    let target_top =
        if selected_slot > 0 && matches!(slots[selected_slot - 1], ListSlot::GroupHeader(_)) {
            selected_slot - 1
        } else {
            selected_slot
        };

    app.left_scroll = adjust_variable_scroll(
        app.left_scroll,
        target_top,
        selected_slot,
        &heights,
        list_area.height,
    );

    let mut y = list_area.y;
    let bottom = list_area.y.saturating_add(list_area.height);

    for slot in &slots[app.left_scroll..] {
        match slot {
            ListSlot::GroupHeader(label) => {
                if y >= bottom {
                    break;
                }
                render_group_header(frame, label, Rect::new(list_area.x, y, list_area.width, 1));
                y = y.saturating_add(1);
            }
            ListSlot::BranchItem(idx) => {
                let avail = bottom.saturating_sub(y);
                if avail < 2 {
                    break;
                }
                let item_h = avail.min(4);
                let rect = Rect::new(list_area.x, y, list_area.width, item_h);
                let row = &rows[*idx];
                let selected = *idx == app.left_selected;
                let picked = app.picked.contains(&row.branch);
                render_branch_item(frame, row, rect, selected, focused, picked);
                app.click_regions.left_items.push((rect, *idx));
                y = y.saturating_add(item_h);
            }
        }
    }
}

fn build_branch_slots(rows: &[BranchRow]) -> Vec<ListSlot> {
    let mut slots = Vec::with_capacity(rows.len() + 4);
    let mut last_group: Option<&str> = None;

    for (idx, row) in rows.iter().enumerate() {
        let grp = row.section_title.as_str();
        if last_group != Some(grp) {
            slots.push(ListSlot::GroupHeader(grp.to_string()));
            last_group = Some(grp);
        }
        slots.push(ListSlot::BranchItem(idx));
    }
    slots
}

fn render_group_header(frame: &mut Frame<'_>, label: &str, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let prefix = format!(" {label} ");
    let prefix_fit = truncate_to_width(&prefix, area.width as usize);
    let used = display_width(&prefix_fit);
    let dash_len = (area.width as usize).saturating_sub(used + 1);
    let dashes = "┄".repeat(dash_len);

    let line = Line::from(vec![
        Span::styled(
            prefix_fit,
            Style::default()
                .fg(COLOR_PURPLE)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(dashes, Style::default().fg(BORDER_DASH).bg(BG_PANEL)),
        Span::styled(" ", Style::default().bg(BG_PANEL)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_branch_item(
    frame: &mut Frame<'_>,
    row: &BranchRow,
    rect: Rect,
    selected: bool,
    focused: bool,
    picked: bool,
) {
    let width = rect.width as usize;
    let bg = if selected { BG_SELECTED } else { BG_PANEL };

    // Right-aligned pill badges for Line 1
    let mut badges: Vec<Span<'static>> = Vec::new();
    if !row.release.is_empty() {
        badges.push(pill_span(
            format!(" {} ", row.release),
            COLOR_RED,
            BG_BADGE_RELEASE,
        ));
    }
    if row.status != Status::Active {
        if !badges.is_empty() {
            badges.push(Span::styled(" ", Style::default().bg(bg)));
        }
        badges.push(status_pill(row.status, None));
    }
    if row.dirty_total > 0 {
        if !badges.is_empty() {
            badges.push(Span::styled(" ", Style::default().bg(bg)));
        }
        badges.push(pill_span(
            format!(" {} 未提交 ", row.dirty_total),
            COLOR_YELLOW,
            BG_BADGE_DIRTY,
        ));
    }
    if !badges.is_empty() {
        badges.push(Span::styled(" ", Style::default().bg(bg)));
    }
    let badges_w = spans_width(&badges);

    // Line 1 prefix + optional pick pill + branch name
    let mut line1: Vec<Span<'static>> = Vec::new();
    if selected {
        line1.push(Span::styled("▎", Style::default().fg(BORDER_FOCUS).bg(bg)));
        line1.push(Span::styled(
            "▸ ",
            Style::default()
                .fg(if focused { BORDER_FOCUS } else { COLOR_CYAN })
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        line1.push(Span::styled("   ", Style::default().bg(bg)));
    }
    if picked {
        line1.push(pill_span(" [✓发版] ", COLOR_PICK, BG_BADGE_PICK));
        line1.push(Span::styled(" ", Style::default().bg(bg)));
    }

    let left_prefix_w = spans_width(&line1);
    let show_badges = width > left_prefix_w + badges_w + 4;
    let max_branch_w = if show_badges {
        width.saturating_sub(left_prefix_w + badges_w + 1)
    } else {
        width.saturating_sub(left_prefix_w + 1)
    };
    let branch_fit = truncate_to_width(&row.branch, max_branch_w);
    line1.push(Span::styled(
        branch_fit,
        Style::default()
            .fg(FG_PRIMARY)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));

    let cur_w = spans_width(&line1);
    if show_badges {
        let pad = width.saturating_sub(cur_w + badges_w);
        line1.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
        line1.extend(badges);
    } else {
        let pad = width.saturating_sub(cur_w);
        line1.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }

    // Line 2: indented human note (✎ <notes>) or fallback summary
    let mut line2 = item_indent_prefix(selected, bg);
    let note_trim = row.notes.trim();
    let summary_trim = row.summary.trim();
    let (note_text, note_fg) = if !note_trim.is_empty() {
        (format!("✎ {}", single_line(note_trim)), COLOR_NOTES)
    } else if !summary_trim.is_empty() && summary_trim != "-" {
        (single_line(summary_trim), FG_SUMMARY)
    } else {
        (String::new(), FG_MUTED)
    };
    if !note_text.is_empty() {
        let note_fit = truncate_to_width(&note_text, width.saturating_sub(4));
        line2.push(Span::styled(note_fit, Style::default().fg(note_fg).bg(bg)));
    }
    pad_line_to_width(&mut line2, width, bg);

    // Line 3: indented repos + machines + MR count
    let repos_str = row.repos_short.join(", ");
    let machines = &row.machines;
    let mr_count = row.mr_count;

    let mut line3 = item_indent_prefix(selected, bg);

    let mr_label = if mr_count > 0 {
        format!("  {mr_count} MR")
    } else {
        String::new()
    };
    let mr_w = display_width(&mr_label);

    let mut meta_text = repos_str;
    if !machines.is_empty() {
        meta_text.push_str(&format!("  [{}]", machines.join(", ")));
    }
    let max_meta_w = width.saturating_sub(3 + mr_w + 1);
    let meta_fit = truncate_to_width(&meta_text, max_meta_w);
    line3.push(Span::styled(meta_fit, Style::default().fg(FG_MUTED).bg(bg)));
    if !mr_label.is_empty() {
        line3.push(Span::styled(
            mr_label,
            Style::default().fg(BORDER_FOCUS).bg(bg),
        ));
    }
    pad_line_to_width(&mut line3, width, bg);

    let content_rect = Rect::new(rect.x, rect.y, rect.width, rect.height.min(3));
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(line1),
            Line::from(line2),
            Line::from(line3),
        ])
        .style(Style::default().bg(bg)),
        content_rect,
    );

    if rect.height >= 4 {
        let gap_rect = Rect::new(rect.x, rect.y.saturating_add(3), rect.width, 1);
        frame.render_widget(
            Block::default().style(Style::default().bg(BG_PANEL)),
            gap_rect,
        );
    }
}

fn item_indent_prefix(selected: bool, bg: Color) -> Vec<Span<'static>> {
    if selected {
        vec![
            Span::styled("▎", Style::default().fg(BORDER_FOCUS).bg(bg)),
            Span::styled("  ", Style::default().bg(bg)),
        ]
    } else {
        vec![Span::styled("   ", Style::default().bg(bg))]
    }
}

fn pad_line_to_width(spans: &mut Vec<Span<'static>>, width: usize, bg: Color) {
    let cur = spans_width(spans);
    if width > cur {
        spans.push(Span::styled(
            " ".repeat(width - cur),
            Style::default().bg(bg),
        ));
    }
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn render_branch_detail(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Right;
    let border_color = if focused { BORDER_FOCUS } else { BORDER_DIM };
    let block = rounded_panel_block(border_color, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width < 10 {
        return;
    }

    let Some(branch_row) = app.selected_branch_row().cloned() else {
        render_right_title_bar(
            frame,
            "详情",
            None,
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        render_divider(
            frame,
            Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
            BORDER_DIM,
            BG_PANEL,
        );
        let body = Rect::new(
            inner.x,
            inner.y.saturating_add(2),
            inner.width,
            inner.height.saturating_sub(2),
        );
        frame.render_widget(
            Paragraph::new("  请选择左侧分支").style(Style::default().fg(FG_MUTED).bg(BG_PANEL)),
            body,
        );
        return;
    };

    let right_badge = if branch_row.release.is_empty() {
        Span::styled(
            "按 v 设定目标版本 ",
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        )
    } else {
        pill_span(
            format!(" 目标版本 {} ", branch_row.release),
            COLOR_RED,
            BG_BADGE_RELEASE,
        )
    };
    render_right_title_bar(
        frame,
        &format!("详情: {}", branch_row.branch),
        Some(right_badge),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_divider(
        frame,
        Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
        BORDER_DIM,
        BG_PANEL,
    );

    let pad_x = inner.x.saturating_add(1);
    let pad_w = inner.width.saturating_sub(2);
    let content_y = inner.y.saturating_add(2);
    let content_h = inner.height.saturating_sub(2);
    if pad_w < 8 || content_h < 4 {
        return;
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7), // KV block (6 lines + 1 gap)
            Constraint::Length(2), // Yellow section title + divider
            Constraint::Min(1),    // Repo cards
        ])
        .split(Rect::new(pad_x, content_y, pad_w, content_h));

    let repos_joined = branch_row.repos_short.join(", ");
    let machines_joined = if branch_row.machines.is_empty() {
        "-".to_string()
    } else {
        branch_row.machines.join(", ")
    };
    let val_w = pad_w.saturating_sub(10) as usize;
    let notes_span = if branch_row.notes.trim().is_empty() {
        Span::styled(
            truncate_to_width("未填（按 n 添加）", val_w),
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        )
    } else {
        Span::styled(
            truncate_to_width(&single_line(branch_row.notes.trim()), val_w),
            Style::default()
                .fg(COLOR_NOTES)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )
    };
    let release_span = if branch_row.release.is_empty() {
        Span::styled(
            truncate_to_width("未定（按 v 设置）", val_w),
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        )
    } else {
        Span::styled(
            truncate_to_width(&branch_row.release, val_w),
            Style::default()
                .fg(FG_PRIMARY)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )
    };
    let dirty_breakdown: Vec<String> = branch_row
        .repos
        .iter()
        .filter_map(|card| {
            let sum: usize = card.machines.iter().map(|m| m.dirty).sum();
            (sum > 0).then(|| format!("{} {sum}", card.short_repo))
        })
        .collect();
    let dirty_span = if branch_row.dirty_total == 0 {
        Span::styled(
            truncate_to_width("工作区干净", val_w),
            Style::default().fg(COLOR_GREEN).bg(BG_PANEL),
        )
    } else {
        let text = if dirty_breakdown.is_empty() {
            format!("共 {} 个未提交文件", branch_row.dirty_total)
        } else {
            format!(
                "共 {} 个未提交文件（{}）",
                branch_row.dirty_total,
                dirty_breakdown.join("、")
            )
        };
        Span::styled(
            truncate_to_width(&text, val_w),
            Style::default()
                .fg(COLOR_YELLOW)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )
    };

    let kv_lines = vec![
        Line::from(vec![
            Span::styled(
                pad_label("备注", 10),
                Style::default().fg(FG_MUTED).bg(BG_PANEL),
            ),
            notes_span,
        ]),
        kv_line(
            "摘要",
            truncate_to_width(&single_line(&branch_row.summary), val_w),
            FG_PRIMARY,
        ),
        kv_line(
            "涉及仓",
            truncate_to_width(&repos_joined, val_w),
            FG_PRIMARY,
        ),
        kv_line(
            "所在机器",
            truncate_to_width(&machines_joined, val_w),
            FG_PRIMARY,
        ),
        Line::from(vec![
            Span::styled(
                pad_label("目标版本", 10),
                Style::default().fg(FG_MUTED).bg(BG_PANEL),
            ),
            release_span,
        ]),
        Line::from(vec![
            Span::styled(
                pad_label("未提交", 10),
                Style::default().fg(FG_MUTED).bg(BG_PANEL),
            ),
            dirty_span,
        ]),
    ];
    frame.render_widget(
        Paragraph::new(kv_lines).style(Style::default().bg(BG_PANEL)),
        sections[0],
    );

    // Section header: yellow bold title + muted right hint + divider
    let sec_title = format!("涉及仓与 Worktree ({})", branch_row.repos.len());
    let sec_hint = "点击卡片或按 l 聚焦右栏";
    let title_row = split_left_right_line(
        pad_w as usize,
        vec![Span::styled(
            sec_title,
            Style::default()
                .fg(COLOR_YELLOW)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(
            sec_hint,
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        )],
        BG_PANEL,
    );
    frame.render_widget(
        Paragraph::new(title_row),
        Rect::new(sections[1].x, sections[1].y, sections[1].width, 1),
    );
    if sections[1].height >= 2 {
        render_divider(
            frame,
            Rect::new(
                sections[1].x,
                sections[1].y.saturating_add(1),
                sections[1].width,
                1,
            ),
            BORDER_DIM,
            BG_PANEL,
        );
    }

    render_repo_cards(frame, app, &branch_row.repos, sections[2], focused);
}

fn render_right_title_bar(
    frame: &mut Frame<'_>,
    title: &str,
    badge: Option<Span<'static>>,
    area: Rect,
) {
    if area.height == 0 || area.width < 6 {
        return;
    }
    let width = area.width as usize;
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    if let Some(b) = badge {
        right_spans.push(b);
        right_spans.push(Span::styled(" ", Style::default().bg(BG_PANEL)));
    }
    let right_w = spans_width(&right_spans);
    let left_fit = truncate_to_width(&format!(" {title}"), width.saturating_sub(right_w + 1));
    let left_w = display_width(&left_fit);
    let pad = width.saturating_sub(left_w + right_w);

    let mut spans = vec![
        Span::styled(
            left_fit,
            Style::default()
                .fg(COLOR_CYAN)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(pad), Style::default().bg(BG_PANEL)),
    ];
    spans.extend(right_spans);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn repo_card_height(card: &RepoCard) -> u16 {
    let machine_lines = card.machines.len().clamp(1, 2) as u16;
    let mr_line = u16::from(!card.mr.trim().is_empty());
    // 2 borders + 1 header row + machine rows + optional MR row + 1 action button row
    2 + 1 + machine_lines + mr_line + 1
}

fn render_repo_cards(
    frame: &mut Frame<'_>,
    app: &mut App,
    cards: &[RepoCard],
    area: Rect,
    focused: bool,
) {
    if cards.is_empty() || area.height < 4 {
        return;
    }

    let heights: Vec<u16> = cards.iter().map(repo_card_height).collect();
    app.right_scroll = adjust_variable_scroll(
        app.right_scroll,
        app.right_selected,
        app.right_selected,
        &heights,
        area.height,
    );

    let mut y = area.y;
    let bottom = area.y.saturating_add(area.height);

    for (idx, card) in cards.iter().enumerate().skip(app.right_scroll) {
        let desired_h = heights[idx];
        let avail = bottom.saturating_sub(y);
        if avail < 4 {
            break;
        }
        let h = desired_h.min(avail);
        let rect = Rect::new(area.x, y, area.width, h);
        let selected = idx == app.right_selected;
        render_single_repo_card(
            frame,
            card,
            idx,
            &app.current_machine,
            rect,
            selected,
            focused,
            &mut app.click_regions.right_card_actions,
        );
        app.click_regions.right_cards.push((rect, idx));
        y = y.saturating_add(h);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_single_repo_card(
    frame: &mut Frame<'_>,
    card: &RepoCard,
    card_idx: usize,
    current_machine: &str,
    rect: Rect,
    selected: bool,
    focused: bool,
    card_actions: &mut Vec<(Rect, usize, CardAction)>,
) {
    let active_card = selected && focused;
    let border_color = if active_card {
        BORDER_FOCUS
    } else {
        BORDER_CARD
    };
    let bg = if active_card { BG_SELECTED } else { BG_CARD };
    let block = rounded_panel_block(border_color, bg);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 6 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    // Line 1: left "<short> (<full>)", right status pill
    let rel_suffix = (!card.released_in.is_empty()).then_some(card.released_in.as_str());
    let badge = status_pill(card.status, rel_suffix);
    let badge_w = display_width(badge.content.as_ref());

    let mut left_spans: Vec<Span<'static>> = vec![Span::styled(" ", Style::default().bg(bg))];
    if active_card {
        left_spans.push(Span::styled(
            "▸ ",
            Style::default()
                .fg(BORDER_FOCUS)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let max_left_w = w.saturating_sub(badge_w + 3);
    let short_fit = truncate_to_width(&card.short_repo, max_left_w);
    let short_w = display_width(&short_fit);
    left_spans.push(Span::styled(
        short_fit,
        Style::default()
            .fg(COLOR_CYAN)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    if card.short_repo != card.repo {
        let rem = max_left_w.saturating_sub(short_w);
        if rem > 4 {
            let full_fit = truncate_to_width(&format!(" ({})", card.repo), rem);
            left_spans.push(Span::styled(full_fit, Style::default().fg(FG_MUTED).bg(bg)));
        }
    }

    let right_spans = vec![badge, Span::styled(" ", Style::default().bg(bg))];
    lines.push(split_left_right_line(w, left_spans, right_spans, bg));

    // Machine lines
    if card.machines.is_empty() {
        lines.push(Line::from(Span::styled(
            " 当前无本地 worktree",
            Style::default().fg(FG_MUTED).bg(bg),
        )));
    } else {
        for m in card.machines.iter().take(2) {
            let head_str = if m.head.is_empty() { "-" } else { &m.head };
            let is_local = m.machine == current_machine;
            let mut spans = vec![
                Span::styled(" ", Style::default().bg(bg)),
                Span::styled(
                    format!("{}: ", m.machine),
                    Style::default()
                        .fg(if is_local { COLOR_CYAN } else { FG_PRIMARY })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            let dirty_text = if m.dirty > 0 {
                format!("{} 未提交", m.dirty)
            } else {
                "干净".to_string()
            };
            let suffix_w = display_width(head_str)
                + 4
                + display_width(&dirty_text)
                + if m.is_main_wt { 7 } else { 0 };
            let prefix_w = spans_width(&spans);
            let max_wt_w = w.saturating_sub(prefix_w + suffix_w + 1);
            spans.push(Span::styled(
                truncate_to_width(&m.worktree, max_wt_w),
                Style::default().fg(FG_MUTED).bg(bg),
            ));
            spans.push(Span::styled(
                format!(" ({head_str}, "),
                Style::default().fg(FG_MUTED).bg(bg),
            ));
            if m.dirty > 0 {
                spans.push(Span::styled(
                    dirty_text,
                    Style::default()
                        .fg(COLOR_YELLOW)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(
                    dirty_text,
                    Style::default().fg(COLOR_GREEN).bg(bg),
                ));
            }
            spans.push(Span::styled(")", Style::default().fg(FG_MUTED).bg(bg)));
            if m.is_main_wt {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
                spans.push(pill_span(" 主仓 ", FG_MUTED, BG_BADGE_MAIN));
            }
            lines.push(Line::from(spans));
        }
    }

    // Optional MR line
    let mr = card.mr.trim();
    if !mr.is_empty() {
        let mr_fit = truncate_to_width(mr, w.saturating_sub(6));
        lines.push(Line::from(vec![
            Span::styled(" MR: ", Style::default().fg(FG_MUTED).bg(bg)),
            Span::styled(mr_fit, Style::default().fg(BORDER_FOCUS).bg(bg)),
        ]));
    }

    // Bottom action button row: 复制路径 (y) | 打开 MR (o) | 删除 worktree (x)
    let action_row_idx = lines.len() as u16;
    let mut action_spans: Vec<Span<'static>> = vec![Span::styled(" ", Style::default().bg(bg))];
    let mut bx = inner.x.saturating_add(1);
    let inner_right = inner.x.saturating_add(inner.width);
    let buttons = [
        (
            " 复制路径 (y) ",
            CardAction::CopyPath,
            card.can_copy_path,
            FG_PRIMARY,
            BG_KEYCAP,
        ),
        (
            " 打开 MR (o) ",
            CardAction::OpenMr,
            card.can_open_mr,
            FG_PRIMARY,
            BG_KEYCAP,
        ),
        (
            " 删除 worktree (x) ",
            CardAction::DeleteWorktree,
            card.can_delete,
            COLOR_RED,
            BG_BTN_DANGER,
        ),
    ];
    for (i, (label, action, enabled, fg, btn_bg)) in buttons.iter().enumerate() {
        let bw = display_width(label) as u16;
        if bx.saturating_add(bw) > inner_right {
            break;
        }
        let style = if *enabled {
            Style::default().fg(*fg).bg(*btn_bg)
        } else {
            Style::default().fg(FG_MUTED).bg(bg)
        };
        action_spans.push(Span::styled(*label, style));
        if action_row_idx < inner.height {
            card_actions.push((
                Rect::new(bx, inner.y.saturating_add(action_row_idx), bw, 1),
                card_idx,
                *action,
            ));
        }
        bx = bx.saturating_add(bw);
        if i + 1 < buttons.len() && bx < inner_right {
            action_spans.push(Span::styled(" ", Style::default().bg(bg)));
            bx = bx.saturating_add(1);
        }
    }
    lines.push(Line::from(action_spans));

    frame.render_widget(Paragraph::new(lines).style(Style::default().bg(bg)), inner);
}

fn render_audit_list(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let block = rounded_panel_block(BORDER_FOCUS, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width < 6 {
        return;
    }

    let title = format!("巡检项 ({})", app.audit_rows.len());
    render_left_title_bar(
        frame,
        app,
        &title,
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_divider(
        frame,
        Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
        BORDER_DIM,
        BG_PANEL,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y.saturating_add(2),
        inner.width,
        inner.height.saturating_sub(2),
    );

    let rows = app.audit_rows.clone();
    if rows.is_empty() || list_area.height < 2 {
        frame.render_widget(
            Paragraph::new("  ✓ 当前无已合入残留或超 14 天未提交的 linked worktree。")
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(COLOR_GREEN).bg(BG_PANEL)),
            list_area,
        );
        return;
    }

    let heights = vec![3u16; rows.len()];
    app.left_scroll = adjust_variable_scroll(
        app.left_scroll,
        app.left_selected,
        app.left_selected,
        &heights,
        list_area.height,
    );

    let mut y = list_area.y;
    let bottom = list_area.y.saturating_add(list_area.height);

    for (idx, row) in rows.iter().enumerate().skip(app.left_scroll) {
        let avail = bottom.saturating_sub(y);
        if avail < 2 {
            break;
        }
        let item_h = avail.min(3);
        let rect = Rect::new(list_area.x, y, list_area.width, item_h);
        let selected = idx == app.left_selected;
        render_audit_item(frame, row, rect, selected);
        app.click_regions.left_items.push((rect, idx));
        y = y.saturating_add(item_h);
    }
}

fn render_audit_item(frame: &mut Frame<'_>, row: &AuditRow, rect: Rect, selected: bool) {
    let width = rect.width as usize;
    let bg = if selected { BG_SELECTED } else { BG_PANEL };

    let kind_label = match row.kind {
        AuditKind::Leftover => " 已合入残留 ".to_string(),
        AuditKind::Stale { idle_days } => format!(" 超 {idle_days}d 未动 "),
    };
    let mut badges = vec![pill_span(kind_label, COLOR_YELLOW, BG_BADGE_DIRTY)];
    if row.dirty > 0 {
        badges.push(Span::styled(" ", Style::default().bg(bg)));
        badges.push(pill_span(
            format!(" {} 未提交 ", row.dirty),
            COLOR_RED,
            BG_BADGE_DANGER,
        ));
    }
    badges.push(Span::styled(" ", Style::default().bg(bg)));
    let badges_w = spans_width(&badges);

    let mut line1: Vec<Span<'static>> = Vec::new();
    if selected {
        line1.push(Span::styled("▎", Style::default().fg(BORDER_FOCUS).bg(bg)));
        line1.push(Span::styled(
            "▸ ",
            Style::default()
                .fg(BORDER_FOCUS)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        line1.push(Span::styled("   ", Style::default().bg(bg)));
    }
    let show_badges = width > 3 + badges_w + 4;
    let max_name_w = if show_badges {
        width.saturating_sub(3 + badges_w + 1)
    } else {
        width.saturating_sub(4)
    };
    line1.push(Span::styled(
        truncate_to_width(&row.branch, max_name_w),
        Style::default()
            .fg(FG_PRIMARY)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    let cur_w = spans_width(&line1);
    if show_badges {
        let pad = width.saturating_sub(cur_w + badges_w);
        line1.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
        line1.extend(badges);
    } else {
        let pad = width.saturating_sub(cur_w);
        line1.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }

    let mut line2: Vec<Span<'static>> = Vec::new();
    if selected {
        line2.push(Span::styled("▎", Style::default().fg(BORDER_FOCUS).bg(bg)));
        line2.push(Span::styled("  ", Style::default().bg(bg)));
    } else {
        line2.push(Span::styled("   ", Style::default().bg(bg)));
    }
    let machine_part = format!("{}  ", row.machine);
    let mw = display_width(&machine_part);
    line2.push(Span::styled(
        machine_part,
        Style::default().fg(COLOR_CYAN).bg(bg),
    ));
    let rest = format!("{}  {}", row.short_repo, row.worktree);
    line2.push(Span::styled(
        truncate_to_width(&rest, width.saturating_sub(3 + mw + 1)),
        Style::default().fg(FG_MUTED).bg(bg),
    ));
    let l2_w = spans_width(&line2);
    if width > l2_w {
        line2.push(Span::styled(
            " ".repeat(width - l2_w),
            Style::default().bg(bg),
        ));
    }

    let content_rect = Rect::new(rect.x, rect.y, rect.width, rect.height.min(2));
    frame.render_widget(
        Paragraph::new(vec![Line::from(line1), Line::from(line2)]).style(Style::default().bg(bg)),
        content_rect,
    );
    if rect.height >= 3 {
        let gap_rect = Rect::new(rect.x, rect.y.saturating_add(2), rect.width, 1);
        frame.render_widget(
            Block::default().style(Style::default().bg(BG_PANEL)),
            gap_rect,
        );
    }
}

fn render_audit_detail(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let block = rounded_panel_block(BORDER_DIM, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width < 10 {
        return;
    }

    let selected_row = app.selected_audit_row();
    let (title, badge) = match selected_row {
        Some(row) => {
            let label = match row.kind {
                AuditKind::Leftover => " 已合入残留 ".to_string(),
                AuditKind::Stale { idle_days } => format!(" 超 {idle_days}d 未动 "),
            };
            (
                format!("巡检项: {}", row.branch),
                Some(pill_span(label, COLOR_YELLOW, BG_BADGE_DIRTY)),
            )
        }
        None => (
            "巡检概览".to_string(),
            Some(pill_span(" ✓ 全部干净 ", COLOR_GREEN, BG_BADGE_READY)),
        ),
    };

    render_right_title_bar(
        frame,
        &title,
        badge,
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_divider(
        frame,
        Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
        BORDER_DIM,
        BG_PANEL,
    );

    let pad_x = inner.x.saturating_add(1);
    let pad_w = inner.width.saturating_sub(2);
    let content_y = inner.y.saturating_add(2);
    let content_h = inner.height.saturating_sub(2);
    if pad_w < 8 || content_h < 3 {
        return;
    }

    let mut y = content_y;
    let bottom = content_y.saturating_add(content_h);

    if let Some(row) = selected_row {
        let abs = resolve_worktree_abs(&app.workspace_root, &row.worktree);
        let val_w = pad_w.saturating_sub(10) as usize;
        let status_text = if row.release.is_empty() {
            status_label(row.status).to_string()
        } else {
            format!("{} · {}", status_label(row.status), row.release)
        };
        let dirty_pill = if row.dirty > 0 {
            pill_span(
                format!(" {} 未提交 ", row.dirty),
                COLOR_RED,
                BG_BADGE_DANGER,
            )
        } else {
            pill_span(" 干净 ", COLOR_GREEN, BG_BADGE_READY)
        };

        let mut kv_lines = vec![
            kv_line("机器", truncate_to_width(&row.machine, val_w), COLOR_CYAN),
            kv_line(
                "仓库",
                truncate_to_width(&format!("{} ({})", row.short_repo, row.repo), val_w),
                FG_PRIMARY,
            ),
            kv_line("状态", truncate_to_width(&status_text, val_w), FG_PRIMARY),
            kv_line(
                "相对路径",
                truncate_to_width(&row.worktree, val_w),
                FG_PRIMARY,
            ),
            kv_line(
                "绝对路径",
                truncate_to_width(&abs.to_string_lossy(), val_w),
                FG_MUTED,
            ),
            Line::from(vec![
                Span::styled(
                    pad_label("脏文件", 10),
                    Style::default().fg(FG_MUTED).bg(BG_PANEL),
                ),
                dirty_pill,
            ]),
        ];
        if !row.last_commit_at.is_empty() {
            kv_lines.push(kv_line(
                "最后提交",
                truncate_to_width(&row.last_commit_at, val_w),
                FG_MUTED,
            ));
        }
        let kv_h = (kv_lines.len() as u16 + 1).min(bottom.saturating_sub(y));
        frame.render_widget(
            Paragraph::new(kv_lines).style(Style::default().bg(BG_PANEL)),
            Rect::new(pad_x, y, pad_w, kv_h),
        );
        y = y.saturating_add(kv_h);
    } else if bottom.saturating_sub(y) >= 3 {
        let banner_rect = Rect::new(pad_x, y, pad_w, 3);
        let card_block = rounded_panel_block(BORDER_CARD, BG_CARD);
        let card_inner = card_block.inner(banner_rect);
        frame.render_widget(card_block, banner_rect);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " ✓ 干净！",
                    Style::default()
                        .fg(COLOR_GREEN)
                        .bg(BG_CARD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "无已合入残留或超期闲置 worktree",
                    Style::default().fg(FG_PRIMARY).bg(BG_CARD),
                ),
            ])),
            card_inner,
        );
        y = y.saturating_add(4);
    }

    if bottom.saturating_sub(y) < 3 {
        return;
    }

    frame.render_widget(
        Paragraph::new(Span::styled(
            "各机器 Worktree 概览",
            Style::default()
                .fg(COLOR_YELLOW)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(pad_x, y, pad_w, 1),
    );
    render_divider(
        frame,
        Rect::new(pad_x, y.saturating_add(1), pad_w, 1),
        BORDER_DIM,
        BG_PANEL,
    );
    y = y.saturating_add(2);

    if app.audit_summary.is_empty() {
        frame.render_widget(
            Paragraph::new("暂无机器统计记录").style(Style::default().fg(FG_MUTED).bg(BG_PANEL)),
            Rect::new(pad_x, y, pad_w, 1),
        );
        return;
    }

    for (machine, counts) in &app.audit_summary {
        if bottom.saturating_sub(y) < 3 {
            break;
        }
        let card_rect = Rect::new(pad_x, y, pad_w, 3);
        let card_block = rounded_panel_block(BORDER_CARD, BG_CARD);
        let card_inner = card_block.inner(card_rect);
        frame.render_widget(card_block, card_rect);

        let left = vec![
            Span::styled(" ", Style::default().bg(BG_CARD)),
            Span::styled(
                machine.clone(),
                Style::default()
                    .fg(COLOR_CYAN)
                    .bg(BG_CARD)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        let right = vec![
            pill_span(
                format!(" 总计 {} ", counts.total),
                COLOR_CYAN,
                BG_BADGE_ACTIVE,
            ),
            Span::styled(" ", Style::default().bg(BG_CARD)),
            pill_span(
                format!(" linked {} ", counts.linked),
                COLOR_GREEN,
                BG_BADGE_READY,
            ),
            Span::styled(" ", Style::default().bg(BG_CARD)),
            pill_span(format!(" 主仓 {} ", counts.main), FG_MUTED, BG_BADGE_MAIN),
            Span::styled(" ", Style::default().bg(BG_CARD)),
        ];
        frame.render_widget(
            Paragraph::new(split_left_right_line(
                card_inner.width as usize,
                left,
                right,
                BG_CARD,
            )),
            card_inner,
        );
        y = y.saturating_add(3);
    }
}

fn render_footer(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let block = rounded_panel_block(BORDER_DIM, BG_PANEL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }

    let w = inner.width as usize;

    // Row 1: Core keycaps on left + right-aligned toast
    let toast_span = match &app.toast {
        Some(t) => {
            let color = match t.level {
                ToastLevel::Info => COLOR_CYAN,
                ToastLevel::Success => COLOR_GREEN,
                ToastLevel::Warn => COLOR_YELLOW,
                ToastLevel::Error => COLOR_RED,
            };
            let max_toast_w = (w / 2).max(16).min(w.saturating_sub(2));
            let msg = truncate_to_width(&t.message, max_toast_w);
            Some(Span::styled(
                format!("{msg} "),
                Style::default()
                    .fg(color)
                    .bg(BG_PANEL)
                    .add_modifier(Modifier::BOLD),
            ))
        }
        None => {
            let hint = "h/l 切栏 · Space 勾选发版 ";
            if w > 142 {
                Some(Span::styled(
                    hint,
                    Style::default().fg(FG_MUTED).bg(BG_PANEL),
                ))
            } else {
                None
            }
        }
    };

    let toast_w = toast_span
        .as_ref()
        .map(|s| display_width(s.content.as_ref()))
        .unwrap_or(0);
    let row1_key_budget = w.saturating_sub(toast_w + usize::from(toast_w > 0));
    let row1_keys = keycap_spans_fitting(
        &[
            ("j/k", "移动"),
            ("h/l", "切栏"),
            ("Tab", "切页"),
            ("/", "搜索"),
            ("Space", "勾选发版"),
            ("c", "复制清单"),
            ("v", "定版本"),
            ("e", "改摘要"),
            ("n", "备注"),
        ],
        row1_key_budget,
    );
    let row1_right = toast_span.into_iter().collect::<Vec<_>>();
    let row1 = split_left_right_line(w, row1_keys, row1_right, BG_PANEL);

    frame.render_widget(
        Paragraph::new(row1),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    // Row 2: Secondary keycaps
    if inner.height >= 2 {
        let r_label = if app.tab == Tab::Done {
            "放回活跃"
        } else {
            "待发版"
        };
        let row2_keys = keycap_spans_fitting(
            &[
                ("r", r_label),
                ("d", "归档"),
                ("z", "撤回"),
                ("o", "开 MR"),
                ("y", "复制路径"),
                ("x", "删除 WT"),
                ("s", "刷新"),
                ("p", "推拉"),
                ("?", "帮助"),
                ("q", "退出"),
            ],
            w,
        );
        frame.render_widget(
            Paragraph::new(Line::from(row2_keys)).style(Style::default().bg(BG_PANEL)),
            Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
        );
    }
}

fn keycap_spans_fitting(items: &[(&str, &str)], max_width: usize) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(" ", Style::default().bg(BG_PANEL))];
    let mut used = 1usize;

    for (idx, (key, label)) in items.iter().enumerate() {
        let sep_w = if idx > 0 { 2 } else { 0 };
        let key_str = format!(" {key} ");
        let label_str = format!(" {label}");
        let item_w = sep_w + display_width(&key_str) + display_width(&label_str);
        if used + item_w > max_width {
            break;
        }
        if idx > 0 {
            spans.push(Span::styled("  ", Style::default().bg(BG_PANEL)));
        }
        spans.push(Span::styled(
            key_str,
            Style::default()
                .fg(COLOR_YELLOW)
                .bg(BG_KEYCAP)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            label_str,
            Style::default().fg(FG_PRIMARY).bg(BG_PANEL),
        ));
        used += item_w;
    }
    spans
}

fn render_modal(frame: &mut Frame<'_>, modal: &Modal, area: Rect) {
    match modal {
        Modal::EditRelease { branch, input } => {
            let popup = centered_rect(60, 7, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::from(vec![
                    Span::styled(" 分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(branch.clone(), Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" 目标版本: ", Style::default().fg(COLOR_RED)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " Enter 保存（留空清除）  |  Ctrl+U 清空  |  Esc 取消",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(Span::styled(
                    " 设置目标版本号 ",
                    Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_FOCUS))
                .style(Style::default().bg(BG_PANEL));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::EditSummary { branch, input } => {
            let popup = centered_rect(68, 7, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::from(vec![
                    Span::styled(" 分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(branch.clone(), Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" 摘要: ", Style::default().fg(COLOR_CYAN)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " Enter 保存  |  Ctrl+U 清空  |  Esc 取消",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(Span::styled(
                    " 编辑分支摘要 ",
                    Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_FOCUS))
                .style(Style::default().bg(BG_PANEL));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::EditNotes { branch, input } => {
            let popup = centered_rect(68, 7, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::from(vec![
                    Span::styled(" 分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(branch.clone(), Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" 备注: ", Style::default().fg(COLOR_NOTES)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " Enter 保存（留空清除）  |  Ctrl+U 清空  |  Esc 取消",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(Span::styled(
                    " 编辑分支备注 ",
                    Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_FOCUS))
                .style(Style::default().bg(BG_PANEL));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ConfirmDeleteWorktree {
            repo,
            branch,
            machine,
            worktree_abs,
            dirty,
            input,
            ..
        } => {
            let popup = centered_rect(74, 12, area);
            frame.render_widget(Clear, popup);
            let border = if *dirty > 0 { COLOR_RED } else { COLOR_YELLOW };
            let warn_line = if *dirty > 0 {
                Line::from(Span::styled(
                    format!(" ⚠ 警告：检测到 {dirty} 个未提交改动，将强制删除且不可恢复！"),
                    Style::default().fg(COLOR_RED).add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::styled(
                    " 工作区干净（无未提交改动），将执行 git worktree remove。",
                    Style::default().fg(COLOR_GREEN),
                ))
            };
            let prompt = if *dirty > 0 {
                " 请严格输入 DELETE 并按回车确认: "
            } else {
                " 请输入 y 并按回车确认删除: "
            };
            let lines = vec![
                Line::from(vec![
                    Span::styled(" 仓库 / 分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(
                        format!("{repo}  ::  {branch}"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled(" 所在机器: ", Style::default().fg(FG_MUTED)),
                    Span::styled(machine.clone(), Style::default().fg(COLOR_CYAN)),
                ]),
                Line::from(vec![
                    Span::styled(" 完整路径: ", Style::default().fg(FG_MUTED)),
                    Span::styled(
                        worktree_abs.to_string_lossy().into_owned(),
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(""),
                warn_line,
                Line::from(""),
                Line::from(vec![
                    Span::styled(prompt, Style::default().fg(COLOR_YELLOW)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " Enter 确认  |  Esc 取消（输入不匹配将自动取消）",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(Span::styled(
                    " 安全删除 Worktree 二次确认 ",
                    Style::default().fg(border).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .style(Style::default().bg(BG_PANEL));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(block),
                popup,
            );
        }
        Modal::Help { first_run } => {
            let popup = centered_rect(86, 21, area);
            frame.render_widget(Clear, popup);
            let title = if *first_run {
                " 欢迎使用 wtl · 快速上手指南 "
            } else {
                " wtl 快捷键与图例说明 "
            };
            let close_hint = if *first_run {
                " 按任意键或 Esc 关闭（下次不再自动弹出，随时按 ? 重看）"
            } else {
                " 按任意键或 Esc 关闭"
            };
            let lines = vec![
                Line::from(Span::styled(
                    " 1. 三个页签",
                    Style::default()
                        .fg(COLOR_YELLOW)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(vec![
                    Span::styled("    [1] 活跃 / 待发版  ", Style::default().fg(COLOR_CYAN)),
                    Span::styled(
                        "开发中或待发版分支（1/2/3 或 Tab 切换）",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("    [2] 巡检           ", Style::default().fg(COLOR_CYAN)),
                    Span::styled(
                        "已合入残留或超 14 天未提交的 worktree",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("    [3] 已发版 / 归档  ", Style::default().fg(COLOR_CYAN)),
                    Span::styled("已合入或已归档的收尾分支", Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " 2. 状态与标签图例",
                    Style::default()
                        .fg(COLOR_YELLOW)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(vec![
                    Span::styled("    无标签         ", Style::default().fg(FG_MUTED)),
                    Span::styled(
                        "开发中（默认态，活跃列表隐藏不刷屏）",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("    ✓ 待发版       ", Style::default().fg(COLOR_GREEN)),
                    Span::styled(
                        "开发完成可合入/发版（按 r 切换）",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("    N 未提交       ", Style::default().fg(COLOR_YELLOW)),
                    Span::styled(
                        "未提交文件总数（右侧详情看各仓明细）",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("    已合入/已归档  ", Style::default().fg(COLOR_PURPLE)),
                    Span::styled(
                        "已收尾分支（可在 [3] 按 r 放回活跃）",
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " 3. 高频快捷键",
                    Style::default()
                        .fg(COLOR_YELLOW)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "    j/k 选分支 · h/l 切栏 · / 搜索 · r 待发版",
                    Style::default().fg(FG_PRIMARY),
                )),
                Line::from(Span::styled(
                    "    v 版本 · n 备注 · s 刷新 · ? 随时看帮助",
                    Style::default().fg(FG_PRIMARY),
                )),
                Line::from(""),
                Line::from(Span::styled(close_hint, Style::default().fg(COLOR_CYAN))),
            ];
            let block = Block::default()
                .title(Span::styled(
                    title,
                    Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_FOCUS))
                .style(Style::default().bg(BG_PANEL));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(block),
                popup,
            );
        }
    }
}

fn rounded_panel_block(border_color: Color, bg: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(bg))
}

fn pill_span(text: impl Into<String>, fg: Color, bg: Color) -> Span<'static> {
    Span::styled(
        text.into(),
        Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
    )
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Ready => "✓ 待发版",
        Status::Active => "开发中",
        Status::Merged => "已合入",
        Status::Archived => "已归档",
    }
}

fn status_pill(status: Status, released_in: Option<&str>) -> Span<'static> {
    let (base, fg, bg) = match status {
        Status::Ready => ("✓ 待发版", COLOR_GREEN, BG_BADGE_READY),
        Status::Active => ("开发中", COLOR_CYAN, BG_BADGE_ACTIVE),
        Status::Merged => ("已合入", COLOR_PURPLE, BG_BADGE_MERGED),
        Status::Archived => ("已归档", FG_MUTED, BG_BADGE_ARCHIVED),
    };
    let label = match released_in {
        Some(ver) if !ver.is_empty() => format!(" {base} · {ver} "),
        _ => format!(" {base} "),
    };
    pill_span(label, fg, bg)
}

fn kv_line(label: &str, value: String, value_fg: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            pad_label(label, 10),
            Style::default().fg(FG_MUTED).bg(BG_PANEL),
        ),
        Span::styled(value, Style::default().fg(value_fg).bg(BG_PANEL)),
    ])
}

fn pad_label(label: &str, width: usize) -> String {
    let w = display_width(label);
    let pad = width.saturating_sub(w);
    format!("{label}{}", " ".repeat(pad))
}

fn split_left_right_line(
    width: usize,
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    bg: Color,
) -> Line<'static> {
    let lw = spans_width(&left);
    let rw = spans_width(&right);
    let mut out = left;
    if lw + rw <= width {
        out.push(Span::styled(
            " ".repeat(width - lw - rw),
            Style::default().bg(bg),
        ));
        out.extend(right);
    } else if lw < width {
        out.push(Span::styled(
            " ".repeat(width - lw),
            Style::default().bg(bg),
        ));
    }
    Line::from(out)
}

fn adjust_variable_scroll(
    scroll: usize,
    target_top: usize,
    selected_slot: usize,
    heights: &[u16],
    viewport_h: u16,
) -> usize {
    if heights.is_empty() || viewport_h == 0 {
        return 0;
    }
    let mut s = scroll.min(heights.len() - 1);
    if target_top < s {
        s = target_top;
    }
    while s < selected_slot {
        let needed: u32 = heights[s..=selected_slot]
            .iter()
            .map(|&h| u32::from(h))
            .sum();
        if needed <= u32::from(viewport_h) {
            break;
        }
        s += 1;
    }
    s
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let w = ((u32::from(area.width) * u32::from(percent_x)) / 100)
        .max(20)
        .min(u32::from(area.width)) as u16;
    let h = height.min(area.height);
    let x = area.x.saturating_add(area.width.saturating_sub(w) / 2);
    let y = area.y.saturating_add(area.height.saturating_sub(h) / 2);
    Rect::new(x, y, w, h)
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_width - 1;
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

fn display_width(text: &str) -> usize {
    text.width()
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| display_width(s.content.as_ref()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use crate::model::{Entry, Ledger, MachineState};

    fn demo_app() -> App {
        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");
        ledger.repo_aliases = BTreeMap::from([
            ("service_api".to_string(), "API".to_string()),
            ("web_client".to_string(), "Web".to_string()),
        ]);

        let mut e1 = Entry::new("service_api", "feature/login", "2026-06-01T12:00:00+00:00");
        e1.release = "1.2.0".to_string();
        e1.summary = "登录重构".to_string();
        e1.mr = "https://example.com/mr/1".to_string();
        e1.status = Status::Ready;
        e1.machines.insert(
            "m1".to_string(),
            MachineState {
                worktree: "api-wt-login".to_string(),
                head: "aaa1111".to_string(),
                dirty: 0,
                is_main_wt: Some(false),
                last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
                last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        let mut e2 = Entry::new("web_client", "feature/login", "2026-06-01T12:00:00+00:00");
        e2.release = "1.2.0".to_string();
        e2.summary = "登录重构".to_string();
        e2.machines.insert(
            "m2".to_string(),
            MachineState {
                worktree: "web-wt-login".to_string(),
                head: "bbb2222".to_string(),
                dirty: 2,
                is_main_wt: Some(false),
                last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
                last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        let mut e3 = Entry::new("service_api", "fix/old", "2025-01-01T00:00:00+00:00");
        e3.status = Status::Merged;
        e3.release = "1.0.0".to_string();
        e3.machines.insert(
            "m1".to_string(),
            MachineState {
                worktree: "api-wt-old".to_string(),
                head: "ccc3333".to_string(),
                dirty: 0,
                is_main_wt: Some(false),
                last_commit_at: "2025-01-01T00:00:00+00:00".to_string(),
                last_seen_at: "2025-01-01T00:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        ledger.entries = vec![e1, e2, e3];
        App::new(ledger, None, PathBuf::from("/tmp/ws"), "m1".to_string())
    }

    #[test]
    fn centered_rect_handles_ultrawide_without_overflow() {
        let wide = Rect::new(0, 0, 1200, 40);
        let r = centered_rect(74, 12, wide);
        assert_eq!(r.width, 888);
        assert_eq!(r.height, 12);
        assert_eq!(r.x, 156);
    }

    #[test]
    fn render_populates_click_regions_across_tabs() {
        let mut app = demo_app();
        app.picked.insert("feature/login".to_string());
        app.set_toast(ToastLevel::Success, "已勾选发版");

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        // Active tab
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert_eq!(app.click_regions.tabs.len(), 3);
        assert_eq!(app.click_regions.left_items.len(), 1);
        assert_eq!(app.click_regions.left_items[0].0.height, 4);
        assert_eq!(app.click_regions.right_cards.len(), 2);

        // Audit tab
        app.switch_tab(Tab::Audit);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert_eq!(app.click_regions.tabs.len(), 3);
        assert!(!app.click_regions.left_items.is_empty());

        // Done tab
        app.switch_tab(Tab::Done);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert_eq!(app.click_regions.left_items.len(), 1);
        assert_eq!(app.click_regions.left_items[0].0.height, 4);
        assert_eq!(app.click_regions.right_cards.len(), 1);
    }

    fn buffer_to_text(term: &mut Terminal<TestBackend>, app: &mut App) -> String {
        term.draw(|f| render(f, app)).unwrap();
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0u16;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                x = x.saturating_add(sym.width().max(1) as u16);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn footer_displays_undo_and_dynamic_reopen_keycaps() {
        let mut app = demo_app();
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        let active_text = buffer_to_text(&mut terminal, &mut app);
        assert!(active_text.contains("待发版"));
        assert!(active_text.contains("撤回"));
        assert!(active_text.contains("刷新"));
        assert!(active_text.contains("备注"));
        assert!(active_text.contains("帮助"));

        app.switch_tab(Tab::Done);
        let done_text = buffer_to_text(&mut terminal, &mut app);
        assert!(done_text.contains("放回活跃"));
        assert!(done_text.contains("撤回"));
        assert!(done_text.contains("刷新"));
        assert!(done_text.contains("备注"));
        assert!(done_text.contains("帮助"));
    }

    #[test]
    fn left_list_renders_user_notes_and_summary_fallback_and_detail_kv() {
        let mut app = demo_app();
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        // Initially notes is empty -> left list falls back to summary, right KV shows empty hint.
        let before = buffer_to_text(&mut terminal, &mut app);
        assert!(before.contains("登录重构"));
        assert!(before.contains("未填（按 n 添加）"));
        assert!(before.contains("备注"));
        assert!(!before.contains("✎ "));

        // Set notes -> left list renders `✎ <notes>` and right KV shows notes.
        app.ledger.entries[0].notes = "等后端联调".to_string();
        app.rebuild_views();
        let after = buffer_to_text(&mut terminal, &mut app);
        assert!(after.contains("✎ 等后端联调"));
        assert!(after.contains("等后端联调"));

        // Opening EditNotes modal renders modal title.
        app.modal = Some(Modal::EditNotes {
            branch: "feature/login".to_string(),
            input: "等后端联调".to_string(),
        });
        let modal_text = buffer_to_text(&mut terminal, &mut app);
        assert!(modal_text.contains("编辑分支备注"));
    }

    #[test]
    fn repo_card_renders_clickable_action_buttons() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

        use crate::tui::app::AppEffect;

        let mut app = demo_app();
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        let rendered = buffer_to_text(&mut terminal, &mut app);
        assert!(rendered.contains("复制路径 (y)"));
        assert!(rendered.contains("打开 MR (o)"));
        assert!(rendered.contains("删除 worktree (x)"));
        assert_eq!(app.click_regions.right_card_actions.len(), 6);

        // Click "打开 MR (o)" on first card (`service_api`, which has MR URL).
        let (mr_rect, _, _) = app
            .click_regions
            .right_card_actions
            .iter()
            .copied()
            .find(|&(_, idx, act)| idx == 0 && act == CardAction::OpenMr)
            .unwrap();
        let eff = app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: mr_rect.x + 1,
            row: mr_rect.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            eff,
            Some(AppEffect::OpenUrl("https://example.com/mr/1".to_string()))
        );
        assert_eq!(app.focus, Focus::Right);
        assert_eq!(app.right_selected, 0);

        // Click "复制路径 (y)" on second card (`web_client`).
        let (copy_rect, _, _) = app
            .click_regions
            .right_card_actions
            .iter()
            .copied()
            .find(|&(_, idx, act)| idx == 1 && act == CardAction::CopyPath)
            .unwrap();
        let copy_eff = app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: copy_rect.x + 1,
            row: copy_rect.y,
            modifiers: KeyModifiers::NONE,
        });
        assert!(matches!(copy_eff, Some(AppEffect::CopyToClipboard { .. })));
        assert_eq!(app.right_selected, 1);
    }

    #[test]
    fn active_list_hides_default_status_and_detail_explains_dirty_breakdown() {
        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");
        ledger.repo_aliases = BTreeMap::from([
            ("ios_app".to_string(), "iOS".to_string()),
            ("flutter_kit".to_string(), "Flutter".to_string()),
        ]);

        // Branch 1: Active (default state) with dirty files across 2 repos.
        let mut a1 = Entry::new("ios_app", "feature/wip", "2026-06-01T12:00:00+00:00");
        a1.status = Status::Active;
        a1.machines.insert(
            "m1".to_string(),
            MachineState {
                worktree: "ios-wt".to_string(),
                head: "aaa1111".to_string(),
                dirty: 12,
                ..MachineState::default()
            },
        );
        let mut a2 = Entry::new("flutter_kit", "feature/wip", "2026-06-01T12:00:00+00:00");
        a2.status = Status::Active;
        a2.machines.insert(
            "m1".to_string(),
            MachineState {
                worktree: "flutter-wt".to_string(),
                head: "bbb2222".to_string(),
                dirty: 7,
                ..MachineState::default()
            },
        );

        // Branch 2: Ready branch with clean working tree.
        let mut r1 = Entry::new("ios_app", "feature/ship", "2026-06-01T12:00:00+00:00");
        r1.status = Status::Ready;
        r1.release = "1.9.14".to_string();
        r1.machines.insert(
            "m1".to_string(),
            MachineState {
                worktree: "ios-ship".to_string(),
                head: "ccc3333".to_string(),
                dirty: 0,
                ..MachineState::default()
            },
        );

        // Branch 3: Done (Merged) branch.
        let mut d1 = Entry::new("ios_app", "fix/done", "2025-01-01T00:00:00+00:00");
        d1.status = Status::Merged;

        ledger.entries = vec![a1, a2, r1, d1];
        let mut app = App::new(ledger, None, PathBuf::from("/tmp/ws"), "m1".to_string());
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).unwrap();

        // Select `feature/wip` (unscheduled Active branch).
        let wip_idx = app
            .active_rows
            .iter()
            .position(|r| r.branch == "feature/wip")
            .unwrap();
        app.left_selected = wip_idx;
        let wip_text = buffer_to_text(&mut terminal, &mut app);
        // Active list row hides default `开发中` / `active`, while repo cards keep `开发中`.
        let wip_list_line = wip_text
            .lines()
            .find(|l| l.contains("feature/wip") && !l.contains("详情:"))
            .unwrap();
        assert!(!wip_list_line.contains("开发中"));
        assert!(!wip_list_line.contains("active"));
        assert!(wip_list_line.contains("19 未提交"));
        // Right detail shows dirty breakdown and per-card Chinese status/dirty text.
        assert!(wip_text.contains("共 19 个未提交文件（Flutter 7、iOS 12）"));
        assert!(wip_text.contains("12 未提交"));
        assert!(wip_text.contains("7 未提交"));
        assert!(wip_text.contains("开发中"));

        // Select `feature/ship` (Ready & clean).
        let ship_idx = app
            .active_rows
            .iter()
            .position(|r| r.branch == "feature/ship")
            .unwrap();
        app.left_selected = ship_idx;
        let ship_text = buffer_to_text(&mut terminal, &mut app);
        let ship_list_line = ship_text
            .lines()
            .find(|l| l.contains("feature/ship") && !l.contains("详情:"))
            .unwrap();
        assert!(ship_list_line.contains("✓ 待发版"));
        assert!(ship_list_line.contains("1.9.14"));
        assert!(ship_text.contains("工作区干净"));
        assert!(ship_text.contains("干净"));

        // Done tab renders `已合入`.
        app.switch_tab(Tab::Done);
        let done_text = buffer_to_text(&mut terminal, &mut app);
        assert!(done_text.contains("已合入"));
    }

    #[test]
    fn help_and_onboarding_modals_render_chinese_guide() {
        let mut app = demo_app();
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        app.open_help();
        let help_text = buffer_to_text(&mut terminal, &mut app);
        assert!(help_text.contains("wtl 快捷键与图例说明"));
        assert!(help_text.contains("[1] 活跃 / 待发版"));
        assert!(help_text.contains("✓ 待发版"));
        assert!(help_text.contains("N 未提交"));
        assert!(help_text.contains("按任意键或 Esc 关闭"));
        assert!(!help_text.contains("下次不再自动弹出"));

        app.open_onboarding();
        let onboarding_text = buffer_to_text(&mut terminal, &mut app);
        assert!(onboarding_text.contains("欢迎使用 wtl · 快速上手指南"));
        assert!(onboarding_text.contains("下次不再自动弹出，随时按 ? 重看"));
    }
}
