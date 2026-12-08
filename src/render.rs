// INPUT: 排序后的 Ledger 数据结构与仓库简写映射 repo_aliases。
// OUTPUT: 按分支聚合渲染的 5 列 Markdown 台账文本（含 <details> 已发版折叠区）。
// POS: 人类可读视图渲染层，生成 BRANCHES.md。

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{short_repo_name, version_sort_key, Entry, Ledger, Status};

type BranchGroup<'a> = (String, Vec<&'a Entry>);

/// Escape pipe characters and line breaks for Markdown table cells.
pub fn escape_md_cell(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('|', "\\|")
        .replace('\n', "<br>")
}

fn format_mr_cell(mr: &str) -> String {
    if mr.is_empty() {
        return "-".to_string();
    }
    if mr.starts_with("http://") || mr.starts_with("https://") {
        return format!("[MR]({})", escape_md_cell(mr));
    }
    escape_md_cell(mr)
}

fn branch_status_tags(items: &[&Entry]) -> Vec<&'static str> {
    let open_statuses: Vec<Status> = items
        .iter()
        .map(|e| e.status)
        .filter(|s| s.is_open())
        .collect();
    let mut tags = Vec::new();
    if !open_statuses.is_empty() {
        if open_statuses.contains(&Status::Ready) {
            tags.push("✅ ready");
        }
        if items.iter().any(|e| e.status == Status::Merged) {
            tags.push("部分已合");
        }
    } else if !items.is_empty() && items.iter().all(|e| e.status == Status::Archived) {
        tags.push("archived");
    }
    tags
}

fn format_group_machine_status(items: &[&Entry]) -> String {
    let mut machine_dirty: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in items {
        for (m_id, info) in &entry.machines {
            *machine_dirty.entry(m_id.as_str()).or_insert(0) += info.dirty;
        }
    }
    let machine_parts: Vec<String> = machine_dirty
        .into_iter()
        .map(|(m_id, dirty)| {
            let escaped = escape_md_cell(m_id);
            if dirty > 0 {
                format!("{escaped} (dirty:{dirty})")
            } else {
                escaped
            }
        })
        .collect();
    let machines_str = machine_parts.join(", ");
    let mut combined = Vec::new();
    if !machines_str.is_empty() {
        combined.push(machines_str);
    }
    for tag in branch_status_tags(items) {
        combined.push(tag.to_string());
    }
    if combined.is_empty() {
        "-".to_string()
    } else {
        combined.join(" · ")
    }
}

fn format_group_summary(items: &[&Entry]) -> String {
    for entry in items {
        if !entry.summary.trim().is_empty() {
            return escape_md_cell(&entry.summary);
        }
    }
    for entry in items {
        if !entry.auto_summary.trim().is_empty() {
            return escape_md_cell(&entry.auto_summary);
        }
    }
    "-".to_string()
}

fn format_group_mr(items: &[&Entry]) -> String {
    let mut seen = Vec::new();
    for entry in items {
        let mr = entry.mr.trim();
        if !mr.is_empty() && !seen.contains(&mr) {
            seen.push(mr);
        }
    }
    if seen.is_empty() {
        "-".to_string()
    } else {
        seen.into_iter()
            .map(format_mr_cell)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn render_branch_table(
    groups: &[BranchGroup<'_>],
    aliases: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut lines = vec![
        "| 分支 | 涉及仓 | 摘要 | MR | 机器 / 状态 |".to_string(),
        "| --- | --- | --- | --- | --- |".to_string(),
    ];
    for (branch, items) in groups {
        let branch_cell = format!("`{}`", escape_md_cell(branch));
        let short_repos: BTreeSet<&str> = items
            .iter()
            .filter(|e| !e.repo.is_empty())
            .map(|e| short_repo_name(&e.repo, aliases))
            .collect();
        let repos_joined = short_repos.into_iter().collect::<Vec<_>>().join(", ");
        let repos_cell = if repos_joined.is_empty() {
            "-".to_string()
        } else {
            escape_md_cell(&repos_joined)
        };
        let summary_cell = format_group_summary(items);
        let mr_cell = format_group_mr(items);
        let status_cell = format_group_machine_status(items);
        lines.push(format!(
            "| {branch_cell} | {repos_cell} | {summary_cell} | {mr_cell} | {status_cell} |"
        ));
    }
    lines
}

fn classify_branch_groups<'a>(
    entries: &'a [Entry],
) -> (
    BTreeMap<String, Vec<BranchGroup<'a>>>,
    Vec<BranchGroup<'a>>,
    Vec<BranchGroup<'a>>,
) {
    let mut by_branch: BTreeMap<String, Vec<&'a Entry>> = BTreeMap::new();
    for entry in entries {
        by_branch
            .entry(entry.branch.clone())
            .or_default()
            .push(entry);
    }
    let mut staged: BTreeMap<String, Vec<BranchGroup<'a>>> = BTreeMap::new();
    let mut wip = Vec::new();
    let mut closed = Vec::new();

    for (branch, items) in by_branch {
        let open_items: Vec<&Entry> = items
            .iter()
            .copied()
            .filter(|e| e.status.is_open())
            .collect();
        if !open_items.is_empty() {
            let mut releases: Vec<String> = open_items
                .iter()
                .filter(|e| !e.release.is_empty())
                .map(|e| e.release.clone())
                .collect();
            releases.sort_by_key(|v| version_sort_key(v));
            releases.dedup();
            if let Some(first_rel) = releases.into_iter().next() {
                staged.entry(first_rel).or_default().push((branch, items));
            } else {
                wip.push((branch, items));
            }
        } else {
            closed.push((branch, items));
        }
    }
    (staged, wip, closed)
}

fn closed_group_version(items: &[&Entry]) -> String {
    let mut releases: Vec<&str> = items
        .iter()
        .map(|e| e.release.as_str())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !releases.is_empty() {
        releases.sort_by_key(|v| version_sort_key(v));
        return releases.pop().unwrap_or_default().to_string();
    }
    let mut released_ins: Vec<&str> = items
        .iter()
        .map(|e| e.released_in.as_str())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !released_ins.is_empty() {
        released_ins.sort_by_key(|v| version_sort_key(v));
        return released_ins.pop().unwrap_or_default().to_string();
    }
    String::new()
}

fn render_staged_section(
    staged: &BTreeMap<String, Vec<BranchGroup<'_>>>,
    aliases: &BTreeMap<String, String>,
) -> Vec<String> {
    if staged.is_empty() {
        return vec!["_暂无记录_".to_string()];
    }
    let mut keys: Vec<&String> = staged.keys().collect();
    keys.sort_by_key(|v| version_sort_key(v));

    let mut lines = Vec::new();
    for release in keys {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("### {}", escape_md_cell(release)));
        lines.push(String::new());
        lines.extend(render_branch_table(&staged[release], aliases));
    }
    lines
}

fn render_closed_section(
    closed: &[BranchGroup<'_>],
    aliases: &BTreeMap<String, String>,
) -> Vec<String> {
    if closed.is_empty() {
        return vec!["_暂无记录_".to_string()];
    }
    let mut by_ver: BTreeMap<String, Vec<BranchGroup<'_>>> = BTreeMap::new();
    let mut no_ver = Vec::new();
    for (branch, items) in closed {
        let ver = closed_group_version(items);
        if ver.is_empty() {
            no_ver.push((branch.clone(), items.clone()));
        } else {
            by_ver
                .entry(ver)
                .or_default()
                .push((branch.clone(), items.clone()));
        }
    }
    let mut ver_keys: Vec<&String> = by_ver.keys().collect();
    ver_keys.sort_by_key(|a| std::cmp::Reverse(version_sort_key(a)));

    let mut lines = vec![
        "<details>".to_string(),
        format!("<summary>点击展开（共 {} 个分支）</summary>", closed.len()),
        String::new(),
    ];
    for ver in ver_keys {
        lines.push(format!("### {}", escape_md_cell(ver)));
        lines.push(String::new());
        lines.extend(render_branch_table(&by_ver[ver], aliases));
        lines.push(String::new());
    }
    if !no_ver.is_empty() {
        lines.push("### 已合入主干 / 已归档".to_string());
        lines.push(String::new());
        lines.extend(render_branch_table(&no_ver, aliases));
        lines.push(String::new());
    }
    lines.push("</details>".to_string());
    lines
}

/// Render the complete `BRANCHES.md` document for `ledger`.
pub fn render_markdown(ledger: &Ledger) -> String {
    let mut entries = ledger.entries.clone();
    entries.sort_by(|a, b| (&a.repo, &a.branch).cmp(&(&b.repo, &b.branch)));

    let (staged, wip, closed) = classify_branch_groups(&entries);
    let staged_count: usize = staged.values().map(Vec::len).sum();
    let updated_at = if ledger.updated_at.is_empty() {
        "-"
    } else {
        &ledger.updated_at
    };

    let mut lines = vec![
        "# 分支与 Worktree 台账".to_string(),
        String::new(),
        "> 自动生成，请勿手改；修改请用 `wt-ledger` 或编辑 `branches.json` 后运行 `wt-ledger render`"
            .to_string(),
        String::new(),
        format!("- 最后更新：{updated_at}"),
        format!(
            "- 概览：待发版 {staged_count} | 开发中 {} | 已发版/归档 {}",
            wip.len(),
            closed.len()
        ),
        String::new(),
        "## 待发版（按目标版本）".to_string(),
        String::new(),
    ];
    lines.extend(render_staged_section(&staged, &ledger.repo_aliases));
    lines.push(String::new());
    lines.push("## 开发中（未定版本）".to_string());
    lines.push(String::new());
    if wip.is_empty() {
        lines.push("_暂无记录_".to_string());
    } else {
        lines.extend(render_branch_table(&wip, &ledger.repo_aliases));
    }
    lines.push(String::new());
    lines.push("## 已发版 / 已合入（按版本号）".to_string());
    lines.push(String::new());
    lines.extend(render_closed_section(&closed, &ledger.repo_aliases));
    lines.push(String::new());
    lines.join("\n")
}
