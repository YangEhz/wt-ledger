// INPUT: 台账目录路径、工作区根目录、当前机器标识以及终端键盘/鼠标事件流。
// OUTPUT: 全屏交互式 TUI 生命周期管理、事件循环与剪贴板/浏览器/Git 副作用执行。
// POS: TUI 入口与运行时层，桥接 crossterm 终端事件、App 状态机与 ui 渲染。

pub mod app;
pub mod ui;

use std::io::{self, Stdout, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::config::{load_config, save_config};
use crate::git::{git_pull, git_push, remove_local_worktree, scan_root_worktrees};
use crate::model::{load_ledger, now_iso, save_ledger};
use crate::sync::{apply_sync, resolve_allowed_repos};
use crate::tui::app::{App, AppEffect, ToastLevel};
use crate::update::{spawn_background_update, UpdateNotice};

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("failed to enable raw mode")?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
            let _ = disable_raw_mode();
            return Err(err).context("failed to enter alternate screen");
        }
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(err) => {
                restore_terminal_raw();
                return Err(err).context("failed to initialize ratatui terminal");
            }
        };
        let _ = terminal.clear();
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.terminal.show_cursor();
        restore_terminal_raw();
    }
}

fn restore_terminal_raw() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen, DisableMouseCapture);
}

/// Launch the interactive full-screen TUI dashboard.
pub fn run_tui(
    ledger_dir: &Path,
    workspace_root: &Path,
    current_machine: &str,
    config_path: &Path,
) -> Result<()> {
    let data_path = ledger_dir.join("branches.json");
    let ledger = load_ledger(&data_path)?;
    let mut app = App::new(
        ledger,
        Some(data_path),
        workspace_root.to_path_buf(),
        current_machine.to_string(),
    );
    let update_handle = spawn_background_update(config_path.to_path_buf());
    sync_update_notice(&mut app, &update_handle);

    if let Ok(cfg) = load_config(Some(config_path)) {
        if !cfg.onboarding_seen {
            app.open_onboarding();
        }
    }

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_raw();
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter()?;
    let result = event_loop(
        &mut guard.terminal,
        &mut app,
        ledger_dir,
        workspace_root,
        config_path,
        &update_handle,
    );
    drop(guard);
    result
}

fn sync_update_notice(app: &mut App, update_handle: &Arc<Mutex<UpdateNotice>>) {
    if let Ok(guard) = update_handle.try_lock() {
        if app.update_notice != *guard {
            app.update_notice = guard.clone();
        }
    }
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    ledger_dir: &Path,
    workspace_root: &Path,
    config_path: &Path,
    update_handle: &Arc<Mutex<UpdateNotice>>,
) -> Result<()> {
    loop {
        sync_update_notice(app, update_handle);
        terminal.draw(|frame| ui::render(frame, app))?;

        if !event::poll(Duration::from_millis(120))? {
            continue;
        }
        let effect = match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => app.handle_key(key),
            Event::Mouse(mouse) => app.handle_mouse(mouse),
            _ => None,
        };

        if let Some(eff) = effect {
            if matches!(eff, AppEffect::Quit) {
                break;
            }
            execute_effect(eff, app, ledger_dir, workspace_root, config_path);
        }
    }
    Ok(())
}

fn execute_effect(
    effect: AppEffect,
    app: &mut App,
    ledger_dir: &Path,
    workspace_root: &Path,
    config_path: &Path,
) {
    match effect {
        AppEffect::Quit => {}
        AppEffect::MarkOnboardingSeen => {
            if let Ok(mut cfg) = load_config(Some(config_path)) {
                if !cfg.onboarding_seen {
                    cfg.onboarding_seen = true;
                    let _ = save_config(Some(config_path), &cfg);
                }
            }
        }
        AppEffect::CopyToClipboard { text, success_msg } => match copy_to_clipboard(&text) {
            Ok(()) => app.set_toast(ToastLevel::Success, success_msg),
            Err(err) => app.set_toast(ToastLevel::Error, format!("复制到剪贴板失败：{err}")),
        },
        AppEffect::OpenUrl(url) => match open_in_browser(&url) {
            Ok(()) => app.set_toast(ToastLevel::Success, format!("已打开：{url}")),
            Err(err) => app.set_toast(ToastLevel::Error, format!("打开链接失败：{err}")),
        },
        AppEffect::RunSync => match run_sync_and_reload(app, ledger_dir, workspace_root) {
            Ok((synced, removed)) => app.set_toast(
                ToastLevel::Success,
                format!(
                    "[{}] sync 完成：更新 {synced} 条，清理本机残留 {removed} 条",
                    app.current_machine
                ),
            ),
            Err(err) => app.set_toast(ToastLevel::Error, format!("sync 失败：{err}")),
        },
        AppEffect::RunPullPush => match run_pull_push(app, ledger_dir) {
            Ok(pushed) => {
                let msg = if pushed {
                    "已拉取并推送最新台账到 origin"
                } else {
                    "已从 origin 拉取最新台账（本地无待推送变更）"
                };
                app.set_toast(ToastLevel::Success, msg);
            }
            Err(err) => app.set_toast(ToastLevel::Error, format!("同步远端失败：{err}")),
        },
        AppEffect::DeleteWorktree {
            repo,
            branch,
            machine,
            worktree_abs,
            is_main_wt,
            force,
        } => {
            match remove_local_worktree(
                &app.current_machine,
                &machine,
                is_main_wt,
                &worktree_abs,
                force,
            ) {
                Ok(()) => {
                    if run_sync_and_reload(app, ledger_dir, workspace_root).is_err() {
                        prune_deleted_machine_record(app, &repo, &branch, &machine);
                    }
                    app.set_toast(
                        ToastLevel::Success,
                        format!("已安全删除 worktree：{repo}::{branch}"),
                    );
                }
                Err(err) => app.set_toast(ToastLevel::Error, format!("删除失败：{err}")),
            }
        }
    }
}

fn run_sync_and_reload(
    app: &mut App,
    ledger_dir: &Path,
    workspace_root: &Path,
) -> Result<(usize, usize)> {
    let data_path = ledger_dir.join("branches.json");
    let mut ledger = load_ledger(&data_path)?;
    let allowed = resolve_allowed_repos(false, None, &ledger);
    let discovered = scan_root_worktrees(workspace_root, ledger_dir, allowed.as_ref(), false)?;
    let (synced, removed) = apply_sync(
        &mut ledger,
        &discovered,
        &app.current_machine,
        false,
        &now_iso(),
        allowed.as_ref(),
        false,
    );
    save_ledger(&data_path, &mut ledger)?;
    app.reload_ledger(ledger);
    Ok((synced, removed))
}

fn prune_deleted_machine_record(app: &mut App, repo: &str, branch: &str, machine: &str) {
    let ts = now_iso();
    for entry in &mut app.ledger.entries {
        if entry.repo == repo && entry.branch == branch {
            entry.machines.remove(machine);
            entry.updated_at = ts.clone();
        }
    }
    app.ledger.updated_at = ts;
    if let Some(path) = app.data_path.clone() {
        let _ = save_ledger(&path, &mut app.ledger);
    }
    app.rebuild_views();
}

fn run_pull_push(app: &mut App, ledger_dir: &Path) -> Result<bool> {
    git_pull(ledger_dir)?;
    let data_path = ledger_dir.join("branches.json");
    let ledger = load_ledger(&data_path)?;
    app.reload_ledger(ledger);
    git_push(ledger_dir)
}

#[cfg(any(target_os = "windows", test))]
fn encode_utf16_le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn copy_to_clipboard(text: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        pipe_to_command("pbcopy", &[], text.as_bytes())
    }
    #[cfg(target_os = "windows")]
    {
        let utf16 = encode_utf16_le_with_bom(text);
        pipe_to_command("clip", &[], &utf16)
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (cmd, args) in candidates {
            if pipe_to_command(cmd, args, text.as_bytes()).is_ok() {
                return Ok(());
            }
        }
        bail!("未找到可用的剪贴板工具（wl-copy / xclip / xsel）");
    }
}

fn pipe_to_command(cmd: &str, args: &[&str], input: &[u8]) -> Result<()> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to spawn {cmd}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("{cmd} exited with status {status}");
    }
    Ok(())
}

fn open_in_browser(url: &str) -> Result<()> {
    let safe_url = crate::web::validate_http_url(url)?;
    #[cfg(target_os = "macos")]
    let (cmd, args): (&str, Vec<&str>) = ("open", vec![safe_url]);
    #[cfg(target_os = "windows")]
    let (cmd, args): (&str, Vec<&str>) = ("cmd", vec!["/C", "start", "", safe_url]);
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let (cmd, args): (&str, Vec<&str>) = ("xdg-open", vec![safe_url]);

    let status = Command::new(cmd)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| format!("failed to spawn {cmd}"))?;
    if !status.success() {
        bail!("{cmd} exited with status {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_utf16_le_with_bom_encodes_ascii_and_unicode() {
        let encoded = encode_utf16_le_with_bom("hi台");
        // BOM (FF FE), 'h' (68 00), 'i' (69 00), '台' U+53F0 -> F0 53
        assert_eq!(
            encoded,
            vec![0xFF, 0xFE, 0x68, 0x00, 0x69, 0x00, 0xF0, 0x53]
        );
    }
}
