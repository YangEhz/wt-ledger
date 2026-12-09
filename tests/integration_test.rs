// INPUT: 临时 Git 仓库、linked worktree、模拟远端与遗留 v1 branches.json。
// OUTPUT: 覆盖 init/sync/set/done/list/audit/render 与错误场景的端到端集成测试。
// POS: wt-ledger 集成测试套件，验证真实 git 交互与跨机台账行为。

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;
use wt_ledger::git::{remove_local_worktree, resolve_worktree_abs};
use wt_ledger::model::{load_ledger, Ledger, Status};
use wt_ledger::web::WebServer;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_wtl")
}

fn run_cli(args: &[&str], cwd: &Path) -> Output {
    Command::new(bin_path())
        .args(args)
        .current_dir(cwd)
        .env_remove("WT_LEDGER_DIR")
        .env_remove("WT_LEDGER_MACHINE")
        .output()
        .expect("failed to execute wt-ledger binary")
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("failed to execute git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_git_repo(dir: &Path, branch: &str) {
    fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-b", branch]);
    git_ok(dir, &["config", "user.name", "Test User"]);
    git_ok(dir, &["config", "user.email", "test@example.com"]);
    fs::write(dir.join("README.md"), "# demo\n").unwrap();
    git_ok(dir, &["add", "README.md"]);
    git_ok(dir, &["commit", "-m", "chore: initial commit"]);
}

fn commit_file(dir: &Path, name: &str, content: &str, msg: &str) {
    fs::write(dir.join(name), content).unwrap();
    git_ok(dir, &["add", name]);
    git_ok(dir, &["commit", "-m", msg]);
}

fn commit_file_with_date(dir: &Path, name: &str, content: &str, msg: &str, iso_date: &str) {
    fs::write(dir.join(name), content).unwrap();
    git_ok(dir, &["add", name]);
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["commit", "-m", msg])
        .env("GIT_AUTHOR_DATE", iso_date)
        .env("GIT_COMMITTER_DATE", iso_date)
        .output()
        .expect("failed to run dated commit");
    assert!(out.status.success(), "dated commit failed");
}

#[test]
fn test_init_creates_ledger_and_isolated_config() {
    let tmp = TempDir::new().unwrap();
    let ledger_dir = tmp.path().join("my-ledger");
    let cfg_path = tmp.path().join("cfg").join("config.json");

    let out = run_cli(
        &[
            "init",
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--machine",
            "box-a",
            "--root",
            tmp.path().to_str().unwrap(),
            "--include-repos",
            "repo-alpha,repo-beta",
        ],
        tmp.path(),
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(ledger_dir.join("branches.json").exists());
    assert!(ledger_dir.join("BRANCHES.md").exists());
    assert!(cfg_path.exists());

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    assert_eq!(ledger.include_repos, vec!["repo-alpha", "repo-beta"]);

    let cfg_json: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(cfg_json["machine"], "box-a");
}

#[test]
fn test_sync_discovers_feature_and_linked_worktree_and_detached_flag() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let ledger_dir = root.join("ledger");
    let cfg_path = root.join("config.json");

    let repo_a = root.join("alpha");
    init_git_repo(&repo_a, "main");
    git_ok(&repo_a, &["checkout", "-b", "feature/login"]);
    commit_file(&repo_a, "login.txt", "ok", "feat: add login flow");

    let wt_feature = root.join("alpha-wt-profile");
    git_ok(
        &repo_a,
        &[
            "worktree",
            "add",
            "-b",
            "feature/profile",
            wt_feature.to_str().unwrap(),
        ],
    );
    let wt_detached = root.join("alpha-wt-detached");
    git_ok(
        &repo_a,
        &["worktree", "add", "--detach", wt_detached.to_str().unwrap()],
    );

    // Repo B stays on default branch `main` and should be skipped by default.
    let repo_b = root.join("beta");
    init_git_repo(&repo_b, "main");

    let out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "dev-1",
        ],
        root,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let ids: Vec<&str> = ledger.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["alpha::feature/login", "alpha::feature/profile"]);
    assert_eq!(ledger.entries[0].auto_summary, "feat: add login flow");

    // Re-sync with --include-detached should include detached worktree.
    let out2 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "dev-1",
            "--include-detached",
        ],
        root,
    );
    assert!(out2.status.success());
    let ledger2 = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    assert!(ledger2
        .entries
        .iter()
        .any(|e| e.branch.starts_with("detached@")));
}

#[test]
fn test_include_repos_whitelist_all_repos_and_aliases() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let ledger_dir = root.join("ledger");
    let cfg_path = root.join("config.json");

    let repo_a = root.join("service_api");
    init_git_repo(&repo_a, "feature/v2");
    let repo_b = root.join("web_client");
    init_git_repo(&repo_b, "feature/v2");

    fs::create_dir_all(&ledger_dir).unwrap();
    let mut initial = Ledger::empty("2026-01-01T00:00:00+00:00");
    initial.include_repos = vec!["service_api".to_string()];
    initial.repo_aliases = BTreeMap::from([
        ("service_api".to_string(), "API".to_string()),
        ("web_client".to_string(), "Web".to_string()),
    ]);
    fs::write(
        ledger_dir.join("branches.json"),
        serde_json::to_string_pretty(&initial).unwrap(),
    )
    .unwrap();

    // Respects include_repos whitelist.
    let out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        root,
    );
    assert!(out.status.success());
    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    assert_eq!(ledger.entries.len(), 1);
    assert_eq!(ledger.entries[0].repo, "service_api");

    // --all-repos overrides whitelist and renders both aliases aggregated on one row.
    let out2 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
            "--all-repos",
        ],
        root,
    );
    assert!(out2.status.success());
    let md = fs::read_to_string(ledger_dir.join("BRANCHES.md")).unwrap();
    assert!(md.contains("| `feature/v2` | API, Web |"));
}

#[test]
fn test_set_preserves_manual_metadata_and_manual_status_across_sync() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let ledger_dir = root.join("ledger");
    let cfg_path = root.join("config.json");

    let repo = root.join("app");
    init_git_repo(&repo, "feature/pay");
    commit_file(&repo, "pay.rs", "// pay", "feat: init payment");

    let out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "set",
            "--repo",
            "app",
            "--branch",
            "feature/pay",
            "--summary",
            "支付模块 | 支持退款\n含单元测试",
            "--release",
            "1.5.0",
            "--mr",
            "https://example.com/mr/42",
            "--status",
            "ready",
            "--notes",
            "waiting QA",
        ],
        root,
    );
    assert!(out.status.success());

    // Sync afterwards should keep manual fields and manual_status.
    let out2 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        root,
    );
    assert!(out2.status.success());

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry = &ledger.entries[0];
    assert_eq!(entry.status, Status::Ready);
    assert!(entry.manual_status);
    assert_eq!(entry.release, "1.5.0");
    assert_eq!(entry.notes, "waiting QA");
    assert_eq!(entry.mr, "https://example.com/mr/42");

    // Verify Markdown escaping of pipe and newline.
    let md = fs::read_to_string(ledger_dir.join("BRANCHES.md")).unwrap();
    assert!(md.contains("支付模块 \\| 支持退款<br>含单元测试"));
    assert!(md.contains("[MR](https://example.com/mr/42)"));
}

#[test]
fn test_cross_machine_isolation() {
    let tmp = TempDir::new().unwrap();
    let ws1 = tmp.path().join("ws1");
    let ws2 = tmp.path().join("ws2");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    init_git_repo(&ws1.join("core"), "feature/shared");
    init_git_repo(&ws2.join("core"), "feature/shared");
    init_git_repo(&ws2.join("extra"), "feature/only-m2");

    // Sync m1
    let out1 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            ws1.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(out1.status.success());

    // Sync m2
    let out2 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            ws2.to_str().unwrap(),
            "--machine",
            "m2",
        ],
        tmp.path(),
    );
    assert!(out2.status.success());

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let shared = ledger
        .entries
        .iter()
        .find(|e| e.id == "core::feature/shared")
        .unwrap();
    assert!(shared.machines.contains_key("m1"));
    assert!(shared.machines.contains_key("m2"));

    // Re-sync m1: must NOT remove m2's entries or machine records.
    let out3 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            ws1.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(out3.status.success());

    let ledger_after = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let shared_after = ledger_after
        .entries
        .iter()
        .find(|e| e.id == "core::feature/shared")
        .unwrap();
    assert!(shared_after.machines.contains_key("m1"));
    assert!(shared_after.machines.contains_key("m2"));
    assert!(ledger_after
        .entries
        .iter()
        .any(|e| e.id == "extra::feature/only-m2" && e.machines.contains_key("m2")));
}

#[test]
fn test_auto_detect_merge_main_release_and_version_tags() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let bare = tmp.path().join("remote.git");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    fs::create_dir_all(&bare).unwrap();
    git_ok(&bare, &["init", "--bare", "-b", "main"]);

    let repo = root.join("svc");
    init_git_repo(&repo, "main");
    let base_sha = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_ok(&repo, &["push", "-u", "origin", "main"]);

    // 1. Branch merged into origin/main
    let wt_main = root.join("svc-wt-main-merged");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "fix/in-main",
            wt_main.to_str().unwrap(),
            &base_sha,
        ],
    );
    commit_file(&wt_main, "m.txt", "1", "fix: in main");
    git_ok(
        &repo,
        &["merge", "--no-ff", "fix/in-main", "-m", "merge fix"],
    );
    git_ok(&repo, &["push", "origin", "main"]);

    // 2. Branch merged into origin/release/2.1.0 (branched from base_sha, not main)
    let wt_rel = root.join("svc-wt-rel");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "fix/in-release",
            wt_rel.to_str().unwrap(),
            &base_sha,
        ],
    );
    commit_file(&wt_rel, "r.txt", "1", "fix: in release");
    git_ok(&repo, &["checkout", "-b", "release/2.1.0", &base_sha]);
    git_ok(
        &repo,
        &["merge", "--no-ff", "fix/in-release", "-m", "merge rel"],
    );
    git_ok(&repo, &["push", "origin", "release/2.1.0"]);
    git_ok(&repo, &["checkout", "main"]);

    // 3. Branch tagged with 1.9.14_5093 (branched from base_sha)
    let wt_tag1 = root.join("svc-wt-tag1");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/tag-underscore",
            wt_tag1.to_str().unwrap(),
            &base_sha,
        ],
    );
    commit_file(&wt_tag1, "t1.txt", "1", "feat: tagged build");
    git_ok(&wt_tag1, &["tag", "1.9.14_5093"]);

    // 4. Branch tagged with v1.2.3 (branched from base_sha)
    let wt_tag2 = root.join("svc-wt-tag2");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/tag-v",
            wt_tag2.to_str().unwrap(),
            &base_sha,
        ],
    );
    commit_file(&wt_tag2, "t2.txt", "1", "feat: tagged semver");
    git_ok(&wt_tag2, &["tag", "v1.2.3"]);

    let out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let by_branch = |b: &str| ledger.entries.iter().find(|e| e.branch == b).unwrap();

    let e_main = by_branch("fix/in-main");
    assert!(e_main.merged_auto);
    assert_eq!(e_main.released_in, "main");
    assert_eq!(e_main.status, Status::Merged);

    let e_rel = by_branch("fix/in-release");
    assert!(e_rel.merged_auto);
    assert_eq!(e_rel.released_in, "release/2.1.0");
    assert_eq!(e_rel.release, "release/2.1.0");

    let e_tag1 = by_branch("feat/tag-underscore");
    assert_eq!(e_tag1.released_in, "1.9.14");
    assert_eq!(e_tag1.release, "1.9.14");

    let e_tag2 = by_branch("feat/tag-v");
    assert_eq!(e_tag2.released_in, "1.2.3");
    assert_eq!(e_tag2.release, "1.2.3");

    let md = fs::read_to_string(ledger_dir.join("BRANCHES.md")).unwrap();
    assert!(md.contains("<details>"));
    assert!(md.contains("### release/2.1.0"));
    assert!(md.contains("### 1.9.14"));
    assert!(md.contains("### 1.2.3"));
    assert!(md.contains("### 已合入主干 / 已归档"));
}

#[test]
fn test_audit_detects_leftovers_and_stale_worktrees_read_only() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    let repo = root.join("proj");
    init_git_repo(&repo, "feature/main-wt");

    // Stale linked worktree with a commit 30 days ago.
    let wt_stale = root.join("proj-wt-stale");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/stale",
            wt_stale.to_str().unwrap(),
        ],
    );
    commit_file_with_date(
        &wt_stale,
        "old.txt",
        "old",
        "wip: ancient commit",
        "2025-01-01T10:00:00+00:00",
    );

    // Merged leftover linked worktree.
    let wt_merged = root.join("proj-wt-merged");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/done-leftover",
            wt_merged.to_str().unwrap(),
        ],
    );
    commit_file(&wt_merged, "done.txt", "done", "feat: done");
    git_ok(&wt_merged, &["tag", "v3.0.0"]);

    let sync_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(sync_out.status.success());

    // Capture exact file bytes before audit to guarantee read-only behavior.
    let json_before = fs::read(ledger_dir.join("branches.json")).unwrap();
    let md_before = fs::read(ledger_dir.join("BRANCHES.md")).unwrap();

    // Audit JSON mode (default excludes main worktree).
    let audit_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "audit",
            "--stale-days",
            "14",
            "--machine",
            "m1",
            "--json",
        ],
        tmp.path(),
    );
    assert!(audit_out.status.success());
    let report: Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    assert_eq!(report["summary_by_machine"]["m1"]["total"], 3);
    assert_eq!(report["summary_by_machine"]["m1"]["linked"], 2);
    assert_eq!(report["summary_by_machine"]["m1"]["main"], 1);
    assert_eq!(report["merged_leftovers"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["merged_leftovers"][0]["branch"],
        "feature/done-leftover"
    );
    assert_eq!(report["stale_worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(report["stale_worktrees"][0]["branch"], "feature/stale");

    // Audit with --include-main + text output.
    let audit_text = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "audit",
            "--include-main",
        ],
        tmp.path(),
    );
    assert!(audit_text.status.success());
    let stdout = String::from_utf8_lossy(&audit_text.stdout);
    assert!(stdout.contains("Worktree 概览"));
    assert!(stdout.contains("已合入/归档但未清理"));
    assert!(stdout.contains("超 14 天未提交"));

    // Verify files were untouched by audit.
    assert_eq!(
        json_before,
        fs::read(ledger_dir.join("branches.json")).unwrap()
    );
    assert_eq!(md_before, fs::read(ledger_dir.join("BRANCHES.md")).unwrap());
}

#[test]
fn test_backwards_compatible_with_legacy_v1_json() {
    let tmp = TempDir::new().unwrap();
    let ledger_dir = tmp.path().join("legacy");
    let cfg_path = tmp.path().join("config.json");
    fs::create_dir_all(&ledger_dir).unwrap();

    // Minimal v1 JSON generated by older tooling (missing repo_aliases, optional booleans, is_main_wt).
    let legacy_json = r#"{
  "version": 1,
  "updated_at": "2026-06-01T12:00:00+08:00",
  "include_repos": ["repo-a"],
  "entries": [
    {
      "id": "repo-a::fix/legacy",
      "repo": "repo-a",
      "branch": "fix/legacy",
      "status": "active",
      "release": "1.0.0",
      "summary": "Legacy entry",
      "auto_summary": "fix: legacy",
      "mr": "",
      "notes": "",
      "machines": {
        "host-1": {
          "worktree": "repo-a",
          "head": "1234567",
          "dirty": 2,
          "last_seen_at": "2026-06-01T12:00:00+08:00"
        }
      },
      "created_at": "2026-06-01T12:00:00+08:00",
      "updated_at": "2026-06-01T12:00:00+08:00"
    }
  ]
}
"#;
    fs::write(ledger_dir.join("branches.json"), legacy_json).unwrap();

    let list_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "list",
            "--json",
        ],
        tmp.path(),
    );
    assert!(list_out.status.success());
    let entries: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["id"], "repo-a::fix/legacy");

    let render_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "render",
        ],
        tmp.path(),
    );
    assert!(render_out.status.success());
    let md = fs::read_to_string(ledger_dir.join("BRANCHES.md")).unwrap();
    assert!(md.contains("`fix/legacy`"));
    assert!(md.contains("host-1 (dirty:2)"));
}

#[test]
fn test_error_scenarios() {
    let tmp = TempDir::new().unwrap();
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");
    let non_git = tmp.path().join("not-a-repo");
    fs::create_dir_all(&non_git).unwrap();

    // 1. Sync with non-existent --root fails.
    let missing_root: PathBuf = tmp.path().join("does-not-exist");
    let out1 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            missing_root.to_str().unwrap(),
        ],
        tmp.path(),
    );
    assert!(!out1.status.success());

    // 2. `set` in a non-git directory without --repo/--branch fails.
    let out2 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "set",
            "--summary",
            "hello",
        ],
        &non_git,
    );
    assert!(!out2.status.success());

    // 3. `done` on missing entry fails.
    let out3 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "done",
            "--repo",
            "ghost",
            "--branch",
            "feature/none",
        ],
        &non_git,
    );
    assert!(!out3.status.success());

    // 4. `audit` with negative --stale-days fails.
    let out4 = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "audit",
            "--stale-days",
            "-1",
        ],
        &non_git,
    );
    assert!(!out4.status.success());
}

#[test]
fn test_remove_local_worktree_removes_linked_and_rejects_main() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let main_repo = root.join("demo");
    init_git_repo(&main_repo, "main");

    // Create a clean linked worktree and a dirty linked worktree.
    let wt_clean = root.join("demo-wt-clean");
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/clean",
            wt_clean.to_str().unwrap(),
        ],
    );
    let wt_dirty = root.join("demo-wt-dirty");
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/dirty",
            wt_dirty.to_str().unwrap(),
        ],
    );
    fs::write(wt_dirty.join("untracked.txt"), "dirty").unwrap();

    // 1. Refuses to delete main worktree even if caller passes is_main_wt = false.
    let err_main_flag = remove_local_worktree("m1", "m1", true, &main_repo, false).unwrap_err();
    assert!(err_main_flag.to_string().contains("主仓目录禁止"));
    let err_main_git = remove_local_worktree("m1", "m1", false, &main_repo, false).unwrap_err();
    assert!(err_main_git.to_string().contains("主仓目录禁止"));
    assert!(main_repo.exists());

    // 2. Refuses remote machine worktree.
    let err_remote = remove_local_worktree("m1", "m2", false, &wt_clean, false).unwrap_err();
    assert!(err_remote.to_string().contains("远端机器 m2"));
    assert!(wt_clean.exists());

    // 3. Clean linked worktree is safely removed without --force.
    remove_local_worktree("m1", "m1", false, &wt_clean, false).unwrap();
    assert!(!wt_clean.exists());

    // 4. Dirty linked worktree fails without force, succeeds with force = true.
    assert!(remove_local_worktree("m1", "m1", false, &wt_dirty, false).is_err());
    assert!(wt_dirty.exists());
    remove_local_worktree("m1", "m1", false, &wt_dirty, true).unwrap();
    assert!(!wt_dirty.exists());
}

#[test]
fn test_cli_help_includes_ui_subcommand_and_version() {
    let tmp = TempDir::new().unwrap();
    let help = run_cli(&["--help"], tmp.path());
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("ui"), "help output missing ui: {stdout}");
    assert!(stdout.contains("web"), "help output missing web: {stdout}");
    assert!(
        stdout.contains("TUI") || stdout.contains("看板"),
        "help output missing TUI description: {stdout}"
    );

    let ver = run_cli(&["--version"], tmp.path());
    assert!(ver.status.success());
    let ver_out = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_out.contains(env!("CARGO_PKG_VERSION")),
        "unexpected version: {ver_out}"
    );
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect to local web server");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(tok) = token {
        req.push_str(&format!("X-Wtl-Token: {tok}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.write_all(body_bytes).unwrap();
    stream.flush().unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let raw_str = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = raw_str.split_once("\r\n\r\n").expect("valid HTTP response");
    let status_line = head.lines().next().expect("status line");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status code");
    (status_code, resp_body.to_string())
}

#[test]
fn test_web_server_api_token_guard_mutations_and_safe_worktree_delete() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    let main_repo = root.join("demo");
    init_git_repo(&main_repo, "feature/main-wt");

    let wt_clean = root.join("demo-wt-clean");
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/clean-wt",
            wt_clean.to_str().unwrap(),
        ],
    );
    commit_file(&wt_clean, "clean.txt", "ok", "feat: clean branch");

    let wt_dirty = root.join("demo-wt-dirty");
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/dirty-wt",
            wt_dirty.to_str().unwrap(),
        ],
    );
    fs::write(wt_dirty.join("untracked.txt"), "dirty").unwrap();

    // Populate ledger via sync.
    let sync_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    let server = WebServer::bind(&ledger_dir, &root, "m1", 0)
        .expect("bind local web server")
        .spawn_background();
    let addr = server.addr();
    let token = server.token().to_string();

    // 1. GET / returns 200 HTML containing the injected session token.
    let (status, html) = http_request(addr, "GET", "/", None, None);
    assert_eq!(status, 200);
    assert!(html.contains("<!doctype html>"));
    assert!(
        html.contains(&token),
        "HTML must contain injected session token"
    );

    // 2. GET /api/state returns 200 valid JSON with machine, ledger, audit, and viewmodel.
    let (status, body) = http_request(addr, "GET", "/api/state", None, None);
    assert_eq!(status, 200);
    let state_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(state_json["machine"], "m1");
    assert_eq!(state_json["ledger"]["entries"].as_array().unwrap().len(), 3);
    assert!(state_json["audit"]["summary_by_machine"]["m1"].is_object());
    let vm_active = state_json["viewmodel"]["active"].as_array().unwrap();
    assert_eq!(vm_active.len(), 3);
    assert!(state_json["viewmodel"]["done"].is_array());
    let clean_vm = vm_active
        .iter()
        .find(|b| b["branch"] == "feature/clean-wt")
        .unwrap();
    assert_eq!(clean_vm["section_title"], "开发中（未定版本）");
    assert_eq!(clean_vm["repos"][0]["can_delete"], true);
    let main_vm = vm_active
        .iter()
        .find(|b| b["branch"] == "feature/main-wt")
        .unwrap();
    assert_eq!(main_vm["repos"][0]["can_delete"], false);
    assert_eq!(
        main_vm["repos"][0]["delete_disabled_reason"],
        "主仓禁止删除"
    );

    // 3. POST /api/release without token or with wrong token returns 403.
    let rel_body = r#"{"branch":"feature/clean-wt","release":"2.3.0"}"#;
    let (status_no_tok, _) = http_request(addr, "POST", "/api/release", None, Some(rel_body));
    assert_eq!(status_no_tok, 403);
    let (status_bad_tok, _) = http_request(
        addr,
        "POST",
        "/api/release",
        Some("wrong-token"),
        Some(rel_body),
    );
    assert_eq!(status_bad_tok, 403);

    // 4. POST /api/release, /api/summary, /api/toggle-ready with valid token persist to disk.
    let (st_rel, _) = http_request(addr, "POST", "/api/release", Some(&token), Some(rel_body));
    assert_eq!(st_rel, 200);

    let sum_body = r#"{"branch":"feature/clean-wt","summary":"Web 看板测试摘要"}"#;
    let (st_sum, _) = http_request(addr, "POST", "/api/summary", Some(&token), Some(sum_body));
    assert_eq!(st_sum, 200);

    let ready_body = r#"{"branch":"feature/clean-wt"}"#;
    let (st_rdy, _) = http_request(
        addr,
        "POST",
        "/api/toggle-ready",
        Some(&token),
        Some(ready_body),
    );
    assert_eq!(st_rdy, 200);

    let ledger_after = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry = ledger_after
        .entries
        .iter()
        .find(|e| e.branch == "feature/clean-wt")
        .unwrap();
    assert_eq!(entry.release, "2.3.0");
    assert_eq!(entry.summary, "Web 看板测试摘要");
    assert_eq!(entry.status, Status::Ready);
    assert!(entry.manual_status);

    // 4b. POST /api/notes requires valid token, persists to disk, and supports /api/undo.
    let notes_body = r#"{"branch":"feature/clean-wt","notes":"等待 Web 联调"}"#;
    let (st_notes_no_tok, _) = http_request(addr, "POST", "/api/notes", None, Some(notes_body));
    assert_eq!(st_notes_no_tok, 403);
    let (st_notes_ok, notes_resp) =
        http_request(addr, "POST", "/api/notes", Some(&token), Some(notes_body));
    assert_eq!(st_notes_ok, 200, "body: {notes_resp}");
    let notes_json: Value = serde_json::from_str(&notes_resp).unwrap();
    assert_eq!(
        notes_json["ledger"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["branch"] == "feature/clean-wt")
            .unwrap()["notes"],
        "等待 Web 联调"
    );
    let ledger_with_notes = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    assert_eq!(
        ledger_with_notes
            .entries
            .iter()
            .find(|e| e.branch == "feature/clean-wt")
            .unwrap()
            .notes,
        "等待 Web 联调"
    );

    // Undo notes update -> restored to empty on disk and in response.
    let (st_undo_notes, undo_notes_resp) =
        http_request(addr, "POST", "/api/undo", Some(&token), Some("{}"));
    assert_eq!(st_undo_notes, 200, "body: {undo_notes_resp}");
    let ledger_after_notes_undo = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    assert_eq!(
        ledger_after_notes_undo
            .entries
            .iter()
            .find(|e| e.branch == "feature/clean-wt")
            .unwrap()
            .notes,
        ""
    );

    let md = fs::read_to_string(ledger_dir.join("BRANCHES.md")).unwrap();
    assert!(md.contains("2.3.0"));
    assert!(md.contains("Web 看板测试摘要"));

    // 5a. POST /api/delete-worktree rejects main repo.
    let del_main = r#"{"repo":"demo","branch":"feature/main-wt","machine":"m1","worktree":"demo","dirty":0,"confirmation":"y"}"#;
    let (st_main, main_err) = http_request(
        addr,
        "POST",
        "/api/delete-worktree",
        Some(&token),
        Some(del_main),
    );
    assert_eq!(st_main, 400);
    assert!(main_err.contains("主仓目录禁止"), "unexpected: {main_err}");
    assert!(main_repo.exists());

    // 5b. POST /api/delete-worktree rejects dirty worktree when confirmation is only "y".
    let del_dirty_bad = r#"{"repo":"demo","branch":"feature/dirty-wt","machine":"m1","worktree":"demo-wt-dirty","dirty":1,"confirmation":"y"}"#;
    let (st_dirty_bad, dirty_err) = http_request(
        addr,
        "POST",
        "/api/delete-worktree",
        Some(&token),
        Some(del_dirty_bad),
    );
    assert_eq!(st_dirty_bad, 400);
    assert!(dirty_err.contains("DELETE"), "unexpected: {dirty_err}");
    assert!(wt_dirty.exists());

    // 5c. POST /api/delete-worktree succeeds on dirty worktree with "DELETE".
    let del_dirty_ok = r#"{"repo":"demo","branch":"feature/dirty-wt","machine":"m1","worktree":"demo-wt-dirty","dirty":1,"confirmation":"DELETE"}"#;
    let (st_dirty_ok, dirty_ok_body) = http_request(
        addr,
        "POST",
        "/api/delete-worktree",
        Some(&token),
        Some(del_dirty_ok),
    );
    assert_eq!(st_dirty_ok, 200, "body: {dirty_ok_body}");
    assert!(!wt_dirty.exists());

    // 5d. POST /api/delete-worktree succeeds on clean worktree with "y".
    let del_clean_ok = r#"{"repo":"demo","branch":"feature/clean-wt","machine":"m1","worktree":"demo-wt-clean","dirty":0,"confirmation":"y"}"#;
    let (st_clean_ok, clean_ok_body) = http_request(
        addr,
        "POST",
        "/api/delete-worktree",
        Some(&token),
        Some(del_clean_ok),
    );
    assert_eq!(st_clean_ok, 200, "body: {clean_ok_body}");
    assert!(!wt_clean.exists());

    // Verify ledger was auto-resynced after deletion.
    let final_ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let clean_entry = final_ledger
        .entries
        .iter()
        .find(|e| e.branch == "feature/clean-wt")
        .unwrap();
    assert!(!clean_entry.machines.contains_key("m1"));

    server.stop();
}

#[test]
fn test_web_server_reopen_and_undo_endpoints() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    let main_repo = root.join("demo");
    init_git_repo(&main_repo, "feature/main-wt");
    let wt_feat = root.join("demo-wt-feat");
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/reopen-me",
            wt_feat.to_str().unwrap(),
        ],
    );
    commit_file(&wt_feat, "feat.txt", "ok", "feat: reopen target");

    let sync_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    let server = WebServer::bind(&ledger_dir, &root, "m1", 0)
        .expect("bind local web server")
        .spawn_background();
    let addr = server.addr();
    let token = server.token().to_string();

    // 1. Token protection on /api/reopen and /api/undo.
    let reopen_body = r#"{"branch":"feature/reopen-me"}"#;
    let (st_reopen_no_tok, _) = http_request(addr, "POST", "/api/reopen", None, Some(reopen_body));
    assert_eq!(st_reopen_no_tok, 403);
    let (st_reopen_bad_tok, _) = http_request(
        addr,
        "POST",
        "/api/reopen",
        Some("wrong-token"),
        Some(reopen_body),
    );
    assert_eq!(st_reopen_bad_tok, 403);

    let (st_undo_no_tok, _) = http_request(addr, "POST", "/api/undo", None, Some("{}"));
    assert_eq!(st_undo_no_tok, 403);
    let (st_undo_bad_tok, _) =
        http_request(addr, "POST", "/api/undo", Some("wrong-token"), Some("{}"));
    assert_eq!(st_undo_bad_tok, 403);

    // 2. Empty undo stack returns 400 with Chinese prompt.
    let (st_undo_empty, empty_body) =
        http_request(addr, "POST", "/api/undo", Some(&token), Some("{}"));
    assert_eq!(st_undo_empty, 400);
    assert!(
        empty_body.contains("暂无可撤回操作"),
        "unexpected: {empty_body}"
    );

    // 3. Mark done -> Reopen -> Verify Active + manual_status = true -> Undo back to Merged -> Undo back to Active.
    let done_body = r#"{"branch":"feature/reopen-me","status":"merged"}"#;
    let (st_done, _) = http_request(addr, "POST", "/api/done", Some(&token), Some(done_body));
    assert_eq!(st_done, 200);

    let (st_reopen, _) = http_request(addr, "POST", "/api/reopen", Some(&token), Some(reopen_body));
    assert_eq!(st_reopen, 200);

    let ledger_reopened = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry_reopened = ledger_reopened
        .entries
        .iter()
        .find(|e| e.branch == "feature/reopen-me")
        .unwrap();
    assert_eq!(entry_reopened.status, Status::Active);
    assert!(entry_reopened.manual_status);

    // Undo reopen -> back to Merged.
    let (st_undo_1, undo_body_1) =
        http_request(addr, "POST", "/api/undo", Some(&token), Some("{}"));
    assert_eq!(st_undo_1, 200, "body: {undo_body_1}");
    let undo_json_1: Value = serde_json::from_str(&undo_body_1).unwrap();
    assert!(undo_json_1["message"]
        .as_str()
        .unwrap()
        .contains("已撤回："));
    assert!(undo_json_1["state"]["ledger"]["entries"].is_array());

    let ledger_after_u1 = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry_after_u1 = ledger_after_u1
        .entries
        .iter()
        .find(|e| e.branch == "feature/reopen-me")
        .unwrap();
    assert_eq!(entry_after_u1.status, Status::Merged);

    // Undo done -> back to initial Active (manual_status = false).
    let (st_undo_2, undo_body_2) =
        http_request(addr, "POST", "/api/undo", Some(&token), Some("{}"));
    assert_eq!(st_undo_2, 200, "body: {undo_body_2}");
    let ledger_after_u2 = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry_after_u2 = ledger_after_u2
        .entries
        .iter()
        .find(|e| e.branch == "feature/reopen-me")
        .unwrap();
    assert_eq!(entry_after_u2.status, Status::Active);
    assert!(!entry_after_u2.manual_status);

    // Stack is empty again -> 400.
    let (st_undo_3, _) = http_request(addr, "POST", "/api/undo", Some(&token), Some("{}"));
    assert_eq!(st_undo_3, 400);

    server.stop();
}

#[test]
fn test_nested_worktree_uses_forward_slashes_and_resolves_for_removal() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let ledger_dir = tmp.path().join("ledger");
    let cfg_path = tmp.path().join("config.json");

    let main_repo = root.join("demo");
    init_git_repo(&main_repo, "main");
    let wt_nested = root.join("worktrees").join("demo-nested");
    fs::create_dir_all(wt_nested.parent().unwrap()).unwrap();
    git_ok(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/nested-wt",
            wt_nested.to_str().unwrap(),
        ],
    );

    let sync_out = run_cli(
        &[
            "--dir",
            ledger_dir.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "--root",
            root.to_str().unwrap(),
            "--machine",
            "m1",
        ],
        tmp.path(),
    );
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    let ledger = load_ledger(&ledger_dir.join("branches.json")).unwrap();
    let entry = ledger
        .entries
        .iter()
        .find(|e| e.branch == "feature/nested-wt")
        .unwrap();
    let wt_rel = &entry.machines["m1"].worktree;
    assert_eq!(wt_rel, "worktrees/demo-nested");
    assert!(!wt_rel.contains('\\'));

    let wt_abs = resolve_worktree_abs(&root, wt_rel);
    assert!(wt_abs.exists());
    remove_local_worktree("m1", "m1", false, &wt_abs, false).unwrap();
    assert!(!wt_nested.exists());
}
