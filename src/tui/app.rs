// INPUT: Ledger 数据模型、键盘与鼠标事件、工作区根路径与当前机器标识。
// OUTPUT: 无头可测的 TUI 状态机 App、视图模型、模态框状态与外部副作用指令 AppEffect。
// POS: TUI 状态与业务逻辑层，完全解耦终端渲染，便于单元测试覆盖全部交互与安全守卫。

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::audit::{build_audit_report, MachineSummary};
use crate::git::{resolve_worktree_abs, validate_worktree_delete};
use crate::model::{
    now_iso, save_ledger, short_repo_name, version_sort_key, Entry, Ledger, MachineState, Status,
};
use crate::update::UpdateNotice;

const DEFAULT_AUDIT_STALE_DAYS: i64 = 14;
const MAX_UNDO_STEPS: usize = 20;

/// Top-level navigation tabs in the TUI dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Active,
    Audit,
    Done,
}

impl Tab {
    pub fn all() -> [Self; 3] {
        [Self::Active, Self::Audit, Self::Done]
    }

    pub fn next(self) -> Self {
        match self {
            Self::Active => Self::Audit,
            Self::Audit => Self::Done,
            Self::Done => Self::Active,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Active => Self::Done,
            Self::Audit => Self::Active,
            Self::Done => Self::Audit,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Audit => "Audit",
            Self::Done => "Done",
        }
    }
}

/// Active focus panel in the split layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Left,
    Right,
}

/// Severity level for bottom toast messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warn,
    Error,
}

/// Short transient status message rendered in the footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub level: ToastLevel,
    pub message: String,
}

/// Modal dialog state for editing or confirmed deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    EditRelease {
        branch: String,
        input: String,
    },
    EditSummary {
        branch: String,
        input: String,
    },
    EditNotes {
        branch: String,
        input: String,
    },
    ConfirmDeleteWorktree {
        repo: String,
        branch: String,
        machine: String,
        worktree_rel: String,
        worktree_abs: PathBuf,
        dirty: usize,
        is_main_wt: bool,
        input: String,
    },
}

/// Side-effect commands returned by `App` for the terminal runner to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEffect {
    Quit,
    CopyToClipboard {
        text: String,
        success_msg: String,
    },
    OpenUrl(String),
    RunSync,
    RunPullPush,
    DeleteWorktree {
        repo: String,
        branch: String,
        machine: String,
        worktree_abs: PathBuf,
        is_main_wt: bool,
        force: bool,
    },
}

/// Per-machine checkout metadata displayed inside a repository card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineRow {
    pub machine: String,
    pub worktree: String,
    pub head: String,
    pub dirty: usize,
    pub is_main_wt: bool,
    pub last_commit_at: String,
    pub last_seen_at: String,
}

/// Repository card shown in the right panel for the selected branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoCard {
    pub entry_id: String,
    pub repo: String,
    pub short_repo: String,
    pub branch: String,
    pub status: Status,
    pub release: String,
    pub released_in: String,
    pub mr: String,
    pub summary: String,
    pub auto_summary: String,
    pub notes: String,
    pub machines: Vec<MachineRow>,
}

/// Aggregated branch row shown in the left panel for Active / Done tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRow {
    pub branch: String,
    pub release: String,
    pub summary: String,
    pub notes: String,
    pub status: Status,
    pub partial_merged: bool,
    pub total_dirty: usize,
    pub repos: Vec<RepoCard>,
}

/// Classification of an audit finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditKind {
    Leftover,
    Stale { idle_days: i64 },
}

/// Flattened audit finding rendered in the Audit tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    pub kind: AuditKind,
    pub machine: String,
    pub repo: String,
    pub short_repo: String,
    pub branch: String,
    pub status: Status,
    pub release: String,
    pub worktree: String,
    pub dirty: usize,
    pub is_main_wt: bool,
    pub last_commit_at: String,
}

/// Clickable terminal rectangles recorded during each render pass.
#[derive(Debug, Default, Clone)]
pub struct ClickRegions {
    pub tabs: Vec<(Rect, Tab)>,
    pub left_panel: Rect,
    pub right_panel: Rect,
    pub left_items: Vec<(Rect, usize)>,
    pub right_cards: Vec<(Rect, usize)>,
}

/// Pure TUI application state machine.
#[derive(Debug)]
pub struct App {
    pub ledger: Ledger,
    pub data_path: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub current_machine: String,
    pub tab: Tab,
    pub focus: Focus,
    pub left_selected: usize,
    pub right_selected: usize,
    pub left_scroll: usize,
    pub right_scroll: usize,
    pub searching: bool,
    pub search_query: String,
    pub picked: BTreeSet<String>,
    pub modal: Option<Modal>,
    pub toast: Option<Toast>,
    pub undo_stack: Vec<(String, Ledger)>,
    pub click_regions: ClickRegions,
    pub active_rows: Vec<BranchRow>,
    pub done_rows: Vec<BranchRow>,
    pub audit_rows: Vec<AuditRow>,
    pub audit_summary: BTreeMap<String, MachineSummary>,
    pub update_notice: UpdateNotice,
}

impl App {
    pub fn new(
        ledger: Ledger,
        data_path: Option<PathBuf>,
        workspace_root: PathBuf,
        current_machine: String,
    ) -> Self {
        let mut app = Self {
            ledger,
            data_path,
            workspace_root,
            current_machine,
            tab: Tab::Active,
            focus: Focus::Left,
            left_selected: 0,
            right_selected: 0,
            left_scroll: 0,
            right_scroll: 0,
            searching: false,
            search_query: String::new(),
            picked: BTreeSet::new(),
            modal: None,
            toast: None,
            undo_stack: Vec::new(),
            click_regions: ClickRegions::default(),
            active_rows: Vec::new(),
            done_rows: Vec::new(),
            audit_rows: Vec::new(),
            audit_summary: BTreeMap::new(),
            update_notice: UpdateNotice::None,
        };
        app.rebuild_views();
        app
    }

    /// Replace ledger after sync/pull and refresh derived view lists.
    pub fn reload_ledger(&mut self, ledger: Ledger) {
        self.ledger = ledger;
        self.rebuild_views();
    }

    pub fn set_toast(&mut self, level: ToastLevel, message: impl Into<String>) {
        self.toast = Some(Toast {
            level,
            message: message.into(),
        });
    }

    /// Recompute Active, Done, and Audit views from `self.ledger` and `self.search_query`.
    pub fn rebuild_views(&mut self) {
        let query = self.search_query.trim().to_ascii_lowercase();
        let (active, done) = build_branch_rows(&self.ledger, &query);
        self.active_rows = active;
        self.done_rows = done;

        if let Ok(report) =
            build_audit_report(&self.ledger, DEFAULT_AUDIT_STALE_DAYS, None, false, None)
        {
            self.audit_summary = report.summary_by_machine;
            self.audit_rows = build_audit_rows(
                &report.merged_leftovers,
                &report.stale_worktrees,
                &self.ledger.repo_aliases,
                &query,
            );
        } else {
            self.audit_summary.clear();
            self.audit_rows.clear();
        }
        self.clamp_selections();
    }

    pub fn current_branch_rows(&self) -> &[BranchRow] {
        match self.tab {
            Tab::Active => &self.active_rows,
            Tab::Done => &self.done_rows,
            Tab::Audit => &[],
        }
    }

    pub fn left_len(&self) -> usize {
        match self.tab {
            Tab::Active => self.active_rows.len(),
            Tab::Audit => self.audit_rows.len(),
            Tab::Done => self.done_rows.len(),
        }
    }

    pub fn selected_branch_row(&self) -> Option<&BranchRow> {
        self.current_branch_rows().get(self.left_selected)
    }

    pub fn selected_repo_card(&self) -> Option<&RepoCard> {
        self.selected_branch_row()
            .and_then(|row| row.repos.get(self.right_selected))
    }

    pub fn selected_audit_row(&self) -> Option<&AuditRow> {
        if self.tab == Tab::Audit {
            self.audit_rows.get(self.left_selected)
        } else {
            None
        }
    }

    fn clamp_selections(&mut self) {
        let left_len = self.left_len();
        if left_len == 0 {
            self.left_selected = 0;
            self.left_scroll = 0;
        } else if self.left_selected >= left_len {
            self.left_selected = left_len - 1;
        }

        let right_len = self
            .selected_branch_row()
            .map(|r| r.repos.len())
            .unwrap_or(0);
        if right_len == 0 {
            self.right_selected = 0;
            self.right_scroll = 0;
        } else if self.right_selected >= right_len {
            self.right_selected = right_len - 1;
        }
    }

    pub fn switch_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.focus = Focus::Left;
            self.left_selected = 0;
            self.right_selected = 0;
            self.left_scroll = 0;
            self.right_scroll = 0;
            self.clamp_selections();
        }
    }

    /// Handle a single keyboard event and return an optional side-effect command.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<AppEffect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(AppEffect::Quit);
        }
        if self.modal.is_some() {
            return self.handle_modal_key(key);
        }
        if self.searching {
            self.handle_search_key(key);
            return None;
        }
        self.handle_normal_key(key)
    }

    /// Handle mouse clicks and scroll wheel events using the recorded `click_regions`.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> Option<AppEffect> {
        if self.modal.is_some() {
            return None;
        }
        let col = mouse.column;
        let row = mouse.row;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.handle_left_click(col, row);
            }
            MouseEventKind::ScrollUp => {
                if rect_contains(self.click_regions.right_panel, col, row) && self.tab != Tab::Audit
                {
                    self.focus = Focus::Right;
                } else {
                    self.focus = Focus::Left;
                }
                self.move_up();
            }
            MouseEventKind::ScrollDown => {
                if rect_contains(self.click_regions.right_panel, col, row) && self.tab != Tab::Audit
                {
                    self.focus = Focus::Right;
                } else {
                    self.focus = Focus::Left;
                }
                self.move_down();
            }
            _ => {}
        }
        None
    }

    fn handle_left_click(&mut self, col: u16, row: u16) {
        for &(rect, tab) in &self.click_regions.tabs {
            if rect_contains(rect, col, row) {
                self.searching = false;
                self.switch_tab(tab);
                return;
            }
        }
        for &(rect, idx) in &self.click_regions.left_items {
            if rect_contains(rect, col, row) {
                self.focus = Focus::Left;
                if self.left_selected != idx {
                    self.left_selected = idx;
                    self.right_selected = 0;
                    self.right_scroll = 0;
                }
                self.clamp_selections();
                return;
            }
        }
        for &(rect, idx) in &self.click_regions.right_cards {
            if rect_contains(rect, col, row) {
                self.focus = Focus::Right;
                self.right_selected = idx;
                self.clamp_selections();
                return;
            }
        }
        if rect_contains(self.click_regions.left_panel, col, row) {
            self.focus = Focus::Left;
        } else if rect_contains(self.click_regions.right_panel, col, row) && self.tab != Tab::Audit
        {
            self.focus = Focus::Right;
            self.clamp_selections();
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.searching = false;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search_query.clear();
                self.rebuild_views();
            }
            KeyCode::Backspace => {
                self.search_query.pop();
                self.rebuild_views();
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.search_query.push(c);
                self.rebuild_views();
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> Option<AppEffect> {
        match key.code {
            KeyCode::Esc => {
                self.modal = None;
                self.set_toast(ToastLevel::Info, "已取消操作");
                None
            }
            KeyCode::Enter => self.confirm_modal(),
            KeyCode::Backspace => {
                if let Some(input) = self.modal_input_mut() {
                    input.pop();
                }
                None
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(input) = self.modal_input_mut() {
                    input.clear();
                }
                None
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if let Some(input) = self.modal_input_mut() {
                    input.push(c);
                }
                None
            }
            _ => None,
        }
    }

    fn modal_input_mut(&mut self) -> Option<&mut String> {
        match self.modal.as_mut()? {
            Modal::EditRelease { input, .. }
            | Modal::EditSummary { input, .. }
            | Modal::EditNotes { input, .. }
            | Modal::ConfirmDeleteWorktree { input, .. } => Some(input),
        }
    }

    fn confirm_modal(&mut self) -> Option<AppEffect> {
        let modal = self.modal.take()?;
        match modal {
            Modal::EditRelease { branch, input } => {
                self.apply_branch_release(&branch, input.trim());
                None
            }
            Modal::EditSummary { branch, input } => {
                self.apply_branch_summary(&branch, input.trim());
                None
            }
            Modal::EditNotes { branch, input } => {
                self.apply_branch_notes(&branch, input.trim());
                None
            }
            Modal::ConfirmDeleteWorktree {
                repo,
                branch,
                machine,
                worktree_abs,
                dirty,
                is_main_wt,
                input,
                ..
            } => {
                let trimmed = input.trim();
                let confirmed = if dirty > 0 {
                    trimmed == "DELETE"
                } else {
                    trimmed.eq_ignore_ascii_case("y")
                };
                if !confirmed {
                    let msg = if dirty > 0 {
                        "脏目录需严格输入 DELETE，已取消删除"
                    } else {
                        "确认口令不匹配（需输入 y），已取消删除"
                    };
                    self.set_toast(ToastLevel::Warn, msg);
                    return None;
                }
                Some(AppEffect::DeleteWorktree {
                    repo,
                    branch,
                    machine,
                    worktree_abs,
                    is_main_wt,
                    force: dirty > 0,
                })
            }
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Option<AppEffect> {
        match key.code {
            KeyCode::Char('q') => Some(AppEffect::Quit),
            KeyCode::Esc if !self.search_query.is_empty() => {
                self.search_query.clear();
                self.rebuild_views();
                self.set_toast(ToastLevel::Info, "已清除搜索过滤");
                None
            }
            KeyCode::Char('1') => {
                self.switch_tab(Tab::Active);
                None
            }
            KeyCode::Char('2') => {
                self.switch_tab(Tab::Audit);
                None
            }
            KeyCode::Char('3') => {
                self.switch_tab(Tab::Done);
                None
            }
            KeyCode::Tab => {
                self.switch_tab(self.tab.next());
                None
            }
            KeyCode::BackTab => {
                self.switch_tab(self.tab.prev());
                None
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.move_down();
                None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.move_up();
                None
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.focus = Focus::Left;
                None
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if self.tab != Tab::Audit {
                    self.focus = Focus::Right;
                    self.clamp_selections();
                }
                None
            }
            KeyCode::Char('/') => {
                self.searching = true;
                None
            }
            KeyCode::Char(' ') => {
                self.toggle_pick_current();
                None
            }
            KeyCode::Char('c') => self.action_copy_picked(),
            KeyCode::Char('v') => {
                self.open_edit_release();
                None
            }
            KeyCode::Char('e') => {
                self.open_edit_summary();
                None
            }
            KeyCode::Char('n') => {
                if matches!(self.tab, Tab::Active | Tab::Done) {
                    self.open_edit_notes();
                }
                None
            }
            KeyCode::Char('r') => {
                if self.tab == Tab::Done {
                    self.reopen_current();
                } else {
                    self.toggle_ready_current();
                }
                None
            }
            KeyCode::Char('d') => {
                self.mark_done_current();
                None
            }
            KeyCode::Char('z') => {
                self.undo_last();
                None
            }
            KeyCode::Char('o') => self.action_open_mr(),
            KeyCode::Char('y') => self.action_copy_worktree_path(),
            KeyCode::Char('s') | KeyCode::Char('R') | KeyCode::F(5) => Some(AppEffect::RunSync),
            KeyCode::Char('p') => Some(AppEffect::RunPullPush),
            KeyCode::Char('x') => {
                self.try_open_delete_modal();
                None
            }
            _ => None,
        }
    }

    fn move_down(&mut self) {
        match self.focus {
            Focus::Left => {
                let len = self.left_len();
                if len > 0 && self.left_selected + 1 < len {
                    self.left_selected += 1;
                    self.right_selected = 0;
                    self.right_scroll = 0;
                }
            }
            Focus::Right => {
                let len = self
                    .selected_branch_row()
                    .map(|r| r.repos.len())
                    .unwrap_or(0);
                if len > 0 && self.right_selected + 1 < len {
                    self.right_selected += 1;
                }
            }
        }
    }

    fn move_up(&mut self) {
        match self.focus {
            Focus::Left => {
                if self.left_selected > 0 {
                    self.left_selected -= 1;
                    self.right_selected = 0;
                    self.right_scroll = 0;
                }
            }
            Focus::Right => {
                if self.right_selected > 0 {
                    self.right_selected -= 1;
                }
            }
        }
    }

    fn active_branch_name(&self) -> Option<String> {
        match self.tab {
            Tab::Audit => self.selected_audit_row().map(|r| r.branch.clone()),
            Tab::Active | Tab::Done => self.selected_branch_row().map(|r| r.branch.clone()),
        }
    }

    fn toggle_pick_current(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        if self.picked.contains(&branch) {
            self.picked.remove(&branch);
            self.set_toast(ToastLevel::Info, format!("已取消勾选：{branch}"));
        } else {
            self.picked.insert(branch.clone());
            self.set_toast(
                ToastLevel::Success,
                format!("已勾选：{branch}（共 {} 个）", self.picked.len()),
            );
        }
    }

    /// Build a human-readable Markdown checklist for all picked branches.
    pub fn format_picked_release_list(&self) -> Option<String> {
        if self.picked.is_empty() {
            return None;
        }
        let mut lines = vec![format!("发版清单（共 {} 个分支）：", self.picked.len())];
        for branch in &self.picked {
            let entries: Vec<&Entry> = self
                .ledger
                .entries
                .iter()
                .filter(|e| e.branch == *branch)
                .collect();
            let release = entries
                .iter()
                .find_map(|e| (!e.release.is_empty()).then_some(e.release.as_str()))
                .unwrap_or("未定版本");
            let repos: BTreeSet<&str> = entries
                .iter()
                .map(|e| short_repo_name(&e.repo, &self.ledger.repo_aliases))
                .collect();
            let repos_str = repos.into_iter().collect::<Vec<_>>().join(", ");
            let summary = first_summary(&entries);
            let mrs: Vec<&str> = entries
                .iter()
                .map(|e| e.mr.trim())
                .filter(|m| !m.is_empty())
                .collect();
            let mr_suffix = if mrs.is_empty() {
                String::new()
            } else {
                format!(" [MR: {}]", mrs.join(", "))
            };
            lines.push(format!(
                "- [{release}] `{branch}` ({repos_str}) — {summary}{mr_suffix}"
            ));
        }
        Some(lines.join("\n"))
    }

    fn action_copy_picked(&mut self) -> Option<AppEffect> {
        let Some(text) = self.format_picked_release_list() else {
            self.set_toast(ToastLevel::Warn, "尚未勾选任何分支（按 Space 勾选）");
            return None;
        };
        Some(AppEffect::CopyToClipboard {
            text,
            success_msg: format!("已复制 {} 个分支的发版清单到剪贴板", self.picked.len()),
        })
    }

    fn open_edit_release(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let current = self
            .ledger
            .entries
            .iter()
            .find(|e| e.branch == branch && !e.release.is_empty())
            .map(|e| e.release.clone())
            .unwrap_or_default();
        self.modal = Some(Modal::EditRelease {
            branch,
            input: current,
        });
    }

    fn open_edit_summary(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let current = self
            .ledger
            .entries
            .iter()
            .find(|e| e.branch == branch && !e.summary.is_empty())
            .map(|e| e.summary.clone())
            .unwrap_or_default();
        self.modal = Some(Modal::EditSummary {
            branch,
            input: current,
        });
    }

    fn open_edit_notes(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let current = self
            .ledger
            .entries
            .iter()
            .find_map(|e| {
                if e.branch == branch {
                    let trimmed = e.notes.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        self.modal = Some(Modal::EditNotes {
            branch,
            input: current,
        });
    }

    fn persist_ledger(&mut self) -> bool {
        let Some(path) = self.data_path.clone() else {
            return true;
        };
        match save_ledger(&path, &mut self.ledger) {
            Ok(_) => true,
            Err(err) => {
                self.set_toast(ToastLevel::Error, format!("保存台账失败：{err}"));
                false
            }
        }
    }

    fn push_undo(&mut self, desc: impl Into<String>, snapshot: Ledger) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            let overflow = self.undo_stack.len() + 1 - MAX_UNDO_STEPS;
            self.undo_stack.drain(..overflow);
        }
        self.undo_stack.push((desc.into(), snapshot));
    }

    fn commit_ledger_mutation(&mut self, undo_desc: String, prev: Ledger) -> bool {
        if self.persist_ledger() {
            self.push_undo(undo_desc, prev);
            self.rebuild_views();
            true
        } else {
            self.ledger = prev;
            false
        }
    }

    fn undo_last(&mut self) {
        let Some((desc, prev_ledger)) = self.undo_stack.pop() else {
            self.set_toast(ToastLevel::Warn, "暂无可撤回操作");
            return;
        };
        let current = std::mem::replace(&mut self.ledger, prev_ledger);
        if self.persist_ledger() {
            self.rebuild_views();
            self.set_toast(ToastLevel::Success, format!("已撤回：{desc}"));
        } else {
            let prev_ledger = std::mem::replace(&mut self.ledger, current);
            self.undo_stack.push((desc, prev_ledger));
        }
    }

    fn mutate_branch_entries(
        &mut self,
        branch: &str,
        undo_desc: String,
        mut update: impl FnMut(&mut Entry),
    ) -> bool {
        let prev = self.ledger.clone();
        let ts = now_iso();
        let mut count = 0usize;
        for entry in &mut self.ledger.entries {
            if entry.branch == branch {
                update(entry);
                entry.updated_at.clone_from(&ts);
                count += 1;
            }
        }
        if count == 0 {
            return false;
        }
        self.ledger.updated_at = ts;
        self.commit_ledger_mutation(undo_desc, prev)
    }

    fn apply_branch_release(&mut self, branch: &str, release: &str) {
        if self.mutate_branch_entries(branch, format!("定版本 {branch}"), |e| {
            e.release = release.to_string();
        }) {
            let label = if release.is_empty() {
                "已清空目标版本".to_string()
            } else {
                format!("目标版本已设为 {release}")
            };
            self.set_toast(ToastLevel::Success, format!("{branch}：{label}"));
        }
    }

    fn apply_branch_summary(&mut self, branch: &str, summary: &str) {
        if self.mutate_branch_entries(branch, format!("改摘要 {branch}"), |e| {
            e.summary = summary.to_string();
        }) {
            self.set_toast(ToastLevel::Success, format!("已更新摘要：{branch}"));
        }
    }

    fn apply_branch_notes(&mut self, branch: &str, notes: &str) {
        if self.mutate_branch_entries(branch, format!("改备注 {branch}"), |e| {
            e.notes = notes.to_string();
        }) {
            let msg = if notes.is_empty() {
                format!("已清空备注：{branch}")
            } else {
                format!("已更新备注：{branch}")
            };
            self.set_toast(ToastLevel::Success, msg);
        }
    }

    fn toggle_ready_current(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let has_ready = self
            .ledger
            .entries
            .iter()
            .any(|e| e.branch == branch && e.status == Status::Ready);
        let has_open = self
            .ledger
            .entries
            .iter()
            .any(|e| e.branch == branch && e.status.is_open());
        let target = if has_ready {
            Status::Active
        } else {
            Status::Ready
        };
        let prev = self.ledger.clone();
        let ts = now_iso();
        let mut count = 0usize;
        for entry in &mut self.ledger.entries {
            if entry.branch == branch && (!has_open || entry.status.is_open()) {
                entry.status = target;
                entry.manual_status = true;
                entry.updated_at = ts.clone();
                count += 1;
            }
        }
        if count == 0 {
            return;
        }
        self.ledger.updated_at = ts;
        if self.commit_ledger_mutation(format!("切换 ready {branch}"), prev) {
            self.set_toast(
                ToastLevel::Success,
                format!("{branch} 状态 -> {}", target.as_str()),
            );
        }
    }

    fn mark_done_current(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let all_merged = self
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == branch)
            .all(|e| e.status == Status::Merged);
        let target = if all_merged {
            Status::Archived
        } else {
            Status::Merged
        };
        let prev = self.ledger.clone();
        let ts = now_iso();
        let mut count = 0usize;
        for entry in &mut self.ledger.entries {
            if entry.branch == branch {
                entry.status = target;
                entry.manual_status = true;
                entry.updated_at = ts.clone();
                count += 1;
            }
        }
        if count == 0 {
            return;
        }
        self.ledger.updated_at = ts;
        if self.commit_ledger_mutation(format!("归档 {branch}"), prev) {
            self.set_toast(
                ToastLevel::Success,
                format!("已标记 {branch} -> {}", target.as_str()),
            );
        }
    }

    fn reopen_current(&mut self) {
        let Some(branch) = self.active_branch_name() else {
            return;
        };
        let prev = self.ledger.clone();
        let ts = now_iso();
        let mut count = 0usize;
        for entry in &mut self.ledger.entries {
            if entry.branch == branch {
                entry.status = Status::Active;
                entry.manual_status = true;
                entry.updated_at = ts.clone();
                count += 1;
            }
        }
        if count == 0 {
            return;
        }
        self.ledger.updated_at = ts;
        if self.commit_ledger_mutation(format!("放回活跃 {branch}"), prev) {
            self.set_toast(ToastLevel::Success, format!("已放回活跃：{branch}"));
        }
    }

    fn action_open_mr(&mut self) -> Option<AppEffect> {
        let mr = match (self.tab, self.focus) {
            (Tab::Audit, _) => {
                let row = self.selected_audit_row()?;
                self.ledger
                    .entries
                    .iter()
                    .find(|e| e.repo == row.repo && e.branch == row.branch)
                    .map(|e| e.mr.trim().to_string())
                    .unwrap_or_default()
            }
            (_, Focus::Right) => self
                .selected_repo_card()
                .map(|c| c.mr.trim().to_string())
                .unwrap_or_default(),
            (_, Focus::Left) => self
                .selected_branch_row()
                .and_then(|b| {
                    b.repos
                        .iter()
                        .find(|c| !c.mr.trim().is_empty())
                        .map(|c| c.mr.trim().to_string())
                })
                .unwrap_or_default(),
        };
        if mr.is_empty() {
            self.set_toast(ToastLevel::Warn, "当前选中项暂未配置 MR 链接");
            return None;
        }
        if !mr.starts_with("http://") && !mr.starts_with("https://") {
            self.set_toast(ToastLevel::Warn, format!("MR 链接不是有效 URL：{mr}"));
            return None;
        }
        Some(AppEffect::OpenUrl(mr))
    }

    fn action_copy_worktree_path(&mut self) -> Option<AppEffect> {
        let wt_rel = match (self.tab, self.focus) {
            (Tab::Audit, _) => self.selected_audit_row().map(|r| r.worktree.clone()),
            (_, Focus::Right) => self
                .selected_repo_card()
                .and_then(|c| pick_machine_for_card(c, &self.current_machine))
                .map(|m| m.worktree.clone()),
            (_, Focus::Left) => self.selected_branch_row().and_then(|b| {
                b.repos
                    .iter()
                    .find_map(|c| {
                        c.machines
                            .iter()
                            .find(|m| m.machine == self.current_machine && !m.worktree.is_empty())
                    })
                    .or_else(|| {
                        b.repos
                            .iter()
                            .find_map(|c| c.machines.iter().find(|m| !m.worktree.is_empty()))
                    })
                    .map(|m| m.worktree.clone())
            }),
        };
        let Some(rel) = wt_rel.filter(|s| !s.is_empty()) else {
            self.set_toast(ToastLevel::Warn, "当前选中项无 worktree 路径");
            return None;
        };
        let abs = resolve_worktree_abs(&self.workspace_root, &rel);
        let text = abs.to_string_lossy().into_owned();
        Some(AppEffect::CopyToClipboard {
            success_msg: format!("已复制路径：{text}"),
            text,
        })
    }

    fn try_open_delete_modal(&mut self) {
        let target = match self.tab {
            Tab::Audit => self.selected_audit_row().map(|r| {
                (
                    r.repo.clone(),
                    r.branch.clone(),
                    r.machine.clone(),
                    r.worktree.clone(),
                    r.dirty,
                    r.is_main_wt,
                )
            }),
            Tab::Active | Tab::Done => {
                if self.focus != Focus::Right {
                    self.set_toast(
                        ToastLevel::Warn,
                        "请先按 l / → 切换到右栏选中具体仓，再按 x 删除 worktree",
                    );
                    return;
                }
                let Some(card) = self.selected_repo_card() else {
                    self.set_toast(ToastLevel::Warn, "当前未选中任何仓库卡片");
                    return;
                };
                let Some(m) = pick_machine_for_card(card, &self.current_machine) else {
                    self.set_toast(ToastLevel::Warn, "该仓当前无 worktree 记录");
                    return;
                };
                Some((
                    card.repo.clone(),
                    card.branch.clone(),
                    m.machine.clone(),
                    m.worktree.clone(),
                    m.dirty,
                    m.is_main_wt,
                ))
            }
        };

        let Some((repo, branch, machine, worktree_rel, dirty, is_main_wt)) = target else {
            self.set_toast(ToastLevel::Warn, "当前无可删除的 worktree 记录");
            return;
        };
        let worktree_abs = resolve_worktree_abs(&self.workspace_root, &worktree_rel);
        if let Err(err) =
            validate_worktree_delete(&self.current_machine, &machine, is_main_wt, &worktree_abs)
        {
            self.set_toast(ToastLevel::Error, err.to_string());
            return;
        }
        self.modal = Some(Modal::ConfirmDeleteWorktree {
            repo,
            branch,
            machine,
            worktree_rel,
            worktree_abs,
            dirty,
            is_main_wt,
            input: String::new(),
        });
    }
}

fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

fn pick_machine_for_card<'a>(card: &'a RepoCard, current_machine: &str) -> Option<&'a MachineRow> {
    card.machines
        .iter()
        .find(|m| m.machine == current_machine)
        .or_else(|| card.machines.first())
}

fn infer_is_main_wt(entry: &Entry, state: &MachineState) -> bool {
    state
        .is_main_wt
        .unwrap_or_else(|| !entry.repo.is_empty() && state.worktree == entry.repo)
}

fn first_summary(items: &[&Entry]) -> String {
    for e in items {
        if !e.summary.trim().is_empty() {
            return e.summary.trim().to_string();
        }
    }
    for e in items {
        if !e.auto_summary.trim().is_empty() {
            return e.auto_summary.trim().to_string();
        }
    }
    "-".to_string()
}

fn first_notes(items: &[&Entry]) -> String {
    items
        .iter()
        .find_map(|e| {
            let trimmed = e.notes.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_default()
}

fn closed_version(items: &[&Entry]) -> String {
    let mut rels: Vec<&str> = items
        .iter()
        .map(|e| e.release.as_str())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !rels.is_empty() {
        rels.sort_by_key(|v| version_sort_key(v));
        return rels.pop().unwrap_or_default().to_string();
    }
    let mut rel_ins: Vec<&str> = items
        .iter()
        .map(|e| e.released_in.as_str())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !rel_ins.is_empty() {
        rel_ins.sort_by_key(|v| version_sort_key(v));
        return rel_ins.pop().unwrap_or_default().to_string();
    }
    String::new()
}

fn build_repo_card(entry: &Entry, aliases: &BTreeMap<String, String>) -> RepoCard {
    let machines = entry
        .machines
        .iter()
        .map(|(m_id, st)| MachineRow {
            machine: m_id.clone(),
            worktree: st.worktree.clone(),
            head: st.head.clone(),
            dirty: st.dirty,
            is_main_wt: infer_is_main_wt(entry, st),
            last_commit_at: st.last_commit_at.clone(),
            last_seen_at: st.last_seen_at.clone(),
        })
        .collect();
    RepoCard {
        entry_id: entry.id.clone(),
        repo: entry.repo.clone(),
        short_repo: short_repo_name(&entry.repo, aliases).to_string(),
        branch: entry.branch.clone(),
        status: entry.status,
        release: entry.release.clone(),
        released_in: entry.released_in.clone(),
        mr: entry.mr.clone(),
        summary: entry.summary.clone(),
        auto_summary: entry.auto_summary.clone(),
        notes: entry.notes.clone(),
        machines,
    }
}

fn matches_branch_query(row: &BranchRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if row.branch.to_ascii_lowercase().contains(query)
        || row.summary.to_ascii_lowercase().contains(query)
        || row.notes.to_ascii_lowercase().contains(query)
        || row.release.to_ascii_lowercase().contains(query)
    {
        return true;
    }
    row.repos.iter().any(|c| {
        c.repo.to_ascii_lowercase().contains(query)
            || c.short_repo.to_ascii_lowercase().contains(query)
            || c.mr.to_ascii_lowercase().contains(query)
            || c.notes.to_ascii_lowercase().contains(query)
            || c.machines
                .iter()
                .any(|m| m.machine.to_ascii_lowercase().contains(query))
    })
}

fn build_branch_rows(ledger: &Ledger, query: &str) -> (Vec<BranchRow>, Vec<BranchRow>) {
    let mut by_branch: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for entry in &ledger.entries {
        by_branch
            .entry(entry.branch.clone())
            .or_default()
            .push(entry);
    }

    let mut active = Vec::new();
    let mut done = Vec::new();

    for (branch, mut items) in by_branch {
        items.sort_by(|a, b| a.repo.cmp(&b.repo));
        let open_items: Vec<&Entry> = items
            .iter()
            .copied()
            .filter(|e| e.status.is_open())
            .collect();
        let is_open_group = !open_items.is_empty();
        let release = if is_open_group {
            let mut rels: Vec<&str> = open_items
                .iter()
                .filter(|e| !e.release.is_empty())
                .map(|e| e.release.as_str())
                .collect();
            rels.sort_by_key(|v| version_sort_key(v));
            rels.into_iter().next().unwrap_or_default().to_string()
        } else {
            closed_version(&items)
        };
        let status = if is_open_group {
            if open_items.iter().any(|e| e.status == Status::Ready) {
                Status::Ready
            } else {
                Status::Active
            }
        } else if items.iter().all(|e| e.status == Status::Archived) {
            Status::Archived
        } else {
            Status::Merged
        };
        let partial_merged = is_open_group && items.iter().any(|e| e.status == Status::Merged);
        let total_dirty: usize = items
            .iter()
            .flat_map(|e| e.machines.values())
            .map(|m| m.dirty)
            .sum();
        let repos: Vec<RepoCard> = items
            .iter()
            .map(|e| build_repo_card(e, &ledger.repo_aliases))
            .collect();

        let row = BranchRow {
            branch,
            release,
            summary: first_summary(&items),
            notes: first_notes(&items),
            status,
            partial_merged,
            total_dirty,
            repos,
        };
        if !matches_branch_query(&row, query) {
            continue;
        }
        if is_open_group {
            active.push(row);
        } else {
            done.push(row);
        }
    }

    active.sort_by(|a, b| {
        let a_has = if a.release.is_empty() { 1u8 } else { 0u8 };
        let b_has = if b.release.is_empty() { 1u8 } else { 0u8 };
        (a_has, version_sort_key(&a.release), &a.branch).cmp(&(
            b_has,
            version_sort_key(&b.release),
            &b.branch,
        ))
    });

    done.sort_by(|a, b| {
        let a_has = if a.release.is_empty() { 1u8 } else { 0u8 };
        let b_has = if b.release.is_empty() { 1u8 } else { 0u8 };
        (a_has, Reverse(version_sort_key(&a.release)), &a.branch).cmp(&(
            b_has,
            Reverse(version_sort_key(&b.release)),
            &b.branch,
        ))
    });

    (active, done)
}

fn build_audit_rows(
    leftovers: &[crate::audit::LeftoverItem],
    stales: &[crate::audit::StaleItem],
    aliases: &BTreeMap<String, String>,
    query: &str,
) -> Vec<AuditRow> {
    let mut rows = Vec::with_capacity(leftovers.len() + stales.len());
    for item in leftovers {
        rows.push(AuditRow {
            kind: AuditKind::Leftover,
            machine: item.machine.clone(),
            repo: item.repo.clone(),
            short_repo: short_repo_name(&item.repo, aliases).to_string(),
            branch: item.branch.clone(),
            status: item.status,
            release: item.release.clone(),
            worktree: item.worktree.clone(),
            dirty: item.dirty,
            is_main_wt: item.is_main_wt,
            last_commit_at: String::new(),
        });
    }
    for item in stales {
        rows.push(AuditRow {
            kind: AuditKind::Stale {
                idle_days: item.idle_days,
            },
            machine: item.machine.clone(),
            repo: item.repo.clone(),
            short_repo: short_repo_name(&item.repo, aliases).to_string(),
            branch: item.branch.clone(),
            status: item.status,
            release: String::new(),
            worktree: item.worktree.clone(),
            dirty: item.dirty,
            is_main_wt: item.is_main_wt,
            last_commit_at: item.last_commit_at.clone(),
        });
    }
    if query.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|r| {
            r.branch.to_ascii_lowercase().contains(query)
                || r.repo.to_ascii_lowercase().contains(query)
                || r.short_repo.to_ascii_lowercase().contains(query)
                || r.machine.to_ascii_lowercase().contains(query)
                || r.worktree.to_ascii_lowercase().contains(query)
                || r.release.to_ascii_lowercase().contains(query)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
    }

    fn sample_ledger(ws: &std::path::Path) -> Ledger {
        fs::create_dir_all(ws.join("api")).unwrap();
        fs::create_dir_all(ws.join("api-wt-login")).unwrap();
        fs::create_dir_all(ws.join("web-wt-login")).unwrap();
        fs::create_dir_all(ws.join("api-wt-old")).unwrap();

        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");
        ledger.repo_aliases = BTreeMap::from([
            ("service_api".to_string(), "API".to_string()),
            ("web_client".to_string(), "Web".to_string()),
        ]);

        let mut e1 = Entry::new("service_api", "feature/login", "2026-06-01T12:00:00+00:00");
        e1.release = "1.2.0".to_string();
        e1.summary = "登录重构".to_string();
        e1.mr = "https://example.com/mr/1".to_string();
        e1.machines.insert(
            "host-a".to_string(),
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
        e2.mr = "https://example.com/mr/2".to_string();
        e2.machines.insert(
            "host-a".to_string(),
            MachineState {
                worktree: "web-wt-login".to_string(),
                head: "bbb2222".to_string(),
                dirty: 3,
                is_main_wt: Some(false),
                last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
                last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        let mut e3 = Entry::new(
            "service_api",
            "feature/main-only",
            "2026-06-01T12:00:00+00:00",
        );
        e3.summary = "主仓开发".to_string();
        e3.machines.insert(
            "host-a".to_string(),
            MachineState {
                worktree: "api".to_string(),
                head: "ccc3333".to_string(),
                dirty: 0,
                is_main_wt: Some(true),
                last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
                last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        let mut e4 = Entry::new(
            "service_api",
            "feature/remote-only",
            "2026-06-01T12:00:00+00:00",
        );
        e4.machines.insert(
            "host-b".to_string(),
            MachineState {
                worktree: "api-wt-login".to_string(),
                head: "ddd4444".to_string(),
                dirty: 0,
                is_main_wt: Some(false),
                last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
                last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        let mut e5 = Entry::new("service_api", "fix/old-done", "2025-01-01T12:00:00+00:00");
        e5.status = Status::Merged;
        e5.release = "1.0.0".to_string();
        e5.machines.insert(
            "host-a".to_string(),
            MachineState {
                worktree: "api-wt-old".to_string(),
                head: "eee5555".to_string(),
                dirty: 0,
                is_main_wt: Some(false),
                last_commit_at: "2025-01-01T12:00:00+00:00".to_string(),
                last_seen_at: "2025-01-01T12:00:00+00:00".to_string(),
                ..MachineState::default()
            },
        );

        ledger.entries = vec![e1, e2, e3, e4, e5];
        ledger
    }

    #[test]
    fn tab_switching_and_focus_navigation() {
        let tmp = TempDir::new().unwrap();
        let mut app = App::new(
            sample_ledger(tmp.path()),
            None,
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        assert_eq!(app.tab, Tab::Active);
        assert_eq!(app.focus, Focus::Left);
        assert_eq!(app.selected_branch_row().unwrap().branch, "feature/login");

        // Switch focus to Right and select second repo card (`web_client`).
        app.handle_key(key(KeyCode::Char('l')));
        assert_eq!(app.focus, Focus::Right);
        assert_eq!(app.selected_repo_card().unwrap().repo, "service_api");
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.selected_repo_card().unwrap().repo, "web_client");

        // Open MR in right pane targets `web_client`'s MR.
        let eff = app.handle_key(key(KeyCode::Char('o')));
        assert_eq!(
            eff,
            Some(AppEffect::OpenUrl("https://example.com/mr/2".to_string()))
        );

        // Tab cycling: Active -> Audit -> Done -> Active
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.tab, Tab::Audit);
        assert_eq!(app.focus, Focus::Left);
        assert!(!app.audit_rows.is_empty());

        app.handle_key(key(KeyCode::Char('3')));
        assert_eq!(app.tab, Tab::Done);
        assert_eq!(app.done_rows.len(), 1);
        assert_eq!(app.done_rows[0].branch, "fix/old-done");

        app.handle_key(key(KeyCode::Char('1')));
        assert_eq!(app.tab, Tab::Active);
    }

    #[test]
    fn search_filtering_and_release_pick_list() {
        let tmp = TempDir::new().unwrap();
        let mut app = App::new(
            sample_ledger(tmp.path()),
            None,
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // Enter search mode and filter by Chinese summary.
        app.handle_key(key(KeyCode::Char('/')));
        assert!(app.searching);
        type_text(&mut app, "主仓");
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.searching);
        assert_eq!(app.active_rows.len(), 1);
        assert_eq!(app.active_rows[0].branch, "feature/main-only");

        // Esc outside search clears query.
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.search_query, "");
        assert_eq!(app.active_rows.len(), 3);

        // Pick first branch (`feature/login`) and copy release list.
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.picked.contains("feature/login"));
        let eff = app.handle_key(key(KeyCode::Char('c')));
        match eff {
            Some(AppEffect::CopyToClipboard { text, .. }) => {
                assert!(text.contains("发版清单（共 1 个分支）"));
                assert!(text.contains("[1.2.0] `feature/login` (API, Web) — 登录重构"));
            }
            other => panic!("expected CopyToClipboard, got {other:?}"),
        }
    }

    #[test]
    fn edit_release_summary_ready_and_done_updates_ledger() {
        let tmp = TempDir::new().unwrap();
        let data_path = tmp.path().join("branches.json");
        let mut app = App::new(
            sample_ledger(tmp.path()),
            Some(data_path.clone()),
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // Edit release (`v`) -> set to `2.0.0`
        app.handle_key(key(KeyCode::Char('v')));
        assert!(matches!(app.modal, Some(Modal::EditRelease { .. })));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, "2.0.0");
        app.handle_key(key(KeyCode::Enter));
        assert!(app.modal.is_none());
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.release == "2.0.0"));
        assert!(data_path.exists());
        assert!(tmp.path().join("BRANCHES.md").exists());

        // Edit summary (`e`)
        app.handle_key(key(KeyCode::Char('e')));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, "新摘要");
        app.handle_key(key(KeyCode::Enter));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.summary == "新摘要"));

        // Toggle ready (`r`) sets `manual_status = true`
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Ready && e.manual_status));

        // Toggle back to active (`r`)
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Active && e.manual_status));

        // Mark done (`d`) moves branch from Active to Done
        app.handle_key(key(KeyCode::Char('d')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Merged && e.manual_status));
        assert!(!app.active_rows.iter().any(|r| r.branch == "feature/login"));
        assert!(app.done_rows.iter().any(|r| r.branch == "feature/login"));
    }

    #[test]
    fn delete_guards_enforce_main_remote_clean_and_dirty_confirmations() {
        let tmp = TempDir::new().unwrap();
        let mut app = App::new(
            sample_ledger(tmp.path()),
            None,
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // 1. Pressing `x` on Left pane in Active tab is rejected.
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.modal.is_none());
        assert_eq!(app.toast.as_ref().unwrap().level, ToastLevel::Warn);

        // 2. Clean linked worktree (`service_api` of `feature/login`): wrong input cancels, `y` confirms.
        app.handle_key(key(KeyCode::Char('l')));
        app.handle_key(key(KeyCode::Char('x')));
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmDeleteWorktree { dirty: 0, .. })
        ));
        type_text(&mut app, "n");
        let rejected = app.handle_key(key(KeyCode::Enter));
        assert!(rejected.is_none());
        assert!(app.modal.is_none());

        app.handle_key(key(KeyCode::Char('x')));
        type_text(&mut app, "Y");
        let confirmed = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            confirmed,
            Some(AppEffect::DeleteWorktree { force: false, .. })
        ));

        // 3. Dirty linked worktree (`web_client` of `feature/login`, dirty: 3): `y` and `delete` rejected, `DELETE` confirms.
        app.handle_key(key(KeyCode::Char('j')));
        app.handle_key(key(KeyCode::Char('x')));
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmDeleteWorktree { dirty: 3, .. })
        ));
        type_text(&mut app, "delete");
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());

        app.handle_key(key(KeyCode::Char('x')));
        type_text(&mut app, "DELETE");
        let confirmed_dirty = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            confirmed_dirty,
            Some(AppEffect::DeleteWorktree { force: true, .. })
        ));

        // 4. Main worktree (`feature/main-only`) is rejected before opening modal.
        app.handle_key(key(KeyCode::Char('h')));
        let main_idx = app
            .active_rows
            .iter()
            .position(|r| r.branch == "feature/main-only")
            .unwrap();
        app.left_selected = main_idx;
        app.right_selected = 0;
        app.handle_key(key(KeyCode::Char('l')));
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.modal.is_none());
        assert!(app.toast.as_ref().unwrap().message.contains("主仓目录禁止"));

        // 5. Remote machine worktree (`feature/remote-only` on `host-b`) is rejected before opening modal.
        app.handle_key(key(KeyCode::Char('h')));
        let remote_idx = app
            .active_rows
            .iter()
            .position(|r| r.branch == "feature/remote-only")
            .unwrap();
        app.left_selected = remote_idx;
        app.right_selected = 0;
        app.handle_key(key(KeyCode::Char('l')));
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.modal.is_none());
        assert!(app
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("远端机器 host-b"));
    }

    #[test]
    fn undo_restores_done_and_chained_mutations_and_handles_empty_stack() {
        let tmp = TempDir::new().unwrap();
        let data_path = tmp.path().join("branches.json");
        let mut app = App::new(
            sample_ledger(tmp.path()),
            Some(data_path.clone()),
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // 1. Empty undo stack shows safe toast without altering ledger.
        app.handle_key(key(KeyCode::Char('z')));
        assert_eq!(app.toast.as_ref().unwrap().level, ToastLevel::Warn);
        assert!(app
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("暂无可撤回操作"));

        // 2. Chain mutations: set release (`v`) -> edit summary (`e`) -> toggle ready (`r`) -> mark done (`d`).
        app.handle_key(key(KeyCode::Char('v')));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, "2.5.0");
        app.handle_key(key(KeyCode::Enter));

        app.handle_key(key(KeyCode::Char('e')));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, "临时摘要");
        app.handle_key(key(KeyCode::Enter));

        app.handle_key(key(KeyCode::Char('r')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Ready && e.manual_status));

        app.handle_key(key(KeyCode::Char('d')));
        assert!(!app.active_rows.iter().any(|r| r.branch == "feature/login"));
        assert!(app.done_rows.iter().any(|r| r.branch == "feature/login"));

        // 3. Undo `d` -> restored to Active (Ready) both in memory and on disk.
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app.toast.as_ref().unwrap().message.contains("已撤回："));
        assert!(app.active_rows.iter().any(|r| r.branch == "feature/login"));
        assert!(!app.done_rows.iter().any(|r| r.branch == "feature/login"));
        let disk_after_undo_d = crate::model::load_ledger(&data_path).unwrap();
        assert!(disk_after_undo_d
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Ready));
        let md_after_undo_d = fs::read_to_string(tmp.path().join("BRANCHES.md")).unwrap();
        assert!(md_after_undo_d.contains("2.5.0"));
        assert!(md_after_undo_d.contains("临时摘要"));

        // 4. Undo `r` -> back to Active with manual_status = false.
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.status == Status::Active && !e.manual_status));

        // 5. Undo `e` -> summary restored to "登录重构".
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.summary == "登录重构"));

        // 6. Undo `v` -> release restored to "1.2.0".
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.release == "1.2.0"));

        // 7. Stack is now empty.
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("暂无可撤回操作"));

        // 8. Undo stack caps at MAX_UNDO_STEPS (20).
        for i in 0..25 {
            app.handle_key(key(KeyCode::Char('v')));
            app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
            type_text(&mut app, &format!("1.0.{i}"));
            app.handle_key(key(KeyCode::Enter));
        }
        assert_eq!(app.undo_stack.len(), MAX_UNDO_STEPS);
    }

    #[test]
    fn reopen_in_done_tab_moves_branch_to_active_and_supports_undo() {
        let tmp = TempDir::new().unwrap();
        let data_path = tmp.path().join("branches.json");
        let mut app = App::new(
            sample_ledger(tmp.path()),
            Some(data_path.clone()),
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // Switch to Done tab where `fix/old-done` (Merged) is listed.
        app.handle_key(key(KeyCode::Char('3')));
        assert_eq!(app.tab, Tab::Done);
        assert_eq!(app.done_rows.len(), 1);
        assert_eq!(app.done_rows[0].branch, "fix/old-done");

        // Press `r` in Done tab -> reopen to Active with manual_status = true.
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("已放回活跃：fix/old-done"));
        assert!(app.done_rows.is_empty());
        assert!(app.active_rows.iter().any(|r| r.branch == "fix/old-done"));
        let disk_reopened = crate::model::load_ledger(&data_path).unwrap();
        let reopened_entry = disk_reopened
            .entries
            .iter()
            .find(|e| e.branch == "fix/old-done")
            .unwrap();
        assert_eq!(reopened_entry.status, Status::Active);
        assert!(reopened_entry.manual_status);

        // Press `z` -> undo reopen, moving branch back to Done tab (Merged).
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app.toast.as_ref().unwrap().message.contains("已撤回："));
        assert_eq!(app.done_rows.len(), 1);
        assert_eq!(app.done_rows[0].branch, "fix/old-done");
        assert!(!app.active_rows.iter().any(|r| r.branch == "fix/old-done"));
        let disk_undone = crate::model::load_ledger(&data_path).unwrap();
        let undone_entry = disk_undone
            .entries
            .iter()
            .find(|e| e.branch == "fix/old-done")
            .unwrap();
        assert_eq!(undone_entry.status, Status::Merged);
    }

    #[test]
    fn reload_shortcut_reads_external_ledger_updates_without_writing_disk() {
        let tmp = TempDir::new().unwrap();
        let data_path = tmp.path().join("branches.json");
        let mut initial = sample_ledger(tmp.path());
        save_ledger(&data_path, &mut initial).unwrap();

        let mut app = App::new(
            initial,
            Some(data_path.clone()),
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );
        assert_eq!(app.active_rows.len(), 3);

        // `s`, `R`, and `F5` all trigger the same sync/refresh effect.
        assert_eq!(
            app.handle_key(key(KeyCode::Char('s'))),
            Some(AppEffect::RunSync)
        );
        assert_eq!(
            app.handle_key(key(KeyCode::Char('R'))),
            Some(AppEffect::RunSync)
        );
        assert_eq!(app.handle_key(key(KeyCode::F(5))), Some(AppEffect::RunSync));
    }

    #[test]
    fn edit_notes_filters_search_persists_and_supports_undo() {
        let tmp = TempDir::new().unwrap();
        let data_path = tmp.path().join("branches.json");
        let mut app = App::new(
            sample_ledger(tmp.path()),
            Some(data_path.clone()),
            tmp.path().to_path_buf(),
            "host-a".to_string(),
        );

        // 1. Pressing `n` in Active opens EditNotes modal; Esc cancels without changes.
        app.handle_key(key(KeyCode::Char('n')));
        assert!(matches!(app.modal, Some(Modal::EditNotes { .. })));
        type_text(&mut app, "草稿备注");
        app.handle_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        assert!(app.selected_branch_row().unwrap().notes.is_empty());

        // 2. Pressing `n`, typing notes, and Enter batch-updates all entries and persists.
        app.handle_key(key(KeyCode::Char('n')));
        type_text(&mut app, "等待 QA 回归");
        app.handle_key(key(KeyCode::Enter));
        assert!(app.modal.is_none());
        assert_eq!(app.selected_branch_row().unwrap().notes, "等待 QA 回归");
        assert!(app
            .ledger
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.notes == "等待 QA 回归"));
        let disk = crate::model::load_ledger(&data_path).unwrap();
        assert!(disk
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.notes == "等待 QA 回归"));
        assert!(tmp.path().join("BRANCHES.md").exists());

        // 3. Search filter (`/`) matches notes (case-insensitive).
        app.handle_key(key(KeyCode::Char('/')));
        type_text(&mut app, "qa 回归");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_rows.len(), 1);
        assert_eq!(app.active_rows[0].branch, "feature/login");
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.active_rows.len(), 3);

        // 4. Pressing `n` in Done tab works and saving empty clears notes; `z` undoes step by step.
        app.handle_key(key(KeyCode::Char('3')));
        assert_eq!(app.tab, Tab::Done);
        app.handle_key(key(KeyCode::Char('n')));
        type_text(&mut app, "已验证");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.done_rows[0].notes, "已验证");

        app.handle_key(key(KeyCode::Char('n')));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.done_rows[0].notes, "");

        // Undo clearing notes in Done -> restores "已验证".
        app.handle_key(key(KeyCode::Char('z')));
        assert_eq!(app.done_rows[0].notes, "已验证");

        // Undo setting notes in Done -> restores empty.
        app.handle_key(key(KeyCode::Char('z')));
        assert_eq!(app.done_rows[0].notes, "");

        // Undo setting notes in Active -> restores empty on disk too.
        app.handle_key(key(KeyCode::Char('1')));
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app.selected_branch_row().unwrap().notes.is_empty());
        let disk_after_undo = crate::model::load_ledger(&data_path).unwrap();
        assert!(disk_after_undo
            .entries
            .iter()
            .filter(|e| e.branch == "feature/login")
            .all(|e| e.notes.is_empty()));
    }
}
