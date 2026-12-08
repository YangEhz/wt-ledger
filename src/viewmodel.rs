// INPUT: Ledger 数据模型与当前机器标识 current_machine。
// OUTPUT: TUI 与 Web 共享的唯一视图事实源 DashboardViewModel（分组、排序、摘要与仓卡片按钮权限）。
// POS: 视图聚合与权限推导层，消除 TUI 与 Web 的重复业务逻辑。

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::model::{short_repo_name, version_sort_key, Entry, Ledger, MachineState, Status};
use crate::web::validate_http_url;

/// Per-machine checkout metadata displayed inside a repository card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineView {
    pub machine: String,
    pub worktree: String,
    pub head: String,
    pub dirty: usize,
    pub is_main_wt: bool,
    pub last_commit_at: String,
    pub last_seen_at: String,
}

/// Repository card view model shared by TUI and Web.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoCardView {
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
    pub machines: Vec<MachineView>,
    pub can_copy_path: bool,
    pub can_open_mr: bool,
    pub can_delete: bool,
    pub delete_disabled_reason: String,
}

/// Aggregated branch row view model shared by TUI and Web.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchView {
    pub section_title: String,
    pub branch: String,
    pub release: String,
    pub summary: String,
    pub notes: String,
    pub status: Status,
    pub any_ready: bool,
    pub any_open: bool,
    pub partial_merged: bool,
    pub repos_short: Vec<String>,
    pub machines: Vec<String>,
    pub dirty_total: usize,
    pub mr_count: usize,
    pub repos: Vec<RepoCardView>,
}

/// Complete dashboard view model consumed by both TUI and Web frontends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DashboardViewModel {
    pub active: Vec<BranchView>,
    pub done: Vec<BranchView>,
}

/// Build the single source of truth dashboard view model from a `Ledger` and current machine ID.
pub fn build_dashboard_viewmodel(ledger: &Ledger, current_machine: &str) -> DashboardViewModel {
    let mut by_branch: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for entry in &ledger.entries {
        by_branch
            .entry(entry.branch.clone())
            .or_default()
            .push(entry);
    }

    let mut active = Vec::new();
    let mut done = Vec::new();

    for (branch, items) in by_branch {
        let mut repos: Vec<RepoCardView> = items
            .iter()
            .map(|e| build_repo_card(e, &ledger.repo_aliases, current_machine))
            .collect();
        repos.sort_by(|a, b| {
            (
                status_priority(a.status),
                a.short_repo.to_ascii_lowercase(),
                &a.repo,
            )
                .cmp(&(
                    status_priority(b.status),
                    b.short_repo.to_ascii_lowercase(),
                    &b.repo,
                ))
        });

        let open_cards: Vec<&RepoCardView> = repos.iter().filter(|c| c.status.is_open()).collect();
        let any_open = !open_cards.is_empty();
        let any_ready = open_cards.iter().any(|c| c.status == Status::Ready);
        let partial_merged = any_open && repos.iter().any(|c| c.status == Status::Merged);

        let release = if any_open {
            let mut rels: Vec<&str> = open_cards
                .iter()
                .map(|c| c.release.trim())
                .filter(|r| !r.is_empty())
                .collect();
            rels.sort_by_key(|v| version_sort_key(v));
            rels.into_iter().next().unwrap_or_default().to_string()
        } else {
            closed_version(&items)
        };

        let section_title = if any_open {
            if release.is_empty() {
                "开发中（未定版本）".to_string()
            } else {
                format!("待发版 · {release}")
            }
        } else if release.is_empty() {
            "已合入主干 / 已归档".to_string()
        } else {
            format!("已发版 · {release}")
        };

        let status = if any_open {
            if any_ready {
                Status::Ready
            } else {
                Status::Active
            }
        } else if repos.iter().all(|c| c.status == Status::Archived) {
            Status::Archived
        } else {
            Status::Merged
        };

        let summary = select_branch_summary(&repos, any_open);
        let notes = select_branch_notes(&repos);
        let repos_short: Vec<String> = repos
            .iter()
            .map(|c| c.short_repo.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let machines: Vec<String> = repos
            .iter()
            .flat_map(|c| c.machines.iter().map(|m| m.machine.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let dirty_total: usize = repos
            .iter()
            .flat_map(|c| c.machines.iter())
            .map(|m| m.dirty)
            .sum();
        let mr_count = repos
            .iter()
            .filter(|c| c.can_open_mr)
            .map(|c| c.mr.trim())
            .collect::<BTreeSet<_>>()
            .len();

        let view = BranchView {
            section_title,
            branch,
            release,
            summary,
            notes,
            status,
            any_ready,
            any_open,
            partial_merged,
            repos_short,
            machines,
            dirty_total,
            mr_count,
            repos,
        };

        if any_open {
            active.push(view);
        } else {
            done.push(view);
        }
    }

    active.sort_by(|a, b| {
        let a_has = u8::from(a.release.is_empty());
        let b_has = u8::from(b.release.is_empty());
        (a_has, version_sort_key(&a.release), &a.branch).cmp(&(
            b_has,
            version_sort_key(&b.release),
            &b.branch,
        ))
    });

    done.sort_by(|a, b| {
        let a_has = u8::from(a.release.is_empty());
        let b_has = u8::from(b.release.is_empty());
        (a_has, Reverse(version_sort_key(&a.release)), &a.branch).cmp(&(
            b_has,
            Reverse(version_sort_key(&b.release)),
            &b.branch,
        ))
    });

    DashboardViewModel { active, done }
}

fn status_priority(status: Status) -> u8 {
    match status {
        Status::Ready => 0,
        Status::Active => 1,
        Status::Merged => 2,
        Status::Archived => 3,
    }
}

fn infer_is_main_wt(entry: &Entry, state: &MachineState) -> bool {
    state
        .is_main_wt
        .unwrap_or_else(|| !entry.repo.is_empty() && state.worktree == entry.repo)
}

fn build_repo_card(
    entry: &Entry,
    aliases: &BTreeMap<String, String>,
    current_machine: &str,
) -> RepoCardView {
    let machines: Vec<MachineView> = entry
        .machines
        .iter()
        .map(|(m_id, st)| MachineView {
            machine: m_id.clone(),
            worktree: st.worktree.clone(),
            head: st.head.clone(),
            dirty: st.dirty,
            is_main_wt: infer_is_main_wt(entry, st),
            last_commit_at: st.last_commit_at.clone(),
            last_seen_at: st.last_seen_at.clone(),
        })
        .collect();

    let can_copy_path = machines.iter().any(|m| !m.worktree.trim().is_empty());
    let can_open_mr = validate_http_url(&entry.mr).is_ok();
    let (can_delete, delete_disabled_reason) =
        evaluate_delete_permission(&machines, current_machine);

    RepoCardView {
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
        can_copy_path,
        can_open_mr,
        can_delete,
        delete_disabled_reason,
    }
}

fn evaluate_delete_permission(machines: &[MachineView], current_machine: &str) -> (bool, String) {
    let local = machines
        .iter()
        .find(|m| m.machine == current_machine && !m.worktree.trim().is_empty());
    if let Some(m) = local {
        if m.is_main_wt {
            return (false, "主仓禁止删除".to_string());
        }
        return (true, String::new());
    }
    if let Some(remote) = machines.iter().find(|m| !m.worktree.trim().is_empty()) {
        return (false, format!("位于远端机器 {}", remote.machine));
    }
    (false, "无本地目录".to_string())
}

fn select_branch_summary(repos: &[RepoCardView], any_open: bool) -> String {
    if any_open {
        // `repos` is already sorted Ready -> Active -> Merged -> Archived.
        for card in repos.iter().filter(|c| c.status.is_open()) {
            let s = card.summary.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
        for card in repos.iter().filter(|c| c.status.is_open()) {
            let s = card.auto_summary.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    for card in repos {
        let s = card.summary.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    for card in repos {
        let s = card.auto_summary.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    "-".to_string()
}

fn select_branch_notes(repos: &[RepoCardView]) -> String {
    repos
        .iter()
        .find_map(|c| {
            let trimmed = c.notes.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_default()
}

fn closed_version(items: &[&Entry]) -> String {
    let mut rels: Vec<&str> = items
        .iter()
        .map(|e| e.release.trim())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !rels.is_empty() {
        rels.sort_by_key(|v| version_sort_key(v));
        return rels.pop().unwrap_or_default().to_string();
    }
    let mut rel_ins: Vec<&str> = items
        .iter()
        .map(|e| e.released_in.trim())
        .filter(|v| !v.is_empty() && *v != "main")
        .collect();
    if !rel_ins.is_empty() {
        rel_ins.sort_by_key(|v| version_sort_key(v));
        return rel_ins.pop().unwrap_or_default().to_string();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_machine(worktree: &str, is_main_wt: Option<bool>) -> MachineState {
        MachineState {
            worktree: worktree.to_string(),
            head: "abc1234".to_string(),
            dirty: 0,
            is_main_wt,
            last_commit_at: "2026-06-01T12:00:00+00:00".to_string(),
            last_seen_at: "2026-06-01T12:00:00+00:00".to_string(),
            ..MachineState::default()
        }
    }

    #[test]
    fn mixed_status_branch_ignores_merged_release_and_groups_as_unscheduled() {
        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");

        let mut merged_old = Entry::new("alpha_repo", "feature/mixed", "2026-06-01T12:00:00+00:00");
        merged_old.status = Status::Merged;
        merged_old.release = "1.0.0".to_string();
        merged_old.summary = "已合入旧仓摘要".to_string();

        let mut active_new = Entry::new("beta_repo", "feature/mixed", "2026-06-01T12:00:00+00:00");
        active_new.status = Status::Active;
        active_new.release = String::new();
        active_new.auto_summary = "feat: active repo commit".to_string();

        ledger.entries = vec![merged_old, active_new];
        let vm = build_dashboard_viewmodel(&ledger, "host-a");

        assert_eq!(vm.active.len(), 1);
        assert!(vm.done.is_empty());
        let b = &vm.active[0];
        assert_eq!(b.branch, "feature/mixed");
        assert_eq!(b.release, "");
        assert_eq!(b.section_title, "开发中（未定版本）");
        assert!(b.partial_merged);
        assert_eq!(b.summary, "feat: active repo commit");
    }

    #[test]
    fn active_repos_sort_before_merged_and_summary_prefers_ready_then_active() {
        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");
        ledger.repo_aliases = BTreeMap::from([
            ("repo_a".to_string(), "AAA".to_string()),
            ("repo_b".to_string(), "BBB".to_string()),
            ("repo_c".to_string(), "CCC".to_string()),
            ("repo_d".to_string(), "DDD".to_string()),
        ]);

        let mut merged = Entry::new("repo_a", "feature/order", "2026-06-01T12:00:00+00:00");
        merged.status = Status::Merged;
        merged.summary = "旧的已合入摘要".to_string();

        let mut archived = Entry::new("repo_b", "feature/order", "2026-06-01T12:00:00+00:00");
        archived.status = Status::Archived;
        archived.summary = "已归档摘要".to_string();

        let mut active = Entry::new("repo_c", "feature/order", "2026-06-01T12:00:00+00:00");
        active.status = Status::Active;
        active.summary = "活跃仓摘要".to_string();

        let mut ready = Entry::new("repo_d", "feature/order", "2026-06-01T12:00:00+00:00");
        ready.status = Status::Ready;
        ready.summary = "就绪仓摘要".to_string();

        ledger.entries = vec![merged, archived, active, ready];
        let vm = build_dashboard_viewmodel(&ledger, "host-a");

        assert_eq!(vm.active.len(), 1);
        let b = &vm.active[0];
        let order: Vec<(&str, Status)> = b
            .repos
            .iter()
            .map(|r| (r.short_repo.as_str(), r.status))
            .collect();
        assert_eq!(
            order,
            vec![
                ("DDD", Status::Ready),
                ("CCC", Status::Active),
                ("AAA", Status::Merged),
                ("BBB", Status::Archived),
            ]
        );
        assert_eq!(b.summary, "就绪仓摘要");
    }

    #[test]
    fn card_action_permissions_cover_local_linked_main_remote_and_empty() {
        let mut ledger = Ledger::empty("2026-06-01T12:00:00+00:00");

        let mut linked = Entry::new("repo_linked", "feature/perms", "2026-06-01T12:00:00+00:00");
        linked.mr = "https://example.com/mr/10".to_string();
        linked.machines.insert(
            "host-a".to_string(),
            mk_machine("repo_linked-wt", Some(false)),
        );

        let mut main_wt = Entry::new("repo_main", "feature/perms", "2026-06-01T12:00:00+00:00");
        main_wt.mr = "not-a-url".to_string();
        main_wt
            .machines
            .insert("host-a".to_string(), mk_machine("repo_main", Some(true)));

        let mut remote = Entry::new("repo_remote", "feature/perms", "2026-06-01T12:00:00+00:00");
        remote.machines.insert(
            "host-b".to_string(),
            mk_machine("repo_remote-wt", Some(false)),
        );

        let empty = Entry::new("repo_empty", "feature/perms", "2026-06-01T12:00:00+00:00");

        ledger.entries = vec![linked, main_wt, remote, empty];
        let vm = build_dashboard_viewmodel(&ledger, "host-a");

        let cards = &vm.active[0].repos;
        let find = |repo: &str| cards.iter().find(|c| c.repo == repo).unwrap();

        let c_linked = find("repo_linked");
        assert!(c_linked.can_copy_path);
        assert!(c_linked.can_open_mr);
        assert!(c_linked.can_delete);
        assert_eq!(c_linked.delete_disabled_reason, "");

        let c_main = find("repo_main");
        assert!(c_main.can_copy_path);
        assert!(!c_main.can_open_mr);
        assert!(!c_main.can_delete);
        assert_eq!(c_main.delete_disabled_reason, "主仓禁止删除");

        let c_remote = find("repo_remote");
        assert!(c_remote.can_copy_path);
        assert!(!c_remote.can_open_mr);
        assert!(!c_remote.can_delete);
        assert_eq!(c_remote.delete_disabled_reason, "位于远端机器 host-b");

        let c_empty = find("repo_empty");
        assert!(!c_empty.can_copy_path);
        assert!(!c_empty.can_open_mr);
        assert!(!c_empty.can_delete);
        assert_eq!(c_empty.delete_disabled_reason, "无本地目录");
    }
}
