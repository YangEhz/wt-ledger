# wt-ledger

> A cross-machine, human- and AI-friendly Git branch & worktree ledger CLI written in Rust.
>
> 跨机器、人机双友好的 Git 分支与 Worktree 台账工具。

在多仓库、多机器、多 AI Agent 并行使用 `git worktree` 开发时，很容易忘记某个分支在干什么、开在哪台机器、打算跟哪个版本发版、或者哪些已合入的 worktree 还没清理。

`wt-ledger` 把工作区状态沉淀为一份结构化 JSON（`branches.json`，给脚本与 AI Agent 读写）和一份自动渲染的 Markdown 看板（`BRANCHES.md`，给人一眼扫读），并通过普通 Git 仓库在多台机器之间同步。

![wtl dashboard preview](docs/images/dashboard.png)

## 核心特性

- **零配置自动扫描**：一键扫描工作区下所有 Git 仓库与 linked worktree，自动提取最新非 merge 提交摘要、脏文件数、最后提交时间。
- **纯本地合入/发版探测**：离线检查 commit 是否已进入 `origin/main`、`origin/release/<ver>` 或语义版本 tag（如 `v1.2.3`、`1.9.14_5093`），自动归档并按版本号折叠。
- **跨机器隔离**：每台机器只更新和清理自己的 `machines.<machine>` 记录，互不覆盖、不误删其他机器上的 worktree。
- **人机双友好**：
  - `branches.json`：稳定排序、向后兼容 v1、保留未知字段。
  - `BRANCHES.md`：跨仓同分支聚合为一行、5 列紧凑表格、支持仓名简写（`repo_aliases`）、已发版区 `<details>` 折叠。
- **交互式全屏 TUI 看板（`wtl` / `wtl ui`）**：不带子命令直接运行 `wtl` 即可进入基于 `ratatui` 的暗色高对比度看板，支持键盘与鼠标点击/滚轮、实时搜索、勾选生成发版清单、以及带强安全守卫的 worktree 二次确认清理。
- **内嵌本地网页看板（`wtl web`）**：零额外 HTTP 依赖，单二进制内嵌暗色 Tokyo Night 网页界面；仅监听 `127.0.0.1`、每次启动生成随机 `X-Wtl-Token` 防跨站误调，支持全套 lazygit 键盘快捷键与鼠标点选仓卡片、快捷操作按钮及强二次确认删除 worktree。
- **只读僵尸巡检（`audit`）**：一键盘点各机器 worktree 数量、已合入/归档残留目录、以及超 N 天未提交的僵尸目录，完全只读不改文件。

## 安装

### 方式一：一键脚本

**macOS / Linux（bash）：**

```bash
curl -fsSL https://raw.githubusercontent.com/YangEhz/wt-ledger/main/install.sh | bash
```

默认安装到 `~/.local/bin/wtl`（可通过 `WT_LEDGER_INSTALL_DIR` 覆盖）。

**Windows（PowerShell）：**

```powershell
irm https://raw.githubusercontent.com/YangEhz/wt-ledger/main/install.ps1 | iex
```

默认安装到 `%LOCALAPPDATA%\wt-ledger\bin\wtl.exe`（可通过 `$env:WT_LEDGER_INSTALL_DIR` 覆盖），如不在用户 `PATH` 中会自动追加，重开终端后生效。

### 方式二：从源码安装（Cargo）

```bash
cargo install --git https://github.com/YangEhz/wt-ledger
```

### 升级与自动更新

- **一键手动升级**：运行 `wtl update` 会立即检查 GitHub Releases 最新版本，下载对应平台预编译包并严格校验 SHA-256 后安全原地替换当前二进制；加 `--check`（`wtl update --check`）仅探测版本号不安装。
- **后台静默自动更新**：启动 `wtl`（TUI）或 `wtl web` 时，会按 24 小时节流缓存（存放在与 `config.json` 同目录的 `update_state.json`）在后台静默检查并自动下载校验安装；就绪后在顶栏显示 `✓ Update installed (vX.Y.Z) · Restart to update`（若二进制目录只读则回退提示 `↑ vX.Y.Z · wtl update`）。
- **关闭自动更新**：设置环境变量 `WT_LEDGER_NO_AUTO_UPDATE=1`（或 `true`）即可禁用后台检查与自动更新。

## 快速上手

```bash
# 1. 初始化台账目录与本机配置（写入 ~/.config/wt-ledger/config.json）
wtl init --dir ~/projects/branch-ledger --root ~/projects --machine laptop

# 2. 扫描工作区下所有 Git 仓与 worktree
wtl sync

# 3. 给当前目录所在分支补充摘要、目标版本与 MR 链接（自动探测 repo/branch）
wtl set --summary "重构登录状态机" --release 2.1.0 --mr https://example.com/mr/128

# 4. 按条件查询（支持 --json 供脚本/Agent 消费）
wtl list --release 2.1.0
wtl list --status active --json

# 5. 只读巡检僵尸与已合入残留 worktree
wtl audit --stale-days 14

# 6. 分支合入或废弃后收尾
wtl done --status merged

# 7. 直接运行 wtl（或 wtl ui）进入全屏交互式 TUI 看板
wtl

# 8. 或启动内嵌本地网页看板（仅监听 127.0.0.1，默认自动打开浏览器）
wtl web
wtl web --port 18080 --no-open
```

## 交互式 TUI 看板

直接敲 `wtl`（或 `wtl ui`）即可进入全屏交互式看板，支持键盘快捷键与鼠标点击/滚轮：

| 快捷键 / 操作 | 功能说明 |
| --- | --- |
| `j` / `k` 或 `↓` / `↑` | 在当前焦点栏（左栏分支列表 / 右栏仓卡片）上下移动 |
| `h` / `l` 或 `←` / `→` | 在左栏与右栏之间切换焦点（也可直接鼠标点击条目或卡片） |
| `1` / `2` / `3` 或 `Tab` | 切换顶部页签：`Active`（活跃/待发版）、`Audit`（巡检残留与闲置）、`Done`（已发版/归档） |
| `/` | 进入实时搜索（按分支/备注/摘要/仓/版本过滤，`Enter`/`Esc` 退出输入，`Esc` 清除过滤） |
| `Space` | 勾选/取消当前分支用于发版 |
| `c` | 复制已勾选分支的发版清单到系统剪贴板 |
| `v` | 弹窗设置目标版本号（批量更新该分支所有条目并重渲 `BRANCHES.md`） |
| `e` | 弹窗编辑分支摘要并保存重渲 |
| `n` | 弹窗编辑分支个人备注（留空保存即清除，支持 `z` 撤回）并保存重渲 |
| `r` | 在 `active` / `ready` 之间切换；在 `Done` 页签将已归档分支放回 `active`（均写入 `manual_status = true`）并保存重渲 |
| `d` | 标记分支为 `merged` / `archived` 并保存重渲 |
| `z` | 撤回上一步台账修改（最多 20 步，不含物理删除 worktree） |
| `R` / `F5` | 从磁盘重新读取 `branches.json` 刷新视图（只读，不触发 git sync） |
| `o` | 在浏览器中打开 MR 链接（右栏打开当前仓 MR，左栏打开分支首个 MR） |
| `y` | 复制当前选中仓（右栏）或首个本机 worktree 的完整绝对路径到剪贴板 |
| `s` | 执行本机 `sync` 扫描并刷新看板 |
| `p` | 执行 `pull` + `push` 与远端 `origin` 同步 |
| `x` | 安全删除 worktree（仅右栏选中仓卡片或 `Audit` 页生效，拒绝删主仓与远端机器；干净目录需输入 `y` 回车，脏目录需严格输入 `DELETE` 回车） |
| `q` / `Ctrl+C` | 干净退出并恢复终端状态 |

## 多机同步

把台账目录初始化为一个私有 Git 仓库并配置 `origin` 远端即可跨机同步：

```bash
cd ~/projects/branch-ledger
git init
git remote add origin <your-private-ledger-repo-url>

# 每次在任意机器写入前拉取、写入后推送
wtl pull
wtl sync
wtl push
```

### 配置与优先级

- **机器标识**：`--machine` > `WT_LEDGER_MACHINE` > `~/.config/wt-ledger/config.json` 中的 `machine` > 本机 `hostname`（自动去掉 `.local`）。
- **台账目录**：`--dir` > `WT_LEDGER_DIR` > `~/.config/wt-ledger/config.json` 中的 `ledger_dir` > 当前目录（若存在 `branches.json`）> `./branch-ledger`。
- **仓库白名单与简写**：可在 `branches.json` 中配置 `include_repos`（空数组 `[]` 表示扫描工作区全部仓，`--all-repos` 可临时覆盖）与 `repo_aliases`（如 `{"my_backend_service": "API"}`，仅影响 `BRANCHES.md` 展示）。

## AI Agent 集成提示词

可以将下面这段简短规则放进你的 `CLAUDE.md` / `AGENTS.md`，让 AI 编程助手在开分支、提 PR/MR、定版本或合入收尾时自动维护台账：

```markdown
- 分支与 Worktree 台账：新开非主干分支/worktree、提 MR/PR、定目标发版版本或合入收尾时，顺手用 `wtl set`（或 `done` / `sync`）更新台账；若台账仓配置了远端 `origin`，写入前 `wtl pull`、写入后 `wtl push` 以同步多台机器。
```

## 命令参考

| 命令 | 说明 |
| --- | --- |
| `wtl` / `wtl ui` | 启动全屏交互式 TUI 看板 |
| `wtl web [--port 0] [--no-open]` | 启动内嵌本地网页看板（仅绑定 `127.0.0.1` + `X-Wtl-Token` 鉴权） |
| `wtl init [--dir] [--machine] [--root] [--include-repos]` | 初始化台账目录与本机配置 |
| `wtl sync [--root] [--machine] [--all-repos] [--include-repos] [--include-detached] [--include-default]` | 扫描工作区并更新本机状态 |
| `wtl set [--repo] [--branch] [--summary] [--release] [--mr] [--status] [--notes] [--worktree] [--machine]` | 写入/更新人工元数据 |
| `wtl done [--repo] [--branch] [--status merged\|archived]` | 标记分支结束状态 |
| `wtl list [--release] [--status] [--repo] [--machine] [--json]` | 按条件过滤查询台账 |
| `wtl audit [--stale-days 14] [--machine] [--include-main] [--json]` | 只读巡检残留与僵尸 worktree |
| `wtl render` | 仅从 `branches.json` 重新生成 `BRANCHES.md` |
| `wtl pull` / `wtl push` | 与台账远端 `origin` 同步 |
| `wtl update [--check]` | 检查并一键升级到最新 GitHub Release（严格 SHA-256 校验） |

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
├── tui/       # 基于 ratatui + crossterm 的交互式全屏看板（mod / app 状态机 / ui 渲染）
├── update.rs  # 零依赖跨平台自更新（GitHub Release 探测、SHA-256 校验、原子替换与 24h 节流）
├── web/       # 零依赖 127.0.0.1 本地 HTTP 服务与内嵌单文件网页看板（mod.rs / index.html）
└── lib.rs     # 导出公共模块供集成测试使用
tests/
└── integration_test.rs  # 基于 tempfile 创建真实 Git 仓与 linked worktree 的端到端测试
```

## License

[MIT](./LICENSE)
