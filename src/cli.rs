// INPUT: 命令行参数字符串。
// OUTPUT: clap 解析后的 Cli 与 Command 枚举（覆盖全部子命令、可选无参 TUI 入口与全局参数）。
// POS: CLI 参数声明层，统一约束子命令与标志位。

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::model::{DoneStatus, Status};

/// Cross-machine, human- and AI-friendly Git branch & worktree ledger.
#[derive(Debug, Parser)]
#[command(
    name = "wtl",
    version,
    about = "跨机器、人机双友好的 Git 分支与 Worktree 台账工具（不带子命令直接进入交互式 TUI）"
)]
pub struct Cli {
    /// 台账目录路径（覆盖 WT_LEDGER_DIR 与 config.json）
    #[arg(long, global = true)]
    pub dir: Option<PathBuf>,

    /// 配置文件路径（默认 ~/.config/wt-ledger/config.json）
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// 子命令（省略时默认进入全屏交互式 TUI 看板）
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// 启动交互式全屏 TUI 看板（直接运行 wtl 默认进入）
    Ui,
    /// 启动内嵌本地网页看板（仅监听 127.0.0.1，默认自动打开浏览器）
    Web(WebArgs),
    /// 初始化台账目录、生成 branches.json / BRANCHES.md 并写入配置
    Init(InitArgs),
    /// 扫描工作区 git 仓与 worktree 并更新台账
    Sync(SyncArgs),
    /// 设置分支摘要、目标版本、MR、状态等信息
    Set(SetArgs),
    /// 标记分支为 merged 或 archived
    Done(DoneArgs),
    /// 按条件查询台账
    List(ListArgs),
    /// 只读巡检 worktree 数量、已合入残留与超期闲置目录
    Audit(AuditArgs),
    /// 仅从 branches.json 重新渲染 BRANCHES.md
    Render,
    /// 从 origin 拉取最新台账
    Pull,
    /// 提交并推送 branches.json 与 BRANCHES.md
    Push,
    /// 检查并自动升级到最新 GitHub Release 版本
    Update(UpdateArgs),
}

#[derive(Debug, Args)]
pub struct WebArgs {
    /// 监听端口（仅绑定 127.0.0.1；0 表示自动分配可用端口）
    #[arg(long, default_value_t = 0)]
    pub port: u16,

    /// 启动后不自动打开系统浏览器
    #[arg(long)]
    pub no_open: bool,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// 本机标识别名（默认使用 hostname 去掉 .local）
    #[arg(long)]
    pub machine: Option<String>,

    /// 工作区根目录（用于 sync 默认扫描目录）
    #[arg(long)]
    pub root: Option<PathBuf>,

    /// 仓库白名单（逗号分隔；不传则默认扫描工作区全部仓）
    #[arg(long)]
    pub include_repos: Option<String>,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// 扫描根目录（默认 config.workspace_root 或台账目录的上级目录）
    #[arg(long)]
    pub root: Option<PathBuf>,

    /// 覆盖机器标识
    #[arg(long)]
    pub machine: Option<String>,

    /// 扫描全部仓（忽略 include_repos 白名单）
    #[arg(long)]
    pub all_repos: bool,

    /// 仅扫描指定仓（逗号分隔，覆盖 include_repos 白名单）
    #[arg(long)]
    pub include_repos: Option<String>,

    /// 同时收录 detached HEAD worktree
    #[arg(long)]
    pub include_detached: bool,

    /// 同时收录 main / master / develop 默认分支
    #[arg(long)]
    pub include_default: bool,
}

#[derive(Debug, Args)]
pub struct SetArgs {
    /// 仓库名（默认从当前目录探测）
    #[arg(long)]
    pub repo: Option<String>,

    /// 分支名（默认从当前目录探测）
    #[arg(long)]
    pub branch: Option<String>,

    /// 简短人话摘要
    #[arg(long)]
    pub summary: Option<String>,

    /// 目标版本号（传空字符串可清空）
    #[arg(long)]
    pub release: Option<String>,

    /// MR / PR 链接
    #[arg(long)]
    pub mr: Option<String>,

    /// 分支状态
    #[arg(long, value_enum)]
    pub status: Option<Status>,

    /// 补充备注
    #[arg(long)]
    pub notes: Option<String>,

    /// 记录当前机器 worktree 路径
    #[arg(long)]
    pub worktree: Option<String>,

    /// 机器标识（配合 --worktree 使用）
    #[arg(long)]
    pub machine: Option<String>,
}

#[derive(Debug, Args)]
pub struct DoneArgs {
    /// 仓库名（默认从当前目录探测）
    #[arg(long)]
    pub repo: Option<String>,

    /// 分支名（默认从当前目录探测）
    #[arg(long)]
    pub branch: Option<String>,

    /// 结束状态
    #[arg(long, value_enum, default_value_t = DoneStatus::Merged)]
    pub status: DoneStatus,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// 按目标版本过滤
    #[arg(long)]
    pub release: Option<String>,

    /// 按状态过滤
    #[arg(long, value_enum)]
    pub status: Option<Status>,

    /// 按仓库过滤
    #[arg(long)]
    pub repo: Option<String>,

    /// 按机器过滤
    #[arg(long)]
    pub machine: Option<String>,

    /// 以 JSON 数组输出
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct AuditArgs {
    /// 超期闲置天数阈值（默认 14）
    #[arg(long, default_value_t = 14)]
    pub stale_days: i64,

    /// 仅巡检指定机器
    #[arg(long)]
    pub machine: Option<String>,

    /// 结果中包含主仓目录（默认仅列 linked worktree）
    #[arg(long)]
    pub include_main: bool,

    /// 以结构化 JSON 输出
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// 仅检查是否有新版本，不下载安装
    #[arg(long)]
    pub check: bool,
}
