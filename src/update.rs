// INPUT: 配置文件路径、环境变量开关（WT_LEDGER_NO_AUTO_UPDATE）与 GitHub Releases 远端元数据。
// OUTPUT: wtl update 子命令实现、后台静默更新线程 spawn_background_update、状态枚举 UpdateNotice 与 Windows 旧文件清理。
// POS: 零额外依赖的跨平台自更新层（curl/PowerShell 下载 + SHA-256 校验 + 安全原地替换）。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const REPO: &str = "YangEhz/wt-ledger";
pub const CHECK_INTERVAL_SECS: u64 = 86_400;
pub const NO_AUTO_UPDATE_ENV: &str = "WT_LEDGER_NO_AUTO_UPDATE";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Persistent update check state stored beside `config.json` as `update_state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateState {
    #[serde(default)]
    pub last_checked_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

/// Update status displayed in TUI and Web top bars.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "version", rename_all = "snake_case")]
pub enum UpdateNotice {
    #[default]
    None,
    Installed(String),
    Available(String),
}

impl UpdateNotice {
    /// Human-readable status line for CLI / TUI / Web banners.
    pub fn display_text(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Installed(v) => Some(format!("✓ Update installed ({v}) · Restart to update")),
            Self::Available(v) => Some(format!("↑ {v} 可用 (wtl update)")),
        }
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir)
            .with_context(|| format!("failed to create temp dir: {}", dir.display()))?;
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Normalize a version string to always carry a single leading `v` (e.g. `"0.3.2"` -> `"v0.3.2"`).
pub fn format_version_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    format!("v{stripped}")
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = stripped.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Compare two `major.minor.patch` versions (with optional `v` prefix).
/// Returns `true` strictly when `latest > current`. Invalid strings return `false`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Parse the first 64-char hex SHA-256 digest from a checksum file or tool output.
pub fn parse_sha256_file(content: &str) -> Option<String> {
    let token = content.split_whitespace().next()?;
    let lower = token.to_ascii_lowercase();
    if lower.len() == 64 && lower.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(lower)
    } else {
        None
    }
}

/// Return `true` when `WT_LEDGER_NO_AUTO_UPDATE` is set to `1`, `true`, or `yes`.
pub fn is_auto_update_disabled() -> bool {
    is_disabled_value(env::var(NO_AUTO_UPDATE_ENV).ok().as_deref())
}

fn is_disabled_value(val: Option<&str>) -> bool {
    matches!(
        val.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// Resolve `update_state.json` beside `config.json`.
pub fn state_file_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("update_state.json")
}

/// Load `update_state.json`; missing or corrupted file yields default state.
pub fn load_update_state(config_path: &Path) -> UpdateState {
    let path = state_file_path(config_path);
    let Ok(raw) = fs::read_to_string(&path) else {
        return UpdateState::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Persist `update_state.json` beside `config.json`.
pub fn save_update_state(config_path: &Path, state: &UpdateState) -> Result<()> {
    let path = state_file_path(config_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create state dir: {}", parent.display()))?;
    }
    let mut json =
        serde_json::to_string_pretty(state).context("failed to serialize update_state")?;
    json.push('\n');
    fs::write(&path, json).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Map current `(OS, ARCH)` to the GitHub Release asset archive filename.
pub fn release_archive_name() -> Option<&'static str> {
    release_archive_name_for(env::consts::OS, env::consts::ARCH)
}

fn release_archive_name_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("wt-ledger-aarch64-apple-darwin.tar.gz"),
        ("macos", "x86_64") => Some("wt-ledger-x86_64-apple-darwin.tar.gz"),
        ("linux", "x86_64") => Some("wt-ledger-x86_64-unknown-linux-gnu.tar.gz"),
        ("windows", "x86_64") => Some("wt-ledger-x86_64-pc-windows-msvc.zip"),
        _ => None,
    }
}

/// Silently remove leftover `wtl.exe.old` created during a previous Windows self-update.
/// No-op on non-Windows platforms.
pub fn cleanup_old_binary() {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = env::current_exe() {
            let old_path = windows_old_exe_path(&exe);
            if old_path.exists() {
                let _ = fs::remove_file(&old_path);
            }
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_old_exe_path(exe: &Path) -> PathBuf {
    let mut os_str = exe.as_os_str().to_os_string();
    os_str.push(".old");
    PathBuf::from(os_str)
}

/// Evaluate cached `update_state.json` without performing network I/O.
/// Returns `Some(notice)` when no background check should be launched.
fn evaluate_cached_state(
    state: &UpdateState,
    current_version: &str,
    now_epoch: u64,
) -> Option<UpdateNotice> {
    if let Some(installed) = state.installed_version.as_deref() {
        if is_newer_version(current_version, installed) {
            return Some(UpdateNotice::Installed(format_version_tag(installed)));
        }
    }
    if state.last_checked_epoch > 0
        && now_epoch.saturating_sub(state.last_checked_epoch) < CHECK_INTERVAL_SECS
    {
        if let Some(latest) = state.latest_version.as_deref() {
            if is_newer_version(current_version, latest) {
                return Some(UpdateNotice::Available(format_version_tag(latest)));
            }
        }
        return Some(UpdateNotice::None);
    }
    None
}

/// Spawn a non-blocking background update check/install thread unless disabled or throttled.
pub fn spawn_background_update(config_path: PathBuf) -> Arc<Mutex<UpdateNotice>> {
    spawn_background_update_with(
        config_path,
        CURRENT_VERSION,
        is_auto_update_disabled(),
        now_epoch_secs(),
    )
}

fn spawn_background_update_with(
    config_path: PathBuf,
    current_version: &'static str,
    disabled: bool,
    now_epoch: u64,
) -> Arc<Mutex<UpdateNotice>> {
    if disabled {
        return Arc::new(Mutex::new(UpdateNotice::None));
    }

    let cached = load_update_state(&config_path);
    if let Some(cached_notice) = evaluate_cached_state(&cached, current_version, now_epoch) {
        return Arc::new(Mutex::new(cached_notice));
    }

    let notice = Arc::new(Mutex::new(UpdateNotice::None));
    let notice_bg = Arc::clone(&notice);
    thread::spawn(move || {
        background_update_worker(&config_path, current_version, &notice_bg);
    });
    notice
}

fn background_update_worker(
    config_path: &Path,
    current_version: &str,
    notice: &Arc<Mutex<UpdateNotice>>,
) {
    let Ok(latest_tag) = fetch_latest_tag() else {
        return;
    };
    let latest_norm = format_version_tag(&latest_tag);
    let mut state = UpdateState {
        last_checked_epoch: now_epoch_secs(),
        latest_version: Some(latest_norm.clone()),
        installed_version: None,
    };

    if !is_newer_version(current_version, &latest_norm) {
        let _ = save_update_state(config_path, &state);
        return;
    }

    match download_and_install(&latest_norm) {
        Ok(()) => {
            state.installed_version = Some(latest_norm.clone());
            let _ = save_update_state(config_path, &state);
            if let Ok(mut guard) = notice.lock() {
                *guard = UpdateNotice::Installed(latest_norm);
            }
        }
        Err(_) => {
            let _ = save_update_state(config_path, &state);
            if let Ok(mut guard) = notice.lock() {
                *guard = UpdateNotice::Available(latest_norm);
            }
        }
    }
}

/// Execute `wtl update [--check]` synchronously, bypassing the 24h throttle cache.
pub fn cmd_update(config_path: &Path, check_only: bool) -> Result<()> {
    let current_tag = format_version_tag(CURRENT_VERSION);
    println!("当前版本：{current_tag}");
    println!("正在检查 {REPO} 最新版本...");

    let latest_raw = fetch_latest_tag()?;
    let latest_tag = format_version_tag(&latest_raw);
    println!("最新版本：{latest_tag}");

    let mut state = UpdateState {
        last_checked_epoch: now_epoch_secs(),
        latest_version: Some(latest_tag.clone()),
        installed_version: None,
    };

    if !is_newer_version(CURRENT_VERSION, &latest_tag) {
        let _ = save_update_state(config_path, &state);
        println!("当前已是最新版本（{current_tag}），无需升级。");
        return Ok(());
    }

    if check_only {
        let _ = save_update_state(config_path, &state);
        println!("发现新版本 {latest_tag}（当前 {current_tag}），运行 `wtl update` 即可一键升级。");
        return Ok(());
    }

    println!("正在下载并校验 {latest_tag}...");
    download_and_install(&latest_tag)?;
    state.installed_version = Some(latest_tag.clone());
    let _ = save_update_state(config_path, &state);
    println!("✓ 已成功升级至 {latest_tag}！重新运行 wtl 即可使用新版本。");
    Ok(())
}

fn fetch_latest_tag() -> Result<String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = http_get_text(&url)?;
    let parsed: Value =
        serde_json::from_str(&body).context("failed to parse GitHub releases/latest JSON")?;
    let tag = parsed
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("GitHub releases/latest JSON missing tag_name")?;
    Ok(tag.to_string())
}

#[cfg(not(target_os = "windows"))]
fn http_get_text(url: &str) -> Result<String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: wt-ledger",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .context("failed to spawn curl")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("curl 请求失败（{}）：{}", out.status, stderr.trim());
    }
    String::from_utf8(out.stdout).context("GitHub API response is not valid UTF-8")
}

#[cfg(target_os = "windows")]
fn http_get_text(url: &str) -> Result<String> {
    if let Ok(out) = Command::new("curl.exe")
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: wt-ledger",
            url,
        ])
        .stdin(Stdio::null())
        .output()
    {
        if out.status.success() {
            return String::from_utf8(out.stdout).context("GitHub API response is not valid UTF-8");
        }
    }

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; \
         (Invoke-RestMethod -Uri '{}' -TimeoutSec 8 -Headers @{{'User-Agent'='wt-ledger'}} | ConvertTo-Json -Compress)",
        escape_ps_single_quoted(url)
    );
    run_powershell_capture(&script)
}

#[cfg(not(target_os = "windows"))]
fn http_download_file(url: &str, dest: &Path) -> Result<()> {
    let status = Command::new("curl")
        .args(["-fsSL", "--max-time", "30", url, "-o"])
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .context("failed to spawn curl for download")?;
    if !status.success() {
        bail!("下载失败（{url}，退出码 {status}）");
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn http_download_file(url: &str, dest: &Path) -> Result<()> {
    if let Ok(status) = Command::new("curl.exe")
        .args(["-fsSL", "--max-time", "30", url, "-o"])
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        if status.success() {
            return Ok(());
        }
    }

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; \
         Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing -TimeoutSec 30",
        escape_ps_single_quoted(url),
        escape_ps_single_quoted(&dest.to_string_lossy())
    );
    let _ = run_powershell_capture(&script)?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn compute_sha256(file: &Path) -> Result<String> {
    let candidates: &[(&str, &[&str])] = &[("shasum", &["-a", "256"]), ("sha256sum", &[])];
    for (cmd, args) in candidates {
        let Ok(out) = Command::new(cmd)
            .args(*args)
            .arg(file)
            .stdin(Stdio::null())
            .output()
        else {
            continue;
        };
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Some(hash) = parse_sha256_file(&stdout) {
                return Ok(hash);
            }
        }
    }
    bail!("未找到可用的 SHA-256 校验工具（shasum / sha256sum），已中止升级")
}

#[cfg(target_os = "windows")]
fn compute_sha256(file: &Path) -> Result<String> {
    let script = format!(
        "(Get-FileHash -LiteralPath '{}' -Algorithm SHA256).Hash",
        escape_ps_single_quoted(&file.to_string_lossy())
    );
    let out = run_powershell_capture(&script)?;
    parse_sha256_file(&out).context("无法解析 Get-FileHash 输出的 SHA-256")
}

#[cfg(not(target_os = "windows"))]
fn extract_binary(archive: &Path, extract_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(extract_dir)?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(extract_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("failed to spawn tar")?;
    if !status.success() {
        bail!("tar 解压失败（退出码 {status}）");
    }
    let bin = extract_dir.join("wtl");
    if !bin.is_file() {
        bail!("压缩包中未找到 wtl 可执行文件");
    }
    Ok(bin)
}

#[cfg(target_os = "windows")]
fn extract_binary(archive: &Path, extract_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(extract_dir)?;
    let script = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        escape_ps_single_quoted(&archive.to_string_lossy()),
        escape_ps_single_quoted(&extract_dir.to_string_lossy())
    );
    let _ = run_powershell_capture(&script)?;
    let bin = extract_dir.join("wtl.exe");
    if !bin.is_file() {
        bail!("压缩包中未找到 wtl.exe 可执行文件");
    }
    Ok(bin)
}

#[cfg(target_os = "windows")]
fn escape_ps_single_quoted(s: &str) -> String {
    s.replace('\'', "''")
}

#[cfg(target_os = "windows")]
fn run_powershell_capture(script: &str) -> Result<String> {
    for shell in ["pwsh", "powershell"] {
        let Ok(out) = Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::null())
            .output()
        else {
            continue;
        };
        if out.status.success() {
            return String::from_utf8(out.stdout).context("PowerShell output is not valid UTF-8");
        }
    }
    bail!("PowerShell 执行失败（未找到 pwsh/powershell 或命令返回非零状态）")
}

fn download_and_install(tag: &str) -> Result<()> {
    let archive_name = release_archive_name().with_context(|| {
        format!(
            "当前平台 ({}/{}) 暂无预编译 Release 包，请使用 cargo install 更新",
            env::consts::OS,
            env::consts::ARCH
        )
    })?;
    let current_exe =
        env::current_exe().context("无法确定当前可执行文件路径（std::env::current_exe）")?;

    let tmp = TempDirGuard::create("wt-ledger-update")?;
    let archive_path = tmp.path().join(archive_name);
    let sha_path = tmp.path().join(format!("{archive_name}.sha256"));
    let extract_dir = tmp.path().join("extract");

    let base_url = format!("https://github.com/{REPO}/releases/download/{tag}");
    http_download_file(&format!("{base_url}/{archive_name}"), &archive_path)?;
    http_download_file(&format!("{base_url}/{archive_name}.sha256"), &sha_path)?;

    let expected_raw = fs::read_to_string(&sha_path)
        .with_context(|| format!("读取校验文件失败：{}", sha_path.display()))?;
    let expected =
        parse_sha256_file(&expected_raw).context("SHA-256 校验文件格式无效，已中止升级")?;
    let actual = compute_sha256(&archive_path)?;
    if actual != expected {
        bail!("SHA-256 校验不通过！expected={expected} actual={actual}");
    }

    let extracted_bin = extract_binary(&archive_path, &extract_dir)?;
    replace_current_binary(&current_exe, &extracted_bin)
}

#[cfg(unix)]
fn replace_current_binary(current_exe: &Path, new_bin: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let exe_dir = current_exe.parent().context("当前可执行文件缺少父目录")?;
    let staged = exe_dir.join(format!(".wtl.new.{}", std::process::id()));

    fs::copy(new_bin, &staged)
        .with_context(|| format!("无法写入目标目录 {}（可能缺少写权限）", exe_dir.display()))?;

    let apply = (|| -> Result<()> {
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .context("设置新二进制可执行权限失败")?;
        fs::rename(&staged, current_exe).with_context(|| {
            format!(
                "原子替换可执行文件失败：{} -> {}",
                staged.display(),
                current_exe.display()
            )
        })?;
        Ok(())
    })();

    if apply.is_err() {
        let _ = fs::remove_file(&staged);
    }
    apply
}

#[cfg(target_os = "windows")]
fn replace_current_binary(current_exe: &Path, new_bin: &Path) -> Result<()> {
    let exe_dir = current_exe.parent().context("当前可执行文件缺少父目录")?;
    let staged = exe_dir.join(format!("wtl.exe.new.{}", std::process::id()));
    let old_exe = windows_old_exe_path(current_exe);

    fs::copy(new_bin, &staged)
        .with_context(|| format!("无法写入目标目录 {}（可能缺少写权限）", exe_dir.display()))?;

    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }

    if let Err(err) = fs::rename(current_exe, &old_exe) {
        let _ = fs::remove_file(&staged);
        return Err(err).with_context(|| format!("重命名旧二进制失败：{}", current_exe.display()));
    }

    if let Err(err) = fs::rename(&staged, current_exe) {
        let _ = fs::rename(&old_exe, current_exe);
        let _ = fs::remove_file(&staged);
        return Err(err).with_context(|| format!("替换新二进制失败：{}", current_exe.display()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_newer_version_handles_boundaries_and_prefixes() {
        assert!(is_newer_version("0.3.1", "0.3.2"));
        assert!(!is_newer_version("0.3.1", "0.3.1"));
        assert!(!is_newer_version("0.10.0", "0.9.9"));
        assert!(is_newer_version("0.9.9", "0.10.0"));
        assert!(is_newer_version("v0.3.1", "v0.3.2"));
        assert!(is_newer_version("0.3.1", "V1.0.0"));
        assert!(!is_newer_version("v0.3.2", "0.3.1"));
        assert!(!is_newer_version("invalid", "0.3.2"));
        assert!(!is_newer_version("0.3.1", "invalid"));
        assert!(!is_newer_version("0.3", "0.3.2"));
        assert!(!is_newer_version("0.3.1.0", "0.3.2"));
        assert!(!is_newer_version("", "0.3.2"));
    }

    #[test]
    fn parse_sha256_file_handles_standard_and_uppercase() {
        let lower = "a".repeat(64);
        let upper = "ABCDEF0123456789".repeat(4);

        assert_eq!(
            parse_sha256_file(&format!("{lower}  wt-ledger-aarch64-apple-darwin.tar.gz\n")),
            Some(lower.clone())
        );
        assert_eq!(
            parse_sha256_file(&format!("{upper} *wt-ledger.zip")),
            Some(upper.to_ascii_lowercase())
        );
        assert_eq!(parse_sha256_file(&lower), Some(lower));
        assert_eq!(parse_sha256_file("short_hash  file.tar.gz"), None);
        assert_eq!(parse_sha256_file(&format!("{}z", "a".repeat(63))), None);
        assert_eq!(parse_sha256_file("   \n"), None);
    }

    #[test]
    fn update_state_24h_throttle_and_persistence() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let now = 1_700_100_000u64;

        // Fresh state: not throttled -> None (should trigger check)
        let fresh = load_update_state(&cfg_path);
        assert_eq!(evaluate_cached_state(&fresh, "0.3.1", now), None);

        // Within 24h and newer latest_version -> Available without network
        let state_avail = UpdateState {
            last_checked_epoch: now - 3_600,
            latest_version: Some("v0.3.2".to_string()),
            installed_version: None,
        };
        save_update_state(&cfg_path, &state_avail).unwrap();
        let reloaded = load_update_state(&cfg_path);
        assert_eq!(reloaded, state_avail);
        assert_eq!(
            evaluate_cached_state(&reloaded, "0.3.1", now),
            Some(UpdateNotice::Available("v0.3.2".to_string()))
        );

        // Within 24h and up to date -> None notice (still throttled, no network)
        assert_eq!(
            evaluate_cached_state(&reloaded, "0.3.2", now),
            Some(UpdateNotice::None)
        );

        // Past 24h -> None (cache expired, should check again)
        let expired = UpdateState {
            last_checked_epoch: now - CHECK_INTERVAL_SECS - 1,
            latest_version: Some("v0.3.2".to_string()),
            installed_version: None,
        };
        assert_eq!(evaluate_cached_state(&expired, "0.3.1", now), None);

        // Already installed newer version on disk -> Installed immediately even if expired
        let installed = UpdateState {
            last_checked_epoch: now - CHECK_INTERVAL_SECS - 10,
            latest_version: Some("v0.3.3".to_string()),
            installed_version: Some("v0.3.3".to_string()),
        };
        assert_eq!(
            evaluate_cached_state(&installed, "0.3.1", now),
            Some(UpdateNotice::Installed("v0.3.3".to_string()))
        );
    }

    #[test]
    fn no_auto_update_env_switch_disables_background_update() {
        assert!(is_disabled_value(Some("1")));
        assert!(is_disabled_value(Some("true")));
        assert!(is_disabled_value(Some("TRUE")));
        assert!(is_disabled_value(Some(" yes ")));
        assert!(!is_disabled_value(Some("0")));
        assert!(!is_disabled_value(Some("false")));
        assert!(!is_disabled_value(Some("")));
        assert!(!is_disabled_value(None));

        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.json");
        // Even with cached installed_version, disabled=true returns None immediately.
        let state = UpdateState {
            last_checked_epoch: 1_700_000_000,
            latest_version: Some("v0.9.0".to_string()),
            installed_version: Some("v0.9.0".to_string()),
        };
        save_update_state(&cfg_path, &state).unwrap();

        let notice = spawn_background_update_with(cfg_path, "0.3.1", true, 1_700_000_100);
        assert_eq!(*notice.lock().unwrap(), UpdateNotice::None);
    }

    #[test]
    fn release_archive_name_maps_supported_targets() {
        assert_eq!(
            release_archive_name_for("macos", "aarch64"),
            Some("wt-ledger-aarch64-apple-darwin.tar.gz")
        );
        assert_eq!(
            release_archive_name_for("macos", "x86_64"),
            Some("wt-ledger-x86_64-apple-darwin.tar.gz")
        );
        assert_eq!(
            release_archive_name_for("linux", "x86_64"),
            Some("wt-ledger-x86_64-unknown-linux-gnu.tar.gz")
        );
        assert_eq!(
            release_archive_name_for("windows", "x86_64"),
            Some("wt-ledger-x86_64-pc-windows-msvc.zip")
        );
        assert_eq!(release_archive_name_for("freebsd", "x86_64"), None);
    }

    #[test]
    fn windows_old_exe_path_appends_dot_old() {
        assert_eq!(
            windows_old_exe_path(Path::new(r"C:\bin\wtl.exe")),
            PathBuf::from(r"C:\bin\wtl.exe.old")
        );
    }
}
