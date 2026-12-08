// INPUT: branches.json 文件内容、版本号/标签字符串与时间戳字符串。
// OUTPUT: Ledger/Entry/MachineState/Status 数据模型、JSON 读写排序与版本号语义解析函数。
// POS: 台账核心数据层，兼容 v1 JSON 格式并保留未知字段。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, SecondsFormat, TimeZone};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::render::render_markdown;

/// Branch lifecycle status stored in `branches.json`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Active,
    Ready,
    Merged,
    Archived,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Ready => "ready",
            Self::Merged => "merged",
            Self::Archived => "archived",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Active | Self::Ready)
    }

    pub fn is_done(self) -> bool {
        matches!(self, Self::Merged | Self::Archived)
    }
}

/// Terminal statuses accepted by the `done` subcommand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DoneStatus {
    Merged,
    Archived,
}

impl From<DoneStatus> for Status {
    fn from(value: DoneStatus) -> Self {
        match value {
            DoneStatus::Merged => Self::Merged,
            DoneStatus::Archived => Self::Archived,
        }
    }
}

fn default_version() -> u32 {
    1
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Top-level `branches.json` document (v1 compatible).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub include_repos: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repo_aliases: BTreeMap<String, String>,
    pub entries: Vec<Entry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Ledger {
    pub fn empty(timestamp: &str) -> Self {
        Self {
            version: 1,
            updated_at: timestamp.to_string(),
            include_repos: Vec::new(),
            repo_aliases: BTreeMap::new(),
            entries: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// A single `(repo, branch)` tracking record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub release: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub released_in: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub merged_auto: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual_status: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub auto_summary: String,
    #[serde(default)]
    pub mr: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub machines: BTreeMap<String, MachineState>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Entry {
    pub fn new(repo: &str, branch: &str, timestamp: &str) -> Self {
        Self {
            id: format!("{repo}::{branch}"),
            repo: repo.to_string(),
            branch: branch.to_string(),
            status: Status::Active,
            release: String::new(),
            released_in: String::new(),
            merged_auto: false,
            manual_status: false,
            summary: String::new(),
            auto_summary: String::new(),
            mr: String::new(),
            notes: String::new(),
            machines: BTreeMap::new(),
            created_at: timestamp.to_string(),
            updated_at: timestamp.to_string(),
            extra: BTreeMap::new(),
        }
    }
}

/// Per-machine checkout metadata for an entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MachineState {
    #[serde(default)]
    pub worktree: String,
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub dirty: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_commit_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_main_wt: Option<bool>,
    #[serde(default)]
    pub last_seen_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Current local time formatted as ISO-8601 without subseconds.
pub fn now_iso() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// Parse an ISO-8601 / RFC-3339 timestamp string into a fixed-offset `DateTime`.
pub fn parse_iso_datetime(ts: &str) -> Option<DateTime<FixedOffset>> {
    let cleaned = ts.trim();
    if cleaned.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(cleaned) {
        return Some(dt);
    }
    let naive = NaiveDateTime::parse_from_str(cleaned, "%Y-%m-%dT%H:%M:%S").ok()?;
    let local_dt = Local.from_local_datetime(&naive).earliest()?;
    Some(local_dt.fixed_offset())
}

/// Sort entries deterministically by `(repo, branch)`.
pub fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| (&a.repo, &a.branch).cmp(&(&b.repo, &b.branch)));
}

/// Resolve display alias for a repository name.
pub fn short_repo_name<'a>(repo: &'a str, aliases: &'a BTreeMap<String, String>) -> &'a str {
    aliases.get(repo).map(String::as_str).unwrap_or(repo)
}

/// Load `branches.json`, returning an empty ledger when the file does not exist yet.
pub fn load_ledger(data_path: &Path) -> Result<Ledger> {
    if !data_path.exists() {
        return Ok(Ledger::empty(&now_iso()));
    }
    let raw = fs::read_to_string(data_path)
        .with_context(|| format!("failed to read ledger file: {}", data_path.display()))?;
    let mut ledger: Ledger = serde_json::from_str(&raw)
        .with_context(|| format!("invalid ledger format in {}", data_path.display()))?;
    if ledger.updated_at.is_empty() {
        ledger.updated_at = now_iso();
    }
    Ok(ledger)
}

/// Save sorted `branches.json` and regenerate sibling `BRANCHES.md`.
pub fn save_ledger(data_path: &Path, ledger: &mut Ledger) -> Result<PathBuf> {
    sort_entries(&mut ledger.entries);
    if let Some(parent) = data_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }
    let mut json = serde_json::to_string_pretty(ledger).context("failed to serialize ledger")?;
    json.push('\n');
    fs::write(data_path, json)
        .with_context(|| format!("failed to write ledger file: {}", data_path.display()))?;

    let md_path = data_path.with_file_name("BRANCHES.md");
    let markdown = render_markdown(ledger);
    fs::write(&md_path, markdown)
        .with_context(|| format!("failed to write markdown file: {}", md_path.display()))?;
    Ok(md_path)
}

/// Parse a dot-separated numeric version like `1.9.14` (at least two segments).
fn parse_dotted_nums(input: &str) -> Option<Vec<u64>> {
    let mut nums = Vec::new();
    for part in input.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    (nums.len() >= 2).then_some(nums)
}

/// Parse a version tag such as `v1.2.3`, `1.9.14_5093`, `1.2.3+45`, or `sdk-1.2.3`.
pub fn parse_tag_version(tag: &str) -> Option<(Vec<u64>, String)> {
    let trimmed = tag.trim();
    let (prefix, rest) = match trimmed.split_once('-') {
        Some((p, r)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()) => {
            (Some(p.to_ascii_lowercase()), r)
        }
        Some(_) => return None,
        None => (None, trimmed),
    };
    let rest = rest.strip_prefix(['v', 'V']).unwrap_or(rest);
    let core = match rest.find(['_', '+']) {
        Some(idx) => {
            let build = &rest[idx + 1..];
            if build.is_empty() || !build.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            &rest[..idx]
        }
        None => rest,
    };
    let nums = parse_dotted_nums(core)?;
    let normalized = match prefix {
        Some(p) => format!("{p}-{core}"),
        None => core.to_string(),
    };
    Some((nums, normalized))
}

/// Parse the version segment of `origin/release/<ver>` (e.g. `1.9.14` or `v1.9.14`).
pub fn parse_release_branch_version(ver: &str) -> Option<Vec<u64>> {
    let core = ver.trim().strip_prefix(['v', 'V']).unwrap_or(ver.trim());
    parse_dotted_nums(core)
}

/// Semantic sort key for release/version strings.
/// Order: unparseable (0) < prefixed versions (1) < plain versions (2).
pub fn version_sort_key(ver_str: &str) -> (u8, String, Vec<u64>, String) {
    let trimmed = ver_str.trim();
    let body = trimmed.strip_prefix("release/").unwrap_or(trimmed);
    let (prefix, rest) = match body.split_once('-') {
        Some((p, r)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()) => {
            (p.to_ascii_lowercase(), r)
        }
        _ => (String::new(), body),
    };
    let rest = rest.strip_prefix(['v', 'V']).unwrap_or(rest);
    let numeric_prefix: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let numeric_prefix = numeric_prefix.trim_end_matches('.');
    match parse_dotted_nums(numeric_prefix) {
        Some(nums) => {
            let tier = if prefix.is_empty() { 2 } else { 1 };
            (tier, prefix, nums, ver_str.to_string())
        }
        None => (0, String::new(), Vec::new(), ver_str.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_version_tags() {
        assert_eq!(
            parse_tag_version("1.9.14_5093"),
            Some((vec![1, 9, 14], "1.9.14".to_string()))
        );
        assert_eq!(
            parse_tag_version("v1.2.3"),
            Some((vec![1, 2, 3], "1.2.3".to_string()))
        );
        assert_eq!(
            parse_tag_version("V2.0.1+88"),
            Some((vec![2, 0, 1], "2.0.1".to_string()))
        );
        assert_eq!(
            parse_tag_version("sdk-v1.4.0_12"),
            Some((vec![1, 4, 0], "sdk-1.4.0".to_string()))
        );
        assert_eq!(parse_tag_version("v1.2.3-rc1"), None);
        assert_eq!(parse_tag_version("2026"), None);
    }

    #[test]
    fn sorts_versions_semantically() {
        let mut versions = vec!["1.10.0", "1.2.0", "release/1.9.1", "sdk-2.0.0", "next"];
        versions.sort_by_key(|v| version_sort_key(v));
        assert_eq!(
            versions,
            vec!["next", "sdk-2.0.0", "1.2.0", "release/1.9.1", "1.10.0"]
        );
    }

    #[test]
    fn preserves_unknown_json_fields() {
        let raw = r#"{
            "version": 1,
            "updated_at": "2026-01-01T00:00:00+00:00",
            "custom_root_field": "keep-me",
            "entries": [{
                "id": "demo::feat-a",
                "repo": "demo",
                "branch": "feat-a",
                "status": "active",
                "custom_entry_field": 42,
                "machines": {
                    "host-a": {
                        "worktree": "demo",
                        "head": "abc1234",
                        "dirty": 0,
                        "last_seen_at": "2026-01-01T00:00:00+00:00",
                        "custom_machine_field": true
                    }
                }
            }]
        }"#;
        let ledger: Ledger = serde_json::from_str(raw).unwrap();
        let out = serde_json::to_string(&ledger).unwrap();
        assert!(out.contains("custom_root_field"));
        assert!(out.contains("custom_entry_field"));
        assert!(out.contains("custom_machine_field"));
    }
}
