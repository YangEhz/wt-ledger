// INPUT: TUI 状态机 App 的当前状态与终端绘制帧 Frame。
// OUTPUT: 暗色高对比度 Ratatui 界面渲染，并回填可点击区域 ClickRegions。
// POS: TUI 视图渲染层，纯展示无副作用，负责顶栏/左右分栏/仓库卡片/底栏与居中弹窗。

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::git::resolve_worktree_abs;
use crate::model::Status;
use crate::tui::app::{
    App, AuditKind, AuditRow, BranchRow, ClickRegions, Focus, Modal, RepoCard, Tab, ToastLevel,
};

const BG_BASE: Color = Color::Rgb(15, 18, 25);
const BG_PANEL: Color = Color::Rgb(22, 27, 38);
const BG_KEYCAP: Color = Color::Rgb(41, 48, 68);
const BG_SELECTED: Color = Color::Rgb(28, 52, 82);
const BG_MODAL: Color = Color::Rgb(20, 25, 36);
const BORDER_DIM: Color = Color::Rgb(62, 72, 92);
const BORDER_FOCUS: Color = Color::Rgb(86, 182, 245);
const FG_PRIMARY: Color = Color::Rgb(230, 236, 245);
const FG_MUTED: Color = Color::Rgb(138, 149, 170);
const COLOR_READY: Color = Color::Rgb(80, 200, 120);
const COLOR_ACTIVE: Color = Color::Rgb(86, 182, 245);
const COLOR_DIRTY: Color = Color::Rgb(245, 195, 70);
const COLOR_RELEASE: Color = Color::Rgb(198, 120, 221);
const COLOR_DANGER: Color = Color::Rgb(240, 88, 88);

/// Render the full TUI dashboard and update `app.click_regions` for mouse hit-testing.
pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_BASE)), area);

    app.click_regions = ClickRegions::default();
    let show_search = app.searching || !app.search_query.is_empty();
    let mut constraints = vec![Constraint::Length(3)];
    if show_search {
        constraints.push(Constraint::Length(3));
    }
    constraints.push(Constraint::Min(5));
    constraints.push(Constraint::Length(5));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let mut idx = 0;
    render_header(frame, app, chunks[idx]);
    idx += 1;
    if show_search {
        render_search_bar(frame, app, chunks[idx]);
        idx += 1;
    }
    render_body(frame, app, chunks[idx]);
    idx += 1;
    render_footer(frame, app, chunks[idx]);

    if let Some(modal) = app.modal.clone() {
        render_modal(frame, &modal, area);
    }
}

fn render_header(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER_DIM))
        .style(Style::default().bg(BG_PANEL));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height == 0 {
        return;
    }

    let tabs_meta = [
        (
            Tab::Active,
            format!(" 1:Active({}) ", app.active_rows.len()),
        ),
        (Tab::Audit, format!(" 2:Audit({}) ", app.audit_rows.len())),
        (Tab::Done, format!(" 3:Done({}) ", app.done_rows.len())),
    ];

    let title_text = format!(
        " wtl v{} [{}] ",
        env!("CARGO_PKG_VERSION"),
        app.current_machine
    );
    let mut x = inner.x;
    let title_w = display_width(&title_text).min(inner.width as usize) as u16;
    let title_rect = Rect::new(x, inner.y, title_w, 1);
    frame.render_widget(
        Paragraph::new(Span::styled(
            title_text,
            Style::default()
                .fg(COLOR_ACTIVE)
                .add_modifier(Modifier::BOLD),
        )),
        title_rect,
    );
    x = x.saturating_add(title_w).saturating_add(1);

    for (tab, label) in tabs_meta {
        let w = display_width(&label) as u16;
        if x.saturating_add(w) > inner.x.saturating_add(inner.width) {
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

    let right_end = inner.x.saturating_add(inner.width);
    if right_end > x.saturating_add(4) {
        let pick_text = if app.picked.is_empty() {
            " [/]搜索 ".to_string()
        } else {
            format!(" 已勾选:{} | [c]复制清单 ", app.picked.len())
        };
        let pick_style = if app.picked.is_empty() {
            Style::default().fg(FG_MUTED)
        } else {
            Style::default()
                .fg(COLOR_READY)
                .add_modifier(Modifier::BOLD)
        };
        let w = (display_width(&pick_text) as u16).min(right_end.saturating_sub(x));
        let rect = Rect::new(right_end.saturating_sub(w), inner.y, w, 1);
        frame.render_widget(Paragraph::new(Span::styled(pick_text, pick_style)), rect);
    }
}

fn render_search_bar(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let border_color = if app.searching {
        BORDER_FOCUS
    } else {
        BORDER_DIM
    };
    let cursor = if app.searching { "█" } else { "" };
    let hint = if app.searching {
        "  (Enter/Esc 退出输入, Ctrl+U 清空)"
    } else {
        "  (按 / 继续编辑, Esc 清除过滤)"
    };
    let line = Line::from(vec![
        Span::styled(" 搜索: ", Style::default().fg(COLOR_ACTIVE)),
        Span::styled(
            format!("{}{}", app.search_query, cursor),
            Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
        ),
        Span::styled(hint, Style::default().fg(FG_MUTED)),
    ]);
    let widget = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(BG_PANEL)),
    );
    frame.render_widget(widget, area);
}

fn render_body(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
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

fn render_branch_list(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Left;
    let title = match app.tab {
        Tab::Active => format!(" 活跃 / 待发版 ({}) ", app.active_rows.len()),
        Tab::Done => format!(" 已发版 / 归档 ({}) ", app.done_rows.len()),
        Tab::Audit => String::new(),
    };
    let block = panel_block(&title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows: Vec<BranchRow> = app.current_branch_rows().to_vec();
    if rows.is_empty() || inner.height < 2 {
        frame.render_widget(
            Paragraph::new("  (无匹配分支)").style(Style::default().fg(FG_MUTED)),
            inner,
        );
        return;
    }

    let item_h: u16 = 2;
    let visible = (inner.height / item_h).max(1) as usize;
    app.left_scroll = adjust_scroll(app.left_scroll, app.left_selected, visible);

    for (slot, (idx, row)) in rows
        .iter()
        .enumerate()
        .skip(app.left_scroll)
        .take(visible)
        .enumerate()
    {
        let y = inner.y.saturating_add((slot as u16) * item_h);
        let rect = Rect::new(inner.x, y, inner.width, item_h);
        let selected = idx == app.left_selected;
        let picked = app.picked.contains(&row.branch);
        render_branch_item(frame, row, rect, selected, focused, picked);
        app.click_regions.left_items.push((rect, idx));
    }
}

fn render_branch_item(
    frame: &mut Frame<'_>,
    row: &BranchRow,
    rect: Rect,
    selected: bool,
    focused: bool,
    picked: bool,
) {
    let bg = if selected { BG_SELECTED } else { BG_PANEL };
    let pointer = if selected {
        if focused {
            "▶ "
        } else {
            "▸ "
        }
    } else {
        "  "
    };
    let check_span = if picked {
        Span::styled("[✓] ", Style::default().fg(COLOR_READY))
    } else {
        Span::styled("[ ] ", Style::default().fg(FG_MUTED))
    };

    let mut line1 = vec![
        Span::styled(pointer, Style::default().fg(BORDER_FOCUS)),
        check_span,
        Span::styled(
            row.branch.clone(),
            Style::default().fg(FG_PRIMARY).add_modifier(if selected {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        ),
    ];
    if !row.release.is_empty() {
        line1.push(Span::raw(" "));
        line1.push(Span::styled(
            format!("[{}]", row.release),
            Style::default()
                .fg(COLOR_RELEASE)
                .add_modifier(Modifier::BOLD),
        ));
    }
    line1.push(Span::raw(" "));
    line1.push(status_span(row.status));
    if row.partial_merged {
        line1.push(Span::styled(" 部分已合", Style::default().fg(FG_MUTED)));
    }

    let repos_label = row
        .repos
        .iter()
        .map(|r| r.short_repo.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let mut line2 = vec![
        Span::styled("      ", Style::default()),
        Span::styled(
            truncate_chars(&row.summary, 36),
            Style::default().fg(FG_MUTED),
        ),
        Span::styled(format!("  ({repos_label})"), Style::default().fg(FG_MUTED)),
    ];
    if row.total_dirty > 0 {
        line2.push(Span::styled(
            format!("  dirty:{}", row.total_dirty),
            Style::default()
                .fg(COLOR_DIRTY)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let p =
        Paragraph::new(vec![Line::from(line1), Line::from(line2)]).style(Style::default().bg(bg));
    frame.render_widget(p, rect);
}

fn render_branch_detail(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Right;
    let block = panel_block(" 涉及仓与 Worktree（l/→ 切换焦点，x 安全删除） ", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(branch_row) = app.selected_branch_row().cloned() else {
        frame.render_widget(
            Paragraph::new("  (请选择左侧分支)").style(Style::default().fg(FG_MUTED)),
            inner,
        );
        return;
    };
    if inner.height < 4 {
        return;
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let rel_text = if branch_row.release.is_empty() {
        "未定版本".to_string()
    } else {
        branch_row.release.clone()
    };
    let header_lines = vec![
        Line::from(vec![
            Span::styled(" 分支: ", Style::default().fg(FG_MUTED)),
            Span::styled(
                branch_row.branch.clone(),
                Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
            ),
            Span::styled("   版本: ", Style::default().fg(FG_MUTED)),
            Span::styled(
                rel_text,
                Style::default()
                    .fg(COLOR_RELEASE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            status_span(branch_row.status),
        ]),
        Line::from(vec![
            Span::styled(" 摘要: ", Style::default().fg(FG_MUTED)),
            Span::styled(branch_row.summary.clone(), Style::default().fg(FG_PRIMARY)),
        ]),
    ];
    frame.render_widget(Paragraph::new(header_lines), sections[0]);

    render_repo_cards(frame, app, &branch_row.repos, sections[1], focused);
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
    let card_h: u16 = 6;
    let visible = (area.height / card_h).max(1) as usize;
    app.right_scroll = adjust_scroll(app.right_scroll, app.right_selected, visible);

    for (slot, (idx, card)) in cards
        .iter()
        .enumerate()
        .skip(app.right_scroll)
        .take(visible)
        .enumerate()
    {
        let y = area.y.saturating_add((slot as u16) * card_h);
        let h = card_h.min(area.y.saturating_add(area.height).saturating_sub(y));
        if h < 3 {
            break;
        }
        let rect = Rect::new(area.x, y, area.width, h);
        let selected = idx == app.right_selected;
        render_single_repo_card(frame, card, &app.current_machine, rect, selected, focused);
        app.click_regions.right_cards.push((rect, idx));
    }
}

fn render_single_repo_card(
    frame: &mut Frame<'_>,
    card: &RepoCard,
    current_machine: &str,
    rect: Rect,
    selected: bool,
    focused: bool,
) {
    let border_color = if selected && focused {
        BORDER_FOCUS
    } else if selected {
        COLOR_ACTIVE
    } else {
        BORDER_DIM
    };
    let bg = if selected && focused {
        BG_SELECTED
    } else {
        BG_BASE
    };
    let prefix = if selected && focused { "▶ " } else { "" };
    let title = if card.short_repo != card.repo {
        format!(" {prefix}{} ({}) ", card.repo, card.short_repo)
    } else {
        format!(" {prefix}{} ", card.repo)
    };
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(if selected { BORDER_FOCUS } else { FG_PRIMARY })
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(bg));

    let mut lines = Vec::new();
    let mr_display = if card.mr.is_empty() {
        "-".to_string()
    } else {
        card.mr.clone()
    };
    let mut meta_spans = vec![
        status_span(card.status),
        Span::styled("  MR: ", Style::default().fg(FG_MUTED)),
        Span::styled(
            truncate_chars(&mr_display, 48),
            Style::default().fg(FG_PRIMARY),
        ),
    ];
    if !card.notes.is_empty() {
        meta_spans.push(Span::styled(
            format!("  备注: {}", truncate_chars(&card.notes, 20)),
            Style::default().fg(FG_MUTED),
        ));
    }
    lines.push(Line::from(meta_spans));

    if card.machines.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (无本地 worktree 记录)",
            Style::default().fg(FG_MUTED),
        )));
    } else {
        for m in card.machines.iter().take(3) {
            let local_tag = if m.machine == current_machine {
                " [本机]"
            } else {
                ""
            };
            let wt_tag = if m.is_main_wt { "[主仓]" } else { "[linked]" };
            let mut spans = vec![
                Span::styled(
                    format!("  {}{local_tag} ", m.machine),
                    Style::default()
                        .fg(if m.machine == current_machine {
                            COLOR_ACTIVE
                        } else {
                            FG_PRIMARY
                        })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{wt_tag} "), Style::default().fg(FG_MUTED)),
                Span::styled(
                    truncate_chars(&m.worktree, 32),
                    Style::default().fg(FG_PRIMARY),
                ),
            ];
            if !m.head.is_empty() {
                spans.push(Span::styled(
                    format!(" @{}", m.head),
                    Style::default().fg(FG_MUTED),
                ));
            }
            if m.dirty > 0 {
                spans.push(Span::styled(
                    format!(" dirty:{}", m.dirty),
                    Style::default()
                        .fg(COLOR_DIRTY)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

fn render_audit_list(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let block = panel_block(
        &format!(" 巡检发现：残留与闲置 ({}) ", app.audit_rows.len()),
        true,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = app.audit_rows.clone();
    if rows.is_empty() || inner.height < 2 {
        frame.render_widget(
            Paragraph::new("  (干净！无已合入残留或超期闲置 worktree)")
                .style(Style::default().fg(COLOR_READY)),
            inner,
        );
        return;
    }

    let item_h: u16 = 2;
    let visible = (inner.height / item_h).max(1) as usize;
    app.left_scroll = adjust_scroll(app.left_scroll, app.left_selected, visible);

    for (slot, (idx, row)) in rows
        .iter()
        .enumerate()
        .skip(app.left_scroll)
        .take(visible)
        .enumerate()
    {
        let y = inner.y.saturating_add((slot as u16) * item_h);
        let rect = Rect::new(inner.x, y, inner.width, item_h);
        let selected = idx == app.left_selected;
        render_audit_item(frame, row, rect, selected);
        app.click_regions.left_items.push((rect, idx));
    }
}

fn render_audit_item(frame: &mut Frame<'_>, row: &AuditRow, rect: Rect, selected: bool) {
    let bg = if selected { BG_SELECTED } else { BG_PANEL };
    let badge = match row.kind {
        AuditKind::Leftover => Span::styled(
            "[残留] ",
            Style::default()
                .fg(COLOR_DANGER)
                .add_modifier(Modifier::BOLD),
        ),
        AuditKind::Stale { idle_days } => Span::styled(
            format!("[闲置{idle_days}d] "),
            Style::default()
                .fg(COLOR_DIRTY)
                .add_modifier(Modifier::BOLD),
        ),
    };
    let line1 = Line::from(vec![
        Span::styled(
            if selected { "▶ " } else { "  " },
            Style::default().fg(BORDER_FOCUS),
        ),
        badge,
        Span::styled(
            format!("{}::{}", row.short_repo, row.branch),
            Style::default().fg(FG_PRIMARY).add_modifier(if selected {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        ),
    ]);
    let mut line2 = vec![
        Span::styled(
            format!("    {}  ", row.machine),
            Style::default().fg(COLOR_ACTIVE),
        ),
        Span::styled(
            truncate_chars(&row.worktree, 34),
            Style::default().fg(FG_MUTED),
        ),
    ];
    if row.dirty > 0 {
        line2.push(Span::styled(
            format!("  dirty:{}", row.dirty),
            Style::default()
                .fg(COLOR_DIRTY)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(
        Paragraph::new(vec![line1, Line::from(line2)]).style(Style::default().bg(bg)),
        rect,
    );
}

fn render_audit_detail(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let block = panel_block(" 巡检详情（按 x 安全删除本机 linked worktree） ", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6), Constraint::Min(4)])
        .split(inner);

    let mut summary_lines = vec![Line::from(Span::styled(
        "各机器 Worktree 统计：",
        Style::default()
            .fg(COLOR_ACTIVE)
            .add_modifier(Modifier::BOLD),
    ))];
    if app.audit_summary.is_empty() {
        summary_lines.push(Line::from(Span::styled(
            "  (无记录)",
            Style::default().fg(FG_MUTED),
        )));
    } else {
        for (m, c) in &app.audit_summary {
            summary_lines.push(Line::from(format!(
                "  {m}: 总计 {}（linked {}，主仓 {}）",
                c.total, c.linked, c.main
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(summary_lines).style(Style::default().fg(FG_PRIMARY)),
        sections[0],
    );

    if let Some(row) = app.selected_audit_row() {
        let abs = resolve_worktree_abs(&app.workspace_root, &row.worktree);
        let kind_text = match row.kind {
            AuditKind::Leftover => format!("已合入/归档残留 ({})", row.status.as_str()),
            AuditKind::Stale { idle_days } => format!("超期闲置 {idle_days} 天未提交"),
        };
        let detail_lines = vec![
            Line::from(vec![
                Span::styled("类型: ", Style::default().fg(FG_MUTED)),
                Span::styled(kind_text, Style::default().fg(COLOR_DIRTY)),
            ]),
            Line::from(vec![
                Span::styled("仓库: ", Style::default().fg(FG_MUTED)),
                Span::styled(row.repo.clone(), Style::default().fg(FG_PRIMARY)),
            ]),
            Line::from(vec![
                Span::styled("分支: ", Style::default().fg(FG_MUTED)),
                Span::styled(row.branch.clone(), Style::default().fg(FG_PRIMARY)),
            ]),
            Line::from(vec![
                Span::styled("机器: ", Style::default().fg(FG_MUTED)),
                Span::styled(row.machine.clone(), Style::default().fg(COLOR_ACTIVE)),
            ]),
            Line::from(vec![
                Span::styled("路径: ", Style::default().fg(FG_MUTED)),
                Span::styled(
                    abs.to_string_lossy().into_owned(),
                    Style::default().fg(FG_PRIMARY),
                ),
            ]),
            Line::from(vec![
                Span::styled("脏文件数: ", Style::default().fg(FG_MUTED)),
                Span::styled(
                    row.dirty.to_string(),
                    Style::default().fg(if row.dirty > 0 {
                        COLOR_DIRTY
                    } else {
                        COLOR_READY
                    }),
                ),
            ]),
        ];
        let detail_block = Block::default()
            .title(" 选中条目 ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(BORDER_DIM))
            .style(Style::default().bg(BG_BASE));
        frame.render_widget(
            Paragraph::new(detail_lines)
                .wrap(Wrap { trim: false })
                .block(detail_block),
            sections[1],
        );
    }
}

fn keycap_spans(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (idx, (key, label)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .fg(COLOR_DIRTY)
                .bg(BG_KEYCAP)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {label}"),
            Style::default().fg(FG_PRIMARY),
        ));
    }
    Line::from(spans)
}

fn render_footer(frame: &mut Frame<'_>, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let toast_line = match &app.toast {
        Some(t) => {
            let color = match t.level {
                ToastLevel::Info => COLOR_ACTIVE,
                ToastLevel::Success => COLOR_READY,
                ToastLevel::Warn => COLOR_DIRTY,
                ToastLevel::Error => COLOR_DANGER,
            };
            Line::from(Span::styled(
                format!(" {}", t.message),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))
        }
        None => Line::from(Span::styled(
            " 点击或按 h/l 切换左右栏，右栏选中仓或 Audit 页可按 x 安全删除 worktree",
            Style::default().fg(FG_MUTED),
        )),
    };
    let row1 = keycap_spans(&[
        ("j/k", "移动"),
        ("h/l", "切栏"),
        ("Tab", "切页"),
        ("/", "搜索"),
        ("Space", "勾选发版"),
        ("c", "复制清单"),
        ("v", "定版本"),
        ("e", "改摘要"),
    ]);
    let row2 = keycap_spans(&[
        ("r", "切 ready"),
        ("d", "归档"),
        ("o", "开 MR"),
        ("y", "复制路径"),
        ("x", "删除 worktree"),
        ("s", "同步"),
        ("p", "推拉"),
        ("q", "退出"),
    ]);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER_DIM))
        .style(Style::default().bg(BG_PANEL));
    frame.render_widget(
        Paragraph::new(vec![toast_line, row1, row2]).block(block),
        area,
    );
}

fn render_modal(frame: &mut Frame<'_>, modal: &Modal, area: Rect) {
    match modal {
        Modal::EditRelease { branch, input } => {
            let popup = centered_rect(60, 7, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::from(vec![
                    Span::styled("分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(branch.clone(), Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::styled("目标版本: ", Style::default().fg(COLOR_RELEASE)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "Enter 保存（留空清除）  |  Ctrl+U 清空  |  Esc 取消",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(" 设置目标版本号 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(COLOR_RELEASE))
                .style(Style::default().bg(BG_MODAL));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::EditSummary { branch, input } => {
            let popup = centered_rect(68, 7, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::from(vec![
                    Span::styled("分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(branch.clone(), Style::default().fg(FG_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::styled("摘要: ", Style::default().fg(COLOR_ACTIVE)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "Enter 保存  |  Ctrl+U 清空  |  Esc 取消",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(" 编辑分支摘要 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER_FOCUS))
                .style(Style::default().bg(BG_MODAL));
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
            let border = if *dirty > 0 {
                COLOR_DANGER
            } else {
                COLOR_DIRTY
            };
            let warn_line = if *dirty > 0 {
                Line::from(Span::styled(
                    format!("⚠ 警告：检测到 dirty:{dirty} 个未提交改动，将强制删除且不可恢复！"),
                    Style::default()
                        .fg(COLOR_DANGER)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::styled(
                    "工作区干净 (dirty:0)，将执行 git worktree remove。",
                    Style::default().fg(COLOR_READY),
                ))
            };
            let prompt = if *dirty > 0 {
                "请严格输入 DELETE 并按回车确认: "
            } else {
                "请输入 y 并按回车确认删除: "
            };
            let lines = vec![
                Line::from(vec![
                    Span::styled("仓库 / 分支: ", Style::default().fg(FG_MUTED)),
                    Span::styled(
                        format!("{repo}  ::  {branch}"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("所在机器: ", Style::default().fg(FG_MUTED)),
                    Span::styled(machine.clone(), Style::default().fg(COLOR_ACTIVE)),
                ]),
                Line::from(vec![
                    Span::styled("完整路径: ", Style::default().fg(FG_MUTED)),
                    Span::styled(
                        worktree_abs.to_string_lossy().into_owned(),
                        Style::default().fg(FG_PRIMARY),
                    ),
                ]),
                Line::from(""),
                warn_line,
                Line::from(""),
                Line::from(vec![
                    Span::styled(prompt, Style::default().fg(COLOR_DIRTY)),
                    Span::styled(
                        format!("{input}█"),
                        Style::default().fg(FG_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "Enter 确认  |  Esc 取消（输入不匹配将自动取消）",
                    Style::default().fg(FG_MUTED),
                )),
            ];
            let block = Block::default()
                .title(" 安全删除 Worktree 二次确认 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border))
                .style(Style::default().bg(BG_MODAL));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(block),
                popup,
            );
        }
    }
}

fn panel_block(title: &str, focused: bool) -> Block<'static> {
    let border_color = if focused { BORDER_FOCUS } else { BORDER_DIM };
    Block::default()
        .title(Span::styled(
            title.to_string(),
            Style::default()
                .fg(if focused { BORDER_FOCUS } else { FG_MUTED })
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(BG_PANEL))
}

fn status_span(status: Status) -> Span<'static> {
    match status {
        Status::Ready => Span::styled(
            "● ready",
            Style::default()
                .fg(COLOR_READY)
                .add_modifier(Modifier::BOLD),
        ),
        Status::Active => Span::styled("● active", Style::default().fg(COLOR_ACTIVE)),
        Status::Merged => Span::styled("✓ merged", Style::default().fg(FG_MUTED)),
        Status::Archived => Span::styled("■ archived", Style::default().fg(FG_MUTED)),
    }
}

fn adjust_scroll(scroll: usize, selected: usize, visible: usize) -> usize {
    if visible == 0 {
        return 0;
    }
    if selected < scroll {
        selected
    } else if selected >= scroll + visible {
        selected + 1 - visible
    } else {
        scroll
    }
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let w = (area.width * percent_x / 100).max(20).min(area.width);
    let h = height.min(area.height);
    let x = area.x.saturating_add(area.width.saturating_sub(w) / 2);
    let y = area.y.saturating_add(area.height.saturating_sub(h) / 2);
    Rect::new(x, y, w, h)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let head: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}
