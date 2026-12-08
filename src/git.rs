// INPUT: 本地工作区目录路径、git 子进程输出与可选仓库过滤条件。
// OUTPUT: DiscoveredWorktree 列表、cwd 仓库/分支探测结果、安全删除 worktree 守卫，以及 pull/push 远端同步操作。
// POS: Git 命令封装层，负责 worktree 扫描、合入/版本自动检测、安全移除与远端台账同步。

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::model::{parse_release_branch_version, parse_tag_version};

const AUTO_SUMMARY_MAX_CHARS: usize = 60;

/// Captured result of running a `git -C <cwd> ...` command.
#[derive(Debug, Clone)]
pub struct GitOutput {
    pub success: bool,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// One parsed stanza from `git worktree list --porcelain`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeBlock {
    pub path: String,
    pub head: String,
    pub branch: String,
    pub detached: bool,
    pub bare: bool,
    pub prunable: bool,
}

/// Local worktree metadata discovered during `sync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredWorktree {
    pub repo: String,
    pub branch: String,
    pub worktree: String,
    pub head: String,
    pub dirty: usize,
    pub auto_summary: String,
    pub last_commit_at: String,
    pub is_main_wt: bool,
    pub merged_auto: bool,
    pub released_in: String,
}

/// Execute `git -C <cwd> <args...>` without inheriting stdio.
pub fn run_git(cwd: &Path, args: &[&str]) -> GitOutput {
    match Command::new("git").arg("-C").arg(cwd).args(args).output() {
        Ok(out) => GitOutput {
            success: out.status.success(),
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(err) => GitOutput {
            success: false,
            code: -1,
            stdout: String::new(),
            stderr: err.to_string(),
        },
    }
}

/// Parse `git worktree list --porcelain` output into structured blocks.
pub fn parse_worktree_porcelain(output: &str) -> Vec<WorktreeBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<WorktreeBlock> = None;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            continue;
        }
        let block = current.get_or_insert_with(WorktreeBlock::default);
        if let Some(val) = line.strip_prefix("worktree ") {
            block.path = val.to_string();
        } else if let Some(val) = line.strip_prefix("HEAD ") {
            block.head = val.to_string();
        } else if let Some(val) = line.strip_prefix("branch ") {
            block.branch = val.to_string();
        } else if line == "detached" {
            block.detached = true;
        } else if line == "bare" {
            block.bare = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            block.prunable = true;
        }
    }
    if let Some(block) = current {
        blocks.push(block);
    }
    blocks
}

/// Count modified/untracked files reported by `git status --porcelain`.
pub fn get_dirty_count(wt_path: &Path) -> usize {
    let res = run_git(wt_path, &["status", "--porcelain"]);
    if !res.success {
        return 0;
    }
    res.stdout.lines().filter(|l| !l.trim().is_empty()).count()
}

/// Read the latest non-merge commit subject (falling back to any commit), truncated safely.
pub fn get_commit_summary(wt_path: &Path, head_sha: &str) -> String {
    let git_ref = if head_sha.is_empty() {
        "HEAD"
    } else {
        head_sha
    };
    let primary = run_git(
        wt_path,
        &["log", "-1", "--no-merges", "--format=%s", git_ref],
    );
    let mut msg = if primary.success {
        primary.stdout.trim().to_string()
    } else {
        String::new()
    };
    if msg.is_empty() {
        let fallback = run_git(wt_path, &["log", "-1", "--format=%s", git_ref]);
        if fallback.success {
            msg = fallback.stdout.trim().to_string();
        }
    }
    let first_line = msg.lines().next().unwrap_or("").trim();
    if first_line.chars().count() > AUTO_SUMMARY_MAX_CHARS {
        let truncated: String = first_line
            .chars()
            .take(AUTO_SUMMARY_MAX_CHARS - 1)
            .collect();
        format!("{truncated}…")
    } else {
        first_line.to_string()
    }
}

/// Read the committer ISO-8601 timestamp for `head_sha`.
pub fn get_last_commit_at(wt_path: &Path, head_sha: &str) -> String {
    let git_ref = if head_sha.is_empty() {
        "HEAD"
    } else {
        head_sha
    };
    let res = run_git(wt_path, &["log", "-1", "--format=%cI", git_ref]);
    if res.success {
        res.stdout.trim().to_string()
    } else {
        String::new()
    }
}

/// Find the smallest semantic version tag containing `head_sha`.
pub fn find_min_version_tag(wt_path: &Path, head_sha: &str) -> String {
    let res = run_git(wt_path, &["tag", "--contains", head_sha]);
    if !res.success {
        return String::new();
    }
    let mut candidates: Vec<(Vec<u64>, String)> =
        res.stdout.lines().filter_map(parse_tag_version).collect();
    candidates.sort();
    candidates
        .into_iter()
        .next()
        .map(|(_, v)| v)
        .unwrap_or_default()
}

/// Check whether `head_sha` is contained in `origin/release/<ver>` or `origin/main` (`origin/master`).
pub fn find_remote_release_or_main(wt_path: &Path, head_sha: &str) -> (String, bool) {
    let res = run_git(wt_path, &["branch", "-r", "--contains", head_sha]);
    let mut release_candidates: Vec<(Vec<u64>, String)> = Vec::new();
    let mut in_main = false;
    if res.success {
        for raw in res.stdout.lines() {
            let trimmed = raw.trim();
            let git_ref = match trimmed.split_once(" -> ") {
                Some((_, target)) => target.trim(),
                None => trimmed,
            };
            if git_ref == "origin/main" || git_ref == "origin/master" {
                in_main = true;
            } else if let Some(ver) = git_ref.strip_prefix("origin/release/") {
                if let Some(nums) = parse_release_branch_version(ver) {
                    release_candidates.push((nums, ver.to_string()));
                }
            }
        }
    }
    if !in_main {
        for main_ref in ["origin/main", "origin/master"] {
            if run_git(
                wt_path,
                &["merge-base", "--is-ancestor", head_sha, main_ref],
            )
            .success
            {
                in_main = true;
                break;
            }
        }
    }
    release_candidates.sort();
    let rel_branch = release_candidates
        .into_iter()
        .next()
        .map(|(_, ver)| format!("release/{ver}"))
        .unwrap_or_default();
    (rel_branch, in_main)
}

/// Purely local check of whether `head_sha` is already merged/released.
pub fn detect_merge_and_release(wt_path: &Path, head_sha: &str) -> (bool, String) {
    if head_sha.is_empty() || head_sha.chars().all(|c| c == '0') {
        return (false, String::new());
    }
    let tag_ver = find_min_version_tag(wt_path, head_sha);
    if !tag_ver.is_empty() {
        return (true, tag_ver);
    }
    let (rel_branch, in_main) = find_remote_release_or_main(wt_path, head_sha);
    if !rel_branch.is_empty() {
        return (true, rel_branch);
    }
    if in_main {
        return (true, "main".to_string());
    }
    (false, String::new())
}

/// Strip Windows `\\?\` (or `\\?\UNC\`) verbatim prefix if present.
pub fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Canonicalize `path` (falling back to `path.to_path_buf()`) and strip any `\\?\` prefix.
pub fn canonicalize_clean(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim(&resolved)
}

fn has_prefix(comps: &[Component<'_>]) -> bool {
    matches!(comps.first(), Some(Component::Prefix(_)))
}

/// Compute a relative path from `base` to `target` without external crates.
fn diff_paths(target: &Path, base: &Path) -> PathBuf {
    let target_comps: Vec<Component<'_>> = target.components().collect();
    let base_comps: Vec<Component<'_>> = base.components().collect();
    let common_len = target_comps
        .iter()
        .zip(base_comps.iter())
        .take_while(|(a, b)| a == b)
        .count();
    if common_len == 0 && has_prefix(&target_comps) && has_prefix(&base_comps) {
        return target.to_path_buf();
    }
    let mut result = PathBuf::new();
    for _ in common_len..base_comps.len() {
        result.push("..");
    }
    for comp in &target_comps[common_len..] {
        result.push(comp.as_os_str());
    }
    if result.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        result
    }
}

fn normalize_slashes(raw: &str) -> String {
    raw.replace('\\', "/")
}

/// Format `wt_path` relative to `root` using `/` separators for cross-platform `branches.json`.
pub fn relative_worktree_path(wt_path: &Path, root: &Path) -> String {
    let wt_res = canonicalize_clean(wt_path);
    let root_res = canonicalize_clean(root);
    let rel = wt_res
        .strip_prefix(&root_res)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| diff_paths(&wt_res, &root_res));
    normalize_slashes(&rel.to_string_lossy())
}

/// Extract display branch name (or `detached@<short_sha>`) from a porcelain block.
pub fn extract_branch_name(block: &WorktreeBlock) -> Option<String> {
    if let Some(name) = block.branch.strip_prefix("refs/heads/") {
        return Some(name.to_string());
    }
    if !block.branch.is_empty() {
        return Some(block.branch.clone());
    }
    if block.detached || !block.head.is_empty() {
        let short_sha: String = if block.head.is_empty() {
            "unknown".to_string()
        } else {
            block.head.chars().take(7).collect()
        };
        return Some(format!("detached@{short_sha}"));
    }
    None
}

fn scan_repo_worktrees(
    repo_dir: &Path,
    root: &Path,
    seen_main_repos: &mut HashSet<PathBuf>,
    allowed_repos: Option<&HashSet<String>>,
    include_detached: bool,
) -> Vec<DiscoveredWorktree> {
    let res = run_git(repo_dir, &["worktree", "list", "--porcelain"]);
    if !res.success {
        eprintln!(
            "[warn] 跳过无法解析的仓 {}: {}",
            repo_dir.display(),
            res.stderr.trim()
        );
        return Vec::new();
    }
    let blocks = parse_worktree_porcelain(&res.stdout);
    let Some(first) = blocks.first().filter(|b| !b.path.is_empty()) else {
        return Vec::new();
    };
    let main_path = canonicalize_clean(Path::new(&first.path));
    let is_repo_tool = main_path.components().any(|c| c.as_os_str() == ".repo")
        || main_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".git"));
    let dedup_key = if is_repo_tool {
        canonicalize_clean(repo_dir)
    } else {
        main_path.clone()
    };
    if !seen_main_repos.insert(dedup_key.clone()) {
        return Vec::new();
    }
    let repo_name = if is_repo_tool {
        repo_dir.file_name()
    } else {
        main_path.file_name()
    }
    .and_then(|n| n.to_str())
    .unwrap_or("")
    .to_string();
    if let Some(allowed) = allowed_repos {
        if !allowed.contains(&repo_name) {
            return Vec::new();
        }
    }
    collect_block_items(
        &blocks,
        repo_dir,
        &dedup_key,
        &repo_name,
        root,
        is_repo_tool,
        include_detached,
    )
}

fn collect_block_items(
    blocks: &[WorktreeBlock],
    repo_dir: &Path,
    main_wt_path: &Path,
    repo_name: &str,
    root: &Path,
    is_repo_tool: bool,
    include_detached: bool,
) -> Vec<DiscoveredWorktree> {
    let mut discovered = Vec::new();
    for block in blocks {
        if block.bare || block.prunable {
            continue;
        }
        let is_detached = block.detached || block.branch.is_empty();
        if is_detached && !include_detached {
            continue;
        }
        let wt_path = if is_repo_tool {
            repo_dir.to_path_buf()
        } else {
            PathBuf::from(&block.path)
        };
        if !wt_path.exists() {
            continue;
        }
        let Some(branch) = extract_branch_name(block) else {
            continue;
        };
        let (merged_auto, released_in) = detect_merge_and_release(&wt_path, &block.head);
        let wt_canon = canonicalize_clean(&wt_path);
        let main_canon = canonicalize_clean(main_wt_path);
        discovered.push(DiscoveredWorktree {
            repo: repo_name.to_string(),
            branch,
            worktree: relative_worktree_path(&wt_path, root),
            head: block.head.chars().take(7).collect(),
            dirty: get_dirty_count(&wt_path),
            auto_summary: get_commit_summary(&wt_path, &block.head),
            last_commit_at: get_last_commit_at(&wt_path, &block.head),
            is_main_wt: wt_canon == main_canon,
            merged_auto,
            released_in,
        });
    }
    discovered
}

/// Scan all direct child git repositories under `root`, skipping `ledger_dir`.
pub fn scan_root_worktrees(
    root: &Path,
    ledger_dir: &Path,
    allowed_repos: Option<&HashSet<String>>,
    include_detached: bool,
) -> Result<Vec<DiscoveredWorktree>> {
    let root_clean = strip_windows_verbatim(root);
    if !root_clean.is_dir() {
        bail!("工作区根目录不存在或不是目录：{}", root_clean.display());
    }
    let ledger_canon = fs::canonicalize(ledger_dir)
        .ok()
        .map(|p| strip_windows_verbatim(&p));
    let mut children: Vec<PathBuf> = fs::read_dir(&root_clean)
        .with_context(|| format!("failed to list workspace root: {}", root_clean.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    children.sort();

    let mut discovered = Vec::new();
    let mut seen_main_repos = HashSet::new();
    for child in children {
        if !child.is_dir() || !child.join(".git").exists() {
            continue;
        }
        if let (Some(lc), Ok(cc)) = (
            &ledger_canon,
            fs::canonicalize(&child).map(|p| strip_windows_verbatim(&p)),
        ) {
            if lc == &cc {
                continue;
            }
        }
        discovered.extend(scan_repo_worktrees(
            &child,
            &root_clean,
            &mut seen_main_repos,
            allowed_repos,
            include_detached,
        ));
    }
    Ok(discovered)
}

/// Detect `(repo, branch)` from the current working directory if inside a git repo/worktree.
pub fn detect_cwd_repo_branch(cwd: &Path) -> (Option<String>, Option<String>) {
    let wt_res = run_git(cwd, &["worktree", "list", "--porcelain"]);
    if !wt_res.success {
        return (None, None);
    }
    let blocks = parse_worktree_porcelain(&wt_res.stdout);
    let repo = blocks.first().filter(|b| !b.path.is_empty()).and_then(|b| {
        let p = canonicalize_clean(Path::new(&b.path));
        p.file_name().and_then(|n| n.to_str()).map(String::from)
    });
    let br_res = run_git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]);
    if !br_res.success {
        return (repo, None);
    }
    let mut branch = br_res.stdout.trim().to_string();
    if branch == "HEAD" {
        let sha_res = run_git(cwd, &["rev-parse", "--short", "HEAD"]);
        let sha = if sha_res.success {
            sha_res.stdout.trim().to_string()
        } else {
            "unknown".to_string()
        };
        branch = format!("detached@{sha}");
    }
    (repo, (!branch.is_empty()).then_some(branch))
}

/// Resolve `(repo, branch)` from explicit CLI arguments or auto-detect from `cwd`.
pub fn resolve_repo_branch(
    repo_arg: Option<&str>,
    branch_arg: Option<&str>,
    cwd: &Path,
) -> Result<(String, String)> {
    let (det_repo, det_branch) = if repo_arg.is_some() && branch_arg.is_some() {
        (None, None)
    } else {
        detect_cwd_repo_branch(cwd)
    };
    let repo = repo_arg.map(String::from).or(det_repo);
    let branch = branch_arg.map(String::from).or(det_branch);
    match (repo, branch) {
        (Some(r), Some(b)) if !r.is_empty() && !b.is_empty() => Ok((r, b)),
        _ => bail!("无法确定 repo 或 branch，请通过 --repo 和 --branch 显式指定。"),
    }
}

/// Ensure `repo_dir` is a git repo with an `origin` remote configured.
pub fn check_origin_remote(repo_dir: &Path) -> Result<()> {
    if !repo_dir.join(".git").exists() {
        bail!(
            "提示：{} 尚未初始化 git 仓库，跳过远程同步。",
            repo_dir.display()
        );
    }
    let res = run_git(repo_dir, &["remote", "get-url", "origin"]);
    if !res.success {
        bail!(
            "提示：{} 未配置 git remote 'origin'，请先配置后再执行。",
            repo_dir.display()
        );
    }
    Ok(())
}

/// Run `git pull --rebase --autostash` inside the ledger directory.
pub fn git_pull(repo_dir: &Path) -> Result<String> {
    check_origin_remote(repo_dir)?;
    let res = run_git(repo_dir, &["pull", "--rebase", "--autostash"]);
    if !res.success {
        bail!("git pull 失败：{}", res.stderr.trim());
    }
    Ok(res.stdout)
}

/// Stage `branches.json` & `BRANCHES.md`, commit if changed, and push to `origin`.
pub fn git_push(repo_dir: &Path) -> Result<bool> {
    check_origin_remote(repo_dir)?;
    let add_res = run_git(repo_dir, &["add", "--", "branches.json", "BRANCHES.md"]);
    if !add_res.success {
        bail!("git add 失败：{}", add_res.stderr.trim());
    }
    let diff_res = run_git(
        repo_dir,
        &[
            "diff",
            "--cached",
            "--quiet",
            "--",
            "branches.json",
            "BRANCHES.md",
        ],
    );
    if diff_res.success {
        return Ok(false);
    }
    let commit_res = run_git(
        repo_dir,
        &[
            "commit",
            "-m",
            "chore: update branch ledger",
            "--",
            "branches.json",
            "BRANCHES.md",
        ],
    );
    if !commit_res.success {
        bail!("git commit 失败：{}", commit_res.stderr.trim());
    }
    let push_res = run_git(repo_dir, &["push"]);
    if !push_res.success {
        bail!("git push 失败：{}", push_res.stderr.trim());
    }
    Ok(true)
}

fn is_absolute_cross_platform(raw: &str) -> bool {
    if Path::new(raw).is_absolute() || raw.starts_with(r"\\") {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

/// Resolve a ledger `worktree` field (relative to `workspace_root` or absolute) into an absolute path.
pub fn resolve_worktree_abs(workspace_root: &Path, worktree_rel: &str) -> PathBuf {
    let trimmed = worktree_rel.trim();
    if is_absolute_cross_platform(trimmed) {
        let cleaned = strip_windows_verbatim(Path::new(trimmed));
        if cfg!(windows) {
            return cleaned.components().collect();
        }
        return cleaned;
    }
    let mut out = strip_windows_verbatim(workspace_root);
    for part in trimmed.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        out.push(part);
    }
    out
}

/// Validate safety invariants before removing a local linked worktree.
pub fn validate_worktree_delete(
    current_machine: &str,
    target_machine: &str,
    is_main_wt: bool,
    wt_abs: &Path,
) -> Result<()> {
    if is_main_wt {
        bail!("主仓目录禁止通过 worktree remove 删除");
    }
    if target_machine != current_machine {
        bail!("该 worktree 位于远端机器 {target_machine}，请在该机器上清理");
    }
    if !wt_abs.exists() {
        bail!("worktree 路径不存在：{}", wt_abs.display());
    }
    Ok(())
}

/// Safely remove a local linked worktree via `git -C <main_repo> worktree remove [--force] -- <wt_abs>`.
pub fn remove_local_worktree(
    current_machine: &str,
    target_machine: &str,
    is_main_wt: bool,
    wt_abs: &Path,
    force: bool,
) -> Result<()> {
    validate_worktree_delete(current_machine, target_machine, is_main_wt, wt_abs)?;

    let list_res = run_git(wt_abs, &["worktree", "list", "--porcelain"]);
    if !list_res.success {
        bail!("无法解析 worktree 所属主仓：{}", list_res.stderr.trim());
    }
    let blocks = parse_worktree_porcelain(&list_res.stdout);
    let Some(main_block) = blocks.first().filter(|b| !b.path.is_empty()) else {
        bail!("无法定位 worktree 所属主仓路径");
    };
    let main_repo_dir = strip_windows_verbatim(Path::new(&main_block.path));
    let wt_canon = canonicalize_clean(wt_abs);
    let main_canon = canonicalize_clean(&main_repo_dir);
    if wt_canon == main_canon {
        bail!("主仓目录禁止通过 worktree remove 删除");
    }

    let wt_str = wt_canon.to_string_lossy();
    let args: Vec<&str> = if force {
        vec!["worktree", "remove", "--force", "--", &wt_str]
    } else {
        vec!["worktree", "remove", "--", &wt_str]
    };
    let rm_res = run_git(&main_repo_dir, &args);
    if !rm_res.success {
        bail!("git worktree remove 失败：{}", rm_res.stderr.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_windows_verbatim_handles_drive_unc_and_regular_paths() {
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\C:\Users\dev\repo")),
            PathBuf::from(r"C:\Users\dev\repo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\UNC\server\share\repo")),
            PathBuf::from(r"\\server\share\repo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"C:\Users\dev\repo")),
            PathBuf::from(r"C:\Users\dev\repo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new("/Users/dev/repo")),
            PathBuf::from("/Users/dev/repo")
        );
    }

    #[test]
    fn normalize_slashes_converts_backslashes_to_forward_slashes() {
        assert_eq!(
            normalize_slashes(r"worktrees\demo\feat"),
            "worktrees/demo/feat"
        );
        assert_eq!(normalize_slashes("demo/feat"), "demo/feat");
    }

    #[test]
    fn resolve_worktree_abs_handles_relative_forward_slashes_and_windows_paths() {
        let root = Path::new("/tmp/ws");
        assert_eq!(
            resolve_worktree_abs(root, "sub/demo-wt"),
            PathBuf::from("/tmp/ws").join("sub").join("demo-wt")
        );
        assert_eq!(
            resolve_worktree_abs(root, r"sub\demo-wt"),
            PathBuf::from("/tmp/ws").join("sub").join("demo-wt")
        );
        assert_eq!(
            resolve_worktree_abs(root, r"C:\Users\dev\demo-wt"),
            PathBuf::from(r"C:\Users\dev\demo-wt")
        );
        assert_eq!(
            resolve_worktree_abs(root, r"\\?\D:\work\demo-wt"),
            PathBuf::from(r"D:\work\demo-wt")
        );
        assert_eq!(
            resolve_worktree_abs(Path::new(r"\\?\C:\ws"), "demo-wt"),
            PathBuf::from(r"C:\ws").join("demo-wt")
        );
    }

    #[test]
    fn validate_delete_rejects_main_remote_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path();

        let err_main = validate_worktree_delete("m1", "m1", true, existing).unwrap_err();
        assert!(err_main.to_string().contains("主仓目录禁止"));

        let err_remote = validate_worktree_delete("m1", "m2", false, existing).unwrap_err();
        assert!(err_remote.to_string().contains("远端机器 m2"));

        let missing = existing.join("no-such-wt");
        let err_missing = validate_worktree_delete("m1", "m1", false, &missing).unwrap_err();
        assert!(err_missing.to_string().contains("路径不存在"));

        assert!(validate_worktree_delete("m1", "m1", false, existing).is_ok());
    }
}
