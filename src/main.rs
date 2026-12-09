// INPUT: 命令行参数、当前工作目录与用户配置文件。
// OUTPUT: 执行对应子命令的副作用与标准输出/错误输出。
// POS: wt-ledger 可执行入口与子命令分发层。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::Parser;

use wt_ledger::audit::{
    build_audit_report, filter_entries, format_audit_report, format_cli_table, ListFilter,
};
use wt_ledger::cli::{
    AuditArgs, Cli, Command, DoneArgs, InitArgs, ListArgs, SetArgs, SyncArgs, UpdateArgs, WebArgs,
};
use wt_ledger::config::{
    default_config_path, load_config, resolve_ledger_dir, resolve_machine, resolve_workspace_root,
    save_config, AppConfig,
};
use wt_ledger::git::{git_pull, git_push, resolve_repo_branch, scan_root_worktrees};
use wt_ledger::model::{load_ledger, now_iso, save_ledger, Ledger};
use wt_ledger::render::render_markdown;
use wt_ledger::sync::{apply_done, apply_set, apply_sync, resolve_allowed_repos, SetParams};
use wt_ledger::tui::run_tui;
use wt_ledger::update::{cleanup_old_binary, cmd_update as run_update};
use wt_ledger::web::run_web;

fn main() -> ExitCode {
    cleanup_old_binary();
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let cwd = env::current_dir().context("failed to read current working directory")?;
    let config_path = match cli.config.as_deref() {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };
    let cfg = load_config(Some(&config_path))?;
    let ledger_dir = resolve_ledger_dir(cli.dir.as_deref(), &cfg, &cwd);

    match cli.command {
        None | Some(Command::Ui) => cmd_ui(&ledger_dir, &cfg, &cwd, &config_path),
        Some(Command::Web(args)) => cmd_web(&args, &ledger_dir, &cfg, &cwd, &config_path),
        Some(Command::Init(args)) => cmd_init(&args, &ledger_dir, cli.config.as_deref(), &cfg),
        Some(Command::Sync(args)) => cmd_sync(&args, &ledger_dir, &cfg, &cwd),
        Some(Command::Set(args)) => cmd_set(&args, &ledger_dir, &cfg, &cwd),
        Some(Command::Done(args)) => cmd_done(&args, &ledger_dir, &cwd),
        Some(Command::List(args)) => cmd_list(&args, &ledger_dir),
        Some(Command::Audit(args)) => cmd_audit(&args, &ledger_dir),
        Some(Command::Render) => cmd_render(&ledger_dir),
        Some(Command::Pull) => cmd_pull(&ledger_dir),
        Some(Command::Push) => cmd_push(&ledger_dir),
        Some(Command::Update(args)) => cmd_update(&args, &config_path),
    }
}

fn cmd_ui(ledger_dir: &Path, cfg: &AppConfig, cwd: &Path, config_path: &Path) -> Result<()> {
    let root = resolve_workspace_root(None, cfg, ledger_dir, cwd);
    let machine = resolve_machine(None, cfg);
    run_tui(ledger_dir, &root, &machine, config_path)
}

fn cmd_web(
    args: &WebArgs,
    ledger_dir: &Path,
    cfg: &AppConfig,
    cwd: &Path,
    config_path: &Path,
) -> Result<()> {
    let root = resolve_workspace_root(None, cfg, ledger_dir, cwd);
    let machine = resolve_machine(None, cfg);
    run_web(
        ledger_dir,
        &root,
        &machine,
        args.port,
        args.no_open,
        config_path,
    )
}

fn cmd_update(args: &UpdateArgs, config_path: &Path) -> Result<()> {
    run_update(config_path, args.check)
}

fn cmd_init(
    args: &InitArgs,
    ledger_dir: &Path,
    config_override: Option<&Path>,
    existing_cfg: &AppConfig,
) -> Result<()> {
    fs::create_dir_all(ledger_dir)
        .with_context(|| format!("failed to create ledger dir: {}", ledger_dir.display()))?;
    let abs_ledger_dir = fs::canonicalize(ledger_dir).unwrap_or_else(|_| ledger_dir.to_path_buf());
    let data_path = abs_ledger_dir.join("branches.json");

    let mut ledger = if data_path.exists() {
        load_ledger(&data_path)?
    } else {
        Ledger::empty(&now_iso())
    };
    if let Some(raw) = &args.include_repos {
        ledger.include_repos = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    let md_path = save_ledger(&data_path, &mut ledger)?;

    let abs_root: Option<PathBuf> = args
        .root
        .as_deref()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .or_else(|| existing_cfg.workspace_root.clone());
    let machine = resolve_machine(args.machine.as_deref(), existing_cfg);
    let new_cfg = AppConfig {
        ledger_dir: Some(abs_ledger_dir.clone()),
        machine: Some(machine.clone()),
        workspace_root: abs_root,
        onboarding_seen: existing_cfg.onboarding_seen,
    };
    let cfg_path = save_config(config_override, &new_cfg)?;
    println!(
        "初始化完成：台账目录 {} | 机器 {} | 配置 {} -> {}",
        abs_ledger_dir.display(),
        machine,
        cfg_path.display(),
        md_path.display()
    );
    Ok(())
}

fn cmd_sync(args: &SyncArgs, ledger_dir: &Path, cfg: &AppConfig, cwd: &Path) -> Result<()> {
    let root = resolve_workspace_root(args.root.as_deref(), cfg, ledger_dir, cwd);
    let data_path = ledger_dir.join("branches.json");
    let machine = resolve_machine(args.machine.as_deref(), cfg);
    let mut ledger = load_ledger(&data_path)?;
    let allowed_repos =
        resolve_allowed_repos(args.all_repos, args.include_repos.as_deref(), &ledger);
    let discovered = scan_root_worktrees(
        &root,
        ledger_dir,
        allowed_repos.as_ref(),
        args.include_detached,
    )?;
    let (synced, removed) = apply_sync(
        &mut ledger,
        &discovered,
        &machine,
        args.include_default,
        &now_iso(),
        allowed_repos.as_ref(),
        args.include_detached,
    );
    let md_path = save_ledger(&data_path, &mut ledger)?;
    println!(
        "[{machine}] sync 完成：更新 {synced} 条，移除本机残留 {removed} 条 -> {}",
        md_path.display()
    );
    Ok(())
}

fn cmd_set(args: &SetArgs, ledger_dir: &Path, cfg: &AppConfig, cwd: &Path) -> Result<()> {
    let (repo, branch) = resolve_repo_branch(args.repo.as_deref(), args.branch.as_deref(), cwd)?;
    let data_path = ledger_dir.join("branches.json");
    let mut ledger = load_ledger(&data_path)?;
    let machine = resolve_machine(args.machine.as_deref(), cfg);
    let params = SetParams {
        repo: &repo,
        branch: &branch,
        summary: args.summary.as_deref(),
        release: args.release.as_deref(),
        mr: args.mr.as_deref(),
        status: args.status,
        notes: args.notes.as_deref(),
        worktree: args.worktree.as_deref(),
        machine: &machine,
    };
    let ts = now_iso();
    let entry = apply_set(&mut ledger, &params, &ts);
    let status_str = entry.status.as_str();
    let release_str = if entry.release.is_empty() {
        "-".to_string()
    } else {
        entry.release.clone()
    };
    let entry_id = entry.id.clone();
    save_ledger(&data_path, &mut ledger)?;
    println!("已更新：{entry_id} (status={status_str}, release={release_str})");
    Ok(())
}

fn cmd_done(args: &DoneArgs, ledger_dir: &Path, cwd: &Path) -> Result<()> {
    let (repo, branch) = resolve_repo_branch(args.repo.as_deref(), args.branch.as_deref(), cwd)?;
    let data_path = ledger_dir.join("branches.json");
    let mut ledger = load_ledger(&data_path)?;
    apply_done(&mut ledger, &repo, &branch, args.status, &now_iso())?;
    save_ledger(&data_path, &mut ledger)?;
    let status: wt_ledger::model::Status = args.status.into();
    println!("已标记 {repo}::{branch} -> {}", status.as_str());
    Ok(())
}

fn cmd_list(args: &ListArgs, ledger_dir: &Path) -> Result<()> {
    let data_path = ledger_dir.join("branches.json");
    let ledger = load_ledger(&data_path)?;
    let filter = ListFilter {
        release: args.release.as_deref(),
        status: args.status,
        repo: args.repo.as_deref(),
        machine: args.machine.as_deref(),
    };
    let filtered = filter_entries(&ledger.entries, &filter);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&filtered)?);
    } else {
        println!("{}", format_cli_table(&filtered));
    }
    Ok(())
}

fn cmd_audit(args: &AuditArgs, ledger_dir: &Path) -> Result<()> {
    let data_path = ledger_dir.join("branches.json");
    let ledger = load_ledger(&data_path)?;
    let report = build_audit_report(
        &ledger,
        args.stale_days,
        args.machine.as_deref(),
        args.include_main,
        None,
    )?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", format_audit_report(&report));
    }
    Ok(())
}

fn cmd_render(ledger_dir: &Path) -> Result<()> {
    let data_path = ledger_dir.join("branches.json");
    if !data_path.exists() {
        bail!("数据文件不存在：{}", data_path.display());
    }
    let ledger = load_ledger(&data_path)?;
    let md_path = ledger_dir.join("BRANCHES.md");
    fs::write(&md_path, render_markdown(&ledger))
        .with_context(|| format!("failed to write {}", md_path.display()))?;
    println!("已重新渲染：{}", md_path.display());
    Ok(())
}

fn cmd_pull(ledger_dir: &Path) -> Result<()> {
    let out = git_pull(ledger_dir)?;
    if !out.is_empty() {
        print!("{out}");
    }
    Ok(())
}

fn cmd_push(ledger_dir: &Path) -> Result<()> {
    if !git_push(ledger_dir)? {
        println!("branches.json 与 BRANCHES.md 无变更，无需推送。");
    }
    Ok(())
}
