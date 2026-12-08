// INPUT: 扫描到的 DiscoveredWorktree、用户通过 set/done 传入的字段，以及当前 Ledger 状态。
// OUTPUT: 更新后的 Ledger（含跨机隔离、自动合入状态推进与 manual_status 保护）。
// POS: 台账写操作核心逻辑层，承载 sync / set / done 三类状态变更。

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};

use crate::git::DiscoveredWorktree;
use crate::model::{DoneStatus, Entry, Ledger, MachineState, Status};

const DEFAULT_BRANCHES: &[&str] = &["main", "master", "develop"];

/// Resolve effective repository whitelist. `None` means scan all repositories under root.
pub fn resolve_allowed_repos(
    all_repos: bool,
    include_repos_arg: Option<&str>,
    ledger: &Ledger,
) -> Option<HashSet<String>> {
    if all_repos {
        return None;
    }
    if let Some(raw) = include_repos_arg {
        let set: HashSet<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        return Some(set);
    }
    if !ledger.include_repos.is_empty() {
        return Some(ledger.include_repos.iter().cloned().collect());
    }
    None
}

fn release_rank(val: &str) -> u8 {
    if val.is_empty() {
        0
    } else if val == "main" {
        1
    } else if val.starts_with("release/") {
        2
    } else {
        3
    }
}

fn update_entry_auto_state(entry: &mut Entry, item: &DiscoveredWorktree) {
    entry.auto_summary = item.auto_summary.clone();
    if !item.merged_auto {
        return;
    }
    entry.merged_auto = true;
    if !item.released_in.is_empty()
        && release_rank(&item.released_in) >= release_rank(&entry.released_in)
    {
        entry.released_in = item.released_in.clone();
    }
    if !entry.manual_status && entry.status == Status::Active {
        entry.status = Status::Merged;
    }
    if entry.release.is_empty() && !entry.released_in.is_empty() && entry.released_in != "main" {
        entry.release = entry.released_in.clone();
    }
}

fn is_excluded_entry(
    entry: &Entry,
    allowed_repos: Option<&HashSet<String>>,
    include_detached: bool,
) -> bool {
    if let Some(allowed) = allowed_repos {
        if !allowed.contains(&entry.repo) {
            return true;
        }
    }
    !include_detached && entry.branch.starts_with("detached@")
}

fn has_manual_metadata(entry: &Entry) -> bool {
    entry.manual_status
        || entry.status != Status::Active
        || !entry.summary.is_empty()
        || !entry.mr.is_empty()
        || !entry.release.is_empty()
        || !entry.notes.is_empty()
}

/// Merge discovered worktrees for `machine` into `ledger`, returning `(synced, removed)`.
pub fn apply_sync(
    ledger: &mut Ledger,
    discovered: &[DiscoveredWorktree],
    machine: &str,
    include_default: bool,
    timestamp: &str,
    allowed_repos: Option<&HashSet<String>>,
    include_detached: bool,
) -> (usize, usize) {
    let mut index_by_id: HashMap<String, usize> = ledger
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    let mut seen_ids = HashSet::new();
    let mut synced = 0usize;

    for item in discovered {
        let entry_id = format!("{}::{}", item.repo, item.branch);
        if DEFAULT_BRANCHES.contains(&item.branch.as_str())
            && !include_default
            && !index_by_id.contains_key(&entry_id)
        {
            continue;
        }
        seen_ids.insert(entry_id.clone());
        let idx = match index_by_id.get(&entry_id).copied() {
            Some(i) => i,
            None => {
                let new_idx = ledger.entries.len();
                ledger
                    .entries
                    .push(Entry::new(&item.repo, &item.branch, timestamp));
                index_by_id.insert(entry_id, new_idx);
                new_idx
            }
        };
        let entry = &mut ledger.entries[idx];
        let existing_extra = entry
            .machines
            .get(machine)
            .map(|m| m.extra.clone())
            .unwrap_or_default();
        entry.machines.insert(
            machine.to_string(),
            MachineState {
                worktree: item.worktree.clone(),
                head: item.head.clone(),
                dirty: item.dirty,
                last_commit_at: item.last_commit_at.clone(),
                is_main_wt: Some(item.is_main_wt),
                last_seen_at: timestamp.to_string(),
                extra: existing_extra,
            },
        );
        update_entry_auto_state(entry, item);
        entry.updated_at = timestamp.to_string();
        synced += 1;
    }

    let removed = prune_unseen_machines(
        ledger,
        &seen_ids,
        machine,
        timestamp,
        allowed_repos,
        include_detached,
    );
    ledger.updated_at = timestamp.to_string();
    (synced, removed)
}

fn prune_unseen_machines(
    ledger: &mut Ledger,
    seen_ids: &HashSet<String>,
    machine: &str,
    timestamp: &str,
    allowed_repos: Option<&HashSet<String>>,
    include_detached: bool,
) -> usize {
    let mut removed = 0usize;
    let mut kept = Vec::with_capacity(ledger.entries.len());
    for mut entry in ledger.entries.drain(..) {
        if !seen_ids.contains(&entry.id) && entry.machines.remove(machine).is_some() {
            entry.updated_at = timestamp.to_string();
            removed += 1;
        }
        let drop_empty = entry.machines.is_empty()
            && is_excluded_entry(&entry, allowed_repos, include_detached)
            && !has_manual_metadata(&entry);
        if !drop_empty {
            kept.push(entry);
        }
    }
    ledger.entries = kept;
    removed
}

/// Optional fields passed to `set`.
#[derive(Debug, Default)]
pub struct SetParams<'a> {
    pub repo: &'a str,
    pub branch: &'a str,
    pub summary: Option<&'a str>,
    pub release: Option<&'a str>,
    pub mr: Option<&'a str>,
    pub status: Option<Status>,
    pub notes: Option<&'a str>,
    pub worktree: Option<&'a str>,
    pub machine: &'a str,
}

/// Upsert an entry and apply any manually specified metadata fields.
pub fn apply_set<'a>(ledger: &'a mut Ledger, params: &SetParams<'_>, timestamp: &str) -> &'a Entry {
    let entry_id = format!("{}::{}", params.repo, params.branch);
    let idx = match ledger.entries.iter().position(|e| e.id == entry_id) {
        Some(i) => i,
        None => {
            ledger
                .entries
                .push(Entry::new(params.repo, params.branch, timestamp));
            ledger.entries.len() - 1
        }
    };
    let entry = &mut ledger.entries[idx];
    if let Some(v) = params.summary {
        entry.summary = v.to_string();
    }
    if let Some(v) = params.release {
        entry.release = v.to_string();
    }
    if let Some(v) = params.mr {
        entry.mr = v.to_string();
    }
    if let Some(v) = params.notes {
        entry.notes = v.to_string();
    }
    if let Some(st) = params.status {
        entry.status = st;
        entry.manual_status = true;
    }
    if let Some(wt) = params.worktree {
        let state = entry
            .machines
            .entry(params.machine.to_string())
            .or_insert_with(|| MachineState {
                last_seen_at: timestamp.to_string(),
                ..MachineState::default()
            });
        state.worktree = wt.to_string();
        state.last_seen_at = timestamp.to_string();
    }
    entry.updated_at = timestamp.to_string();
    ledger.updated_at = timestamp.to_string();
    &ledger.entries[idx]
}

/// Mark an existing entry as `merged` or `archived` with `manual_status = true`.
pub fn apply_done(
    ledger: &mut Ledger,
    repo: &str,
    branch: &str,
    status: DoneStatus,
    timestamp: &str,
) -> Result<()> {
    let entry_id = format!("{repo}::{branch}");
    let Some(entry) = ledger.entries.iter_mut().find(|e| e.id == entry_id) else {
        bail!("未找到台账记录：{entry_id}（请先 sync 或 set）");
    };
    entry.status = status.into();
    entry.manual_status = true;
    entry.updated_at = timestamp.to_string();
    ledger.updated_at = timestamp.to_string();
    Ok(())
}
