// INPUT: CLI 参数、环境变量（WT_LEDGER_DIR / WT_LEDGER_MACHINE）、配置文件与本机 hostname。
// OUTPUT: AppConfig 读写函数以及台账目录、机器标识、工作区根目录的优先级解析逻辑。
// POS: 配置与环境解析层，确保零硬编码并支持 --config 隔离测试。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

fn is_false(v: &bool) -> bool {
    !*v
}

/// Persistent user configuration stored at `~/.config/wt-ledger/config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub onboarding_seen: bool,
}

/// Default config path:
/// - Windows: `%APPDATA%\wt-ledger\config.json` > `%USERPROFILE%\.config\wt-ledger\config.json`
/// - Unix: `$XDG_CONFIG_HOME/wt-ledger/config.json` > `$HOME/.config/wt-ledger/config.json`
pub fn default_config_path() -> Result<PathBuf> {
    default_config_path_with(
        cfg!(target_os = "windows"),
        non_empty_env("APPDATA").as_deref(),
        non_empty_env("USERPROFILE").as_deref(),
        non_empty_env("XDG_CONFIG_HOME").as_deref(),
        non_empty_env("HOME").as_deref(),
    )
}

fn default_config_path_with(
    is_windows: bool,
    appdata: Option<&str>,
    userprofile: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf> {
    let clean = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    if is_windows {
        if let Some(dir) = clean(appdata) {
            return Ok(dir.join("wt-ledger").join("config.json"));
        }
        if let Some(profile) = clean(userprofile).or_else(|| clean(home)) {
            return Ok(profile
                .join(".config")
                .join("wt-ledger")
                .join("config.json"));
        }
        anyhow::bail!("cannot determine config directory from APPDATA or USERPROFILE");
    }
    if let Some(xdg) = clean(xdg_config_home) {
        return Ok(xdg.join("wt-ledger").join("config.json"));
    }
    let home_dir = clean(home)
        .or_else(|| clean(userprofile))
        .context("cannot determine home directory from HOME or USERPROFILE")?;
    Ok(home_dir
        .join(".config")
        .join("wt-ledger")
        .join("config.json"))
}

/// Load `AppConfig` from the given path (or default path). Missing file returns default config.
pub fn load_config(config_override: Option<&Path>) -> Result<AppConfig> {
    let path = match config_override {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read config: {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("invalid config JSON in {}", path.display()))
}

/// Save `AppConfig` to the given path (or default path), creating parent directories if needed.
pub fn save_config(config_override: Option<&Path>, cfg: &AppConfig) -> Result<PathBuf> {
    let path = match config_override {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config dir: {}", parent.display()))?;
    }
    let mut json = serde_json::to_string_pretty(cfg).context("failed to serialize config")?;
    json.push('\n');
    fs::write(&path, json)
        .with_context(|| format!("failed to write config: {}", path.display()))?;
    Ok(path)
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key).ok().and_then(|v| {
        let trimmed = v.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

/// Detect local hostname and strip a trailing `.local` suffix.
pub fn detect_hostname() -> String {
    let raw = Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| non_empty_env("HOSTNAME"))
        .or_else(|| non_empty_env("COMPUTERNAME"))
        .unwrap_or_else(|| "unknown".to_string());
    strip_local_suffix(&raw)
}

fn strip_local_suffix(host: &str) -> String {
    if host.len() > 6 && host[host.len() - 6..].eq_ignore_ascii_case(".local") {
        host[..host.len() - 6].to_string()
    } else {
        host.to_string()
    }
}

/// Resolve machine identifier:
/// `--machine` > `WT_LEDGER_MACHINE` > `config.machine` > local hostname (without `.local`).
pub fn resolve_machine(cli_machine: Option<&str>, cfg: &AppConfig) -> String {
    if let Some(m) = cli_machine.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_string();
    }
    if let Some(m) = non_empty_env("WT_LEDGER_MACHINE") {
        return m;
    }
    if let Some(m) = cfg
        .machine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return m.to_string();
    }
    detect_hostname()
}

/// Resolve ledger directory:
/// `--dir` > `WT_LEDGER_DIR` > `config.ledger_dir` > `cwd` (if `branches.json` exists) > `./branch-ledger`.
pub fn resolve_ledger_dir(cli_dir: Option<&Path>, cfg: &AppConfig, cwd: &Path) -> PathBuf {
    if let Some(dir) = cli_dir {
        return dir.to_path_buf();
    }
    if let Some(env_dir) = non_empty_env("WT_LEDGER_DIR") {
        return PathBuf::from(env_dir);
    }
    if let Some(cfg_dir) = &cfg.ledger_dir {
        return cfg_dir.clone();
    }
    if cwd.join("branches.json").exists() {
        return cwd.to_path_buf();
    }
    cwd.join("branch-ledger")
}

/// Resolve workspace root for `sync`:
/// `--root` > `config.workspace_root` > parent of `ledger_dir` > `cwd`.
pub fn resolve_workspace_root(
    cli_root: Option<&Path>,
    cfg: &AppConfig,
    ledger_dir: &Path,
    cwd: &Path,
) -> PathBuf {
    if let Some(root) = cli_root {
        return crate::git::strip_windows_verbatim(root);
    }
    if let Some(cfg_root) = &cfg.workspace_root {
        return crate::git::strip_windows_verbatim(cfg_root);
    }
    let resolved_ledger = crate::git::canonicalize_clean(ledger_dir);
    resolved_ledger
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::git::strip_windows_verbatim(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_dot_local_case_insensitively() {
        assert_eq!(strip_local_suffix("dev-mac.local"), "dev-mac");
        assert_eq!(strip_local_suffix("dev-mac.LOCAL"), "dev-mac");
        assert_eq!(strip_local_suffix("dev-box"), "dev-box");
    }

    #[test]
    fn default_config_path_prefers_windows_appdata_then_userprofile() {
        let with_appdata = default_config_path_with(
            true,
            Some(r"C:\Users\dev\AppData\Roaming"),
            Some(r"C:\Users\dev"),
            Some("/ignored/xdg"),
            Some("/ignored/home"),
        )
        .unwrap();
        assert_eq!(
            with_appdata,
            PathBuf::from(r"C:\Users\dev\AppData\Roaming")
                .join("wt-ledger")
                .join("config.json")
        );

        let without_appdata =
            default_config_path_with(true, Some("  "), Some(r"C:\Users\dev"), None, None).unwrap();
        assert_eq!(
            without_appdata,
            PathBuf::from(r"C:\Users\dev")
                .join(".config")
                .join("wt-ledger")
                .join("config.json")
        );
    }

    #[test]
    fn default_config_path_prefers_unix_xdg_then_home() {
        let with_xdg = default_config_path_with(
            false,
            Some(r"C:\ignored"),
            None,
            Some("/tmp/xdg"),
            Some("/home/dev"),
        )
        .unwrap();
        assert_eq!(
            with_xdg,
            PathBuf::from("/tmp/xdg")
                .join("wt-ledger")
                .join("config.json")
        );

        let without_xdg =
            default_config_path_with(false, None, None, None, Some("/home/dev")).unwrap();
        assert_eq!(
            without_xdg,
            PathBuf::from("/home/dev")
                .join(".config")
                .join("wt-ledger")
                .join("config.json")
        );
    }

    #[test]
    fn ledger_dir_falls_back_to_cwd_when_branches_json_exists() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("branches.json"), "{}").unwrap();
        let resolved = resolve_ledger_dir(None, &AppConfig::default(), dir.path());
        if env::var("WT_LEDGER_DIR").is_err() {
            assert_eq!(resolved, dir.path());
        }
    }

    #[test]
    fn app_config_onboarding_seen_is_backwards_compatible() {
        // Legacy config JSON without `onboarding_seen` defaults to `false`.
        let legacy: AppConfig =
            serde_json::from_str(r#"{"machine":"host-a"}"#).expect("legacy config should parse");
        assert!(!legacy.onboarding_seen);

        // When `onboarding_seen` is false, serialization omits it.
        let json_default = serde_json::to_string(&legacy).unwrap();
        assert!(!json_default.contains("onboarding_seen"));

        // When `onboarding_seen` is true, it serializes and round-trips cleanly.
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");
        let mut cfg = legacy;
        cfg.onboarding_seen = true;
        save_config(Some(&cfg_path), &cfg).unwrap();
        let reloaded = load_config(Some(&cfg_path)).unwrap();
        assert!(reloaded.onboarding_seen);
        assert_eq!(reloaded.machine.as_deref(), Some("host-a"));
    }
}
