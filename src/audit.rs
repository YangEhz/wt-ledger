// INPUT: Ledger 数据结构、查询过滤条件与巡检参数（stale_days / machine / include_main）。
// OUTPUT: list 过滤与对齐表格输出，以及只读 audit 报告（文本与 JSON 结构）。
// POS: 查询与只读巡检层，支撑 list / audit 子命令且不修改任何台账文件。

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use chrono::{DateTime, FixedOffset, Local};
use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use crate::model::{parse_iso_datetime, sort_entries, Entry, Ledger, MachineState, Status};

/// Filter parameters for the `list` subcommand.
#[derive(Debug, Default)]
pub struct ListFilter<'a> {
    pub release: Option<&'a str>,
    pub status: Option<Status>,
    pub repo: Option<&'a str>,
    pub machine: Option<&'a str>,
}

/// Filter and sort entries matching all provided criteria.
pub fn filter_entries(entries: &[Entry], filter: &ListFilter<'_>) -> Vec<Entry> {
    let mut result: Vec<Entry> = entries
        .iter()
        .filter(|e| {
            filter.release.is_none_or(|r| e.release == r)
                && filter.status.is_none_or(|s| e.status == s)
                && filter.repo.is_none_or(|r| e.repo == r)
                && filter.machine.is_none_or(|m| e.machines.contains_key(m))
        })
        .cloned()
        .collect();
    sort_entries(&mut result);
    result
}

fn pad_cell(text: &str, width: usize) -> String {
    let w = UnicodeWidthStr::width(text);
    let pad = width.saturating_sub(w);
    format!("{text}{}", " ".repeat(pad))
}

fn format_aligned_table(headers: &[&str], rows: &[Vec<String>], sep: &str) -> String {
    let cols = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| UnicodeWidthStr::width(*h)).collect();
    for row in rows {
        for i in 0..cols {
            let w = UnicodeWidthStr::width(row[i].as_str());
            if w > widths[i] {
                widths[i] = w;
            }
        }
    }
    let header_line = (0..cols)
        .map(|i| pad_cell(headers[i], widths[i]))
        .collect::<Vec<_>>()
        .join(sep);
    let sep_line = (0..cols)
        .map(|i| "-".repeat(widths[i]))
        .collect::<Vec<_>>()
        .join(sep);
    let mut lines = vec![header_line, sep_line];
    for row in rows {
        let line = (0..cols)
            .map(|i| pad_cell(&row[i], widths[i]))
            .collect::<Vec<_>>()
            .join(sep);
        lines.push(line);
    }
    lines.join("\n")
}

/// Format entries as a compact CLI table for `list`.
pub fn format_cli_table(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return "(无匹配记录)".to_string();
    }
    let headers = ["REPO", "BRANCH", "STATUS", "RELEASE", "MACHINES", "SUMMARY"];
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|e| {
            let release = if e.release.is_empty() {
                "-".to_string()
            } else {
                e.release.clone()
            };
            let machines = if e.machines.is_empty() {
                "-".to_string()
            } else {
                e.machines
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let raw_summary = if !e.summary.is_empty() {
                e.summary.as_str()
            } else {
                e.auto_summary.as_str()
            };
            let summary = if raw_summary.is_empty() {
                "-".to_string()
            } else {
                raw_summary.replace('\n', " ")
            };
            vec![
                e.repo.clone(),
                e.branch.clone(),
                e.status.as_str().to_string(),
                release,
                machines,
                summary,
            ]
        })
        .collect();
    format_aligned_table(&headers, &rows, "  ")
}

/// Per-machine worktree counts in `AuditReport`.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct MachineSummary {
    pub total: usize,
    pub linked: usize,
    pub main: usize,
}

/// Merged or archived entry that still has a local worktree checked out.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LeftoverItem {
    pub machine: String,
    pub repo: String,
    pub branch: String,
    pub status: Status,
    pub release: String,
    pub worktree: String,
    pub dirty: usize,
    pub is_main_wt: bool,
}

/// Active/ready entry whose worktree has not received a commit beyond `stale_days`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StaleItem {
    pub machine: String,
    pub idle_days: i64,
    pub repo: String,
    pub branch: String,
    pub status: Status,
    pub worktree: String,
    pub dirty: usize,
    pub last_commit_at: String,
    pub last_seen_at: String,
    pub is_main_wt: bool,
}

/// Structured output of `audit`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AuditReport {
    pub stale_days: i64,
    pub summary_by_machine: BTreeMap<String, MachineSummary>,
    pub merged_leftovers: Vec<LeftoverItem>,
    pub stale_worktrees: Vec<StaleItem>,
}

fn entry_is_main_wt(entry: &Entry, state: &MachineState) -> bool {
    if let Some(flag) = state.is_main_wt {
        return flag;
    }
    !entry.repo.is_empty() && state.worktree == entry.repo
}

fn make_stale_item(
    entry: &Entry,
    m_id: &str,
    state: &MachineState,
    is_main: bool,
    stale_days: i64,
    ref_now: DateTime<FixedOffset>,
) -> Option<StaleItem> {
    let ts_str = if !state.last_commit_at.is_empty() {
        state.last_commit_at.as_str()
    } else {
        state.last_seen_at.as_str()
    };
    let dt = parse_iso_datetime(ts_str)?;
    let idle_days = (ref_now - dt).num_days().max(0);
    if idle_days <= stale_days {
        return None;
    }
    Some(StaleItem {
        machine: m_id.to_string(),
        idle_days,
        repo: entry.repo.clone(),
        branch: entry.branch.clone(),
        status: entry.status,
        worktree: state.worktree.clone(),
        dirty: state.dirty,
        last_commit_at: state.last_commit_at.clone(),
        last_seen_at: state.last_seen_at.clone(),
        is_main_wt: is_main,
    })
}

/// Build a read-only `AuditReport` from `ledger`.
pub fn build_audit_report(
    ledger: &Ledger,
    stale_days: i64,
    machine_filter: Option<&str>,
    include_main: bool,
    now: Option<DateTime<FixedOffset>>,
) -> Result<AuditReport> {
    if stale_days < 0 {
        bail!("--stale-days 不能为负数");
    }
    let ref_now = now.unwrap_or_else(|| Local::now().fixed_offset());
    let mut summary: BTreeMap<String, MachineSummary> = BTreeMap::new();
    if let Some(m) = machine_filter {
        summary.insert(m.to_string(), MachineSummary::default());
    }
    let mut merged_leftovers = Vec::new();
    let mut stale_worktrees = Vec::new();

    for entry in &ledger.entries {
        for (m_id, state) in &entry.machines {
            if machine_filter.is_some_and(|m| m != m_id) {
                continue;
            }
            let is_main = entry_is_main_wt(entry, state);
            let counts = summary.entry(m_id.clone()).or_default();
            counts.total += 1;
            if is_main {
                counts.main += 1;
            } else {
                counts.linked += 1;
            }
            if is_main && !include_main {
                continue;
            }
            if entry.status.is_done() {
                let release = if !entry.release.is_empty() {
                    entry.release.clone()
                } else {
                    entry.released_in.clone()
                };
                merged_leftovers.push(LeftoverItem {
                    machine: m_id.clone(),
                    repo: entry.repo.clone(),
                    branch: entry.branch.clone(),
                    status: entry.status,
                    release,
                    worktree: state.worktree.clone(),
                    dirty: state.dirty,
                    is_main_wt: is_main,
                });
            } else if entry.status.is_open() {
                if let Some(item) =
                    make_stale_item(entry, m_id, state, is_main, stale_days, ref_now)
                {
                    stale_worktrees.push(item);
                }
            }
        }
    }

    merged_leftovers
        .sort_by(|a, b| (&a.machine, &a.repo, &a.branch).cmp(&(&b.machine, &b.repo, &b.branch)));
    stale_worktrees.sort_by(|a, b| {
        (b.idle_days, &a.machine, &a.repo, &a.branch).cmp(&(
            a.idle_days,
            &b.machine,
            &b.repo,
            &b.branch,
        ))
    });

    Ok(AuditReport {
        stale_days,
        summary_by_machine: summary,
        merged_leftovers,
        stale_worktrees,
    })
}

fn format_audit_section(title: &str, headers: &[&str], rows: &[Vec<String>]) -> Vec<String> {
    if rows.is_empty() {
        return vec![String::new(), title.to_string(), "(无)".to_string()];
    }
    vec![
        String::new(),
        title.to_string(),
        format_aligned_table(headers, rows, " | "),
    ]
}

/// Format `AuditReport` into the 3-section human-readable text output.
pub fn format_audit_report(report: &AuditReport) -> String {
    let mut lines = vec!["Worktree 概览".to_string()];
    if report.summary_by_machine.is_empty() {
        lines.push("- (无记录)".to_string());
    } else {
        for (m_id, c) in &report.summary_by_machine {
            lines.push(format!(
                "- {m_id}: 总计 {}（含 linked {}，主仓 {}）",
                c.total, c.linked, c.main
            ));
        }
    }

    let leftover_rows: Vec<Vec<String>> = report
        .merged_leftovers
        .iter()
        .map(|item| {
            let status_rel = if item.release.is_empty() {
                item.status.as_str().to_string()
            } else {
                format!("{} ({})", item.status.as_str(), item.release)
            };
            vec![
                item.machine.clone(),
                item.repo.clone(),
                item.branch.clone(),
                status_rel,
                if item.worktree.is_empty() {
                    "-".to_string()
                } else {
                    item.worktree.clone()
                },
                item.dirty.to_string(),
            ]
        })
        .collect();
    lines.extend(format_audit_section(
        &format!(
            "已合入/归档但未清理（共 {} 个）",
            report.merged_leftovers.len()
        ),
        &["机器", "仓", "分支", "状态/版本", "Worktree 路径", "脏数"],
        &leftover_rows,
    ));

    let stale_rows: Vec<Vec<String>> = report
        .stale_worktrees
        .iter()
        .map(|item| {
            vec![
                item.machine.clone(),
                format!("{} 天", item.idle_days),
                item.repo.clone(),
                item.branch.clone(),
                if item.worktree.is_empty() {
                    "-".to_string()
                } else {
                    item.worktree.clone()
                },
                item.dirty.to_string(),
            ]
        })
        .collect();
    lines.extend(format_audit_section(
        &format!(
            "超 {} 天未提交（共 {} 个）",
            report.stale_days,
            report.stale_worktrees.len()
        ),
        &["机器", "闲置天数", "仓", "分支", "Worktree 路径", "脏数"],
        &stale_rows,
    ));

    lines.join("\n")
}
