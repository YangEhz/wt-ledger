# wt-ledger

> A cross-machine, human- and AI-friendly Git branch & worktree ledger CLI written in Rust.
>
> 跨机器、人机双友好的 Git 分支与 Worktree 台账工具。

在多仓库、多机器、多 AI Agent 并行使用 `git worktree` 开发时，很容易忘记某个分支在干什么、开在哪台机器、打算跟哪个版本发版、或者哪些已合入的 worktree 还没清理。

`wt-ledger` 把工作区状态沉淀为一份结构化 JSON（`branches.json`，给脚本与 AI Agent 读写）和一份自动渲染的 Markdown 看板（`BRANCHES.md`，给人一眼扫读），并通过普通 Git 仓库在多台机器之间同步。

## 核心特性

- **零配置自动扫描**：一键扫描工作区下所有 Git 仓库与 linked worktree，自动提取最新非 merge 提交摘要、脏文件数、最后提交时间。
- **纯本地合入/发版探测**：离线检查 commit 是否已进入 `origin/main`、`origin/release/<ver>` 或语义版本 tag（如 `v1.2.3`、`1.9.14_5093`），自动归档并按版本号折叠。
- **跨机器隔离**：每台机器只更新和清理自己的 `machines.<machine>` 记录，互不覆盖、不误删其他机器上的 worktree。
- **人机双友好**：
  - `branches.json`：稳定排序、向后兼容 v1、保留未知字段。
  - `BRANCHES.md`：跨仓同分支聚合为一行、5 列紧凑表格、支持仓名简写（`repo_aliases`）、已发版区 `<details>` 折叠。
- **只读僵尸巡检（`audit`）**：一键盘点各机器 worktree 数量、已合入/归档残留目录、以及超 N 天未提交的僵尸目录，完全只读不改文件。

## 安装

### 方式一：一键脚本（macOS / Linux）

```bash
curl -fsSL https://raw.githubusercontent.com/YangEhz/wt-ledger/main/install.sh | bash
```

默认安装到 `~/.local/bin/wt-ledger`（可通过 `WT_LEDGER_INSTALL_DIR` 覆盖）。

### 方式二：从源码安装（Cargo）

```bash
cargo install --git https://github.com/YangEhz/wt-ledger
```

## 快速上手

```bash
# 1. 初始化台账目录与本机配置（写入 ~/.config/wt-ledger/config.json）
wt-ledger init --dir ~/projects/branch-ledger --root ~/projects --machine laptop

# 2. 扫描工作区下所有 Git 仓与 worktree
wt-ledger sync

# 3. 给当前目录所在分支补充摘要、目标版本与 MR 链接（自动探测 repo/branch）
wt-ledger set --summary "重构登录状态机" --release 2.1.0 --mr https://example.com/mr/128

# 4. 按条件查询（支持 --json 供脚本/Agent 消费）
wt-ledger list --release 2.1.0
wt-ledger list --status active --json

# 5. 只读巡检僵尸与已合入残留 worktree
wt-ledger audit --stale-days 14

# 6. 分支合入或废弃后收尾
wt-ledger done --status merged
```

## 多机同步

把台账目录初始化为一个私有 Git 仓库并配置 `origin` 远端即可跨机同步：

```bash
cd ~/projects/branch-ledger
git init
git remote add origin <your-private-ledger-repo-url>

# 每次在任意机器写入前拉取、写入后推送
wt-ledger pull
wt-ledger sync
wt-ledger push
```

### 配置与优先级

- **机器标识**：`--machine` > `WT_LEDGER_MACHINE` > `~/.config/wt-ledger/config.json` 中的 `machine` > 本机 `hostname`（自动去掉 `.local`）。
- **台账目录**：`--dir` > `WT_LEDGER_DIR` > `~/.config/wt-ledger/config.json` 中的 `ledger_dir` > 当前目录（若存在 `branches.json`）> `./branch-ledger`。
- **仓库白名单与简写**：可在 `branches.json` 中配置 `include_repos`（空数组 `[]` 表示扫描工作区全部仓，`--all-repos` 可临时覆盖）与 `repo_aliases`（如 `{"my_backend_service": "API"}`，仅影响 `BRANCHES.md` 展示）。

## AI Agent 集成提示词

可以将下面这段简短规则放进你的 `CLAUDE.md` / `AGENTS.md`，让 AI 编程助手在开分支、提 PR/MR、定版本或合入收尾时自动维护台账：

```markdown
- 分支与 Worktree 台账：新开非主干分支/worktree、提 MR/PR、定目标发版版本或合入收尾时，顺手用 `wt-ledger set`（或 `done` / `sync`）更新台账；若台账仓配置了远端 `origin`，写入前 `wt-ledger pull`、写入后 `wt-ledger push` 以同步多台机器。
```

## 命令参考

| 命令 | 说明 |
| --- | --- |
| `wt-ledger init [--dir] [--machine] [--root] [--include-repos]` | 初始化台账目录与本机配置 |
| `wt-ledger sync [--root] [--machine] [--all-repos] [--include-repos] [--include-detached] [--include-default]` | 扫描工作区并更新本机状态 |
| `wt-ledger set [--repo] [--branch] [--summary] [--release] [--mr] [--status] [--notes] [--worktree] [--machine]` | 写入/更新人工元数据 |
| `wt-ledger done [--repo] [--branch] [--status merged\|archived]` | 标记分支结束状态 |
| `wt-ledger list [--release] [--status] [--repo] [--machine] [--json]` | 按条件过滤查询台账 |
| `wt-ledger audit [--stale-days 14] [--machine] [--include-main] [--json]` | 只读巡检残留与僵尸 worktree |
| `wt-ledger render` | 仅从 `branches.json` 重新生成 `BRANCHES.md` |
| `wt-ledger pull` / `wt-ledger push` | 与台账远端 `origin` 同步 |

全局参数：`--dir <PATH>`、`--config <PATH>`。

## Rust 代码结构导览

项目刻意保持零重型框架、模块职责单一、函数短小，适合作为 Rust CLI 入门阅读材料：

```text
src/
├── main.rs    # 程序入口与子命令分发
├── cli.rs     # clap 派生宏声明全部子命令与全局参数
├── config.rs  # ~/.config/wt-ledger/config.json 读写与多级优先级解析
├── model.rs   # Ledger/Entry/Status 数据模型、v1 JSON 兼容与版本号语义排序
├── git.rs     # std::process::Command 封装 git worktree / tag / branch / pull / push
├── sync.rs    # sync / set / done 核心状态机（跨机隔离、manual_status 保护）
├── render.rs  # 按分支聚合渲染 5 列 BRANCHES.md 与 <details> 折叠区
├── audit.rs   # list 过滤表格与只读 audit 巡检报告（Unicode 宽度对齐）
└── lib.rs     # 导出公共模块供集成测试使用
tests/
└── integration_test.rs  # 基于 tempfile 创建真实 Git 仓与 linked worktree 的端到端测试
```

## License

[MIT](./LICENSE)
