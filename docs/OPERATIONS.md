# 运行手册：在自己电脑上使用 AgentFlagship

给在自己电脑上运行本应用的人看。内容按 `main` 分支提交 `eb275b6` 的代码核对（2026-12-18）。这里写的报错文字都能在代码里找到；没有写进来的情况，不代表不会发生。

## 数据放在哪里

所有平台都用用户主目录下的 `.agenthub` 文件夹（代码里是 `os.homedir()` 加 `.agenthub`）：

| 系统 | 位置 |
| --- | --- |
| macOS | `/Users/<你的用户名>/.agenthub` |
| Windows | `%USERPROFILE%\.agenthub` |
| Linux | `~/.agenthub` |

| 内容 | 路径（相对 `.agenthub`） |
| --- | --- |
| 历史数据库 | `history.db`，以及运行中的 `history.db-wal`、`history.db-shm` |
| 升级前快照 | `history.db.pre-1.7.0.bak`（只在第一次升级到 1.7.0 及以后时生成一次） |
| 内核日志 | `logs/kernel.log`、`logs/kernel.prev.log` |
| 桌面外壳日志 | `logs/desktop-main.log`、`logs/desktop-kernel.log`，以及对应的 `.prev.log` |
| 附件 | `uploads/<会话ID>/` |
| Skill 文件 | `skills/*.md`（项目里还可以有 `.agenthub/skills/*.md`） |
| 主控的 MCP 配置 | `mcp/supervisor-mcp.json` |
| 执行成员的 Git 工作树 | `worktrees/<会话ID>/…` |

**服务商 API Key 以明文保存在 `history.db` 里**（`providers` 表）。内核不额外收紧数据目录的权限（只有升级前快照被设为仅本人可读写），依靠用户主目录本身的权限。

## 备份与恢复

- **先完全退出应用。** 桌面版退出时会关闭内核；用 `pnpm dev` 运行的，在终端里停掉。数据库开着时复制，可能复制到不完整的状态。
- **整份复制 `.agenthub` 文件夹。** `history.db-wal`、`history.db-shm` 必须和 `history.db` 一起复制、一起恢复；不要把不同时间的数据库和 WAL/SHM 混在一起。
- **备份里有明文 API Key。** 数据库和升级前快照都含已存的 Key；把备份交给别人或放到云盘之前，先想清楚这一点。
- **工作树和项目分开备份。** `worktrees/` 里是执行成员的 Git 工作树，它们和你的项目仓库互相登记。你的项目、未提交的改动请在项目里自己备份。
- **恢复**：退出应用，把当前的 `.agenthub` 改名留存，再把备份放回原位。

## 升级、自动备份与回退

- 启动时，内核读取数据库的结构版本（`PRAGMA user_version`），按顺序补上缺少的迁移步骤；每一步是一个事务，失败就回滚这一步并停止启动。当前结构版本是 5。
- **自动备份只有一次**：第一次在已有数据库上运行 1.7.0 及以后的版本时，迁移之前生成 `history.db.pre-1.7.0.bak`。以后的升级不再自动备份。所以每次升级前，请自己按上一节做一份完整备份。不再需要这份快照时可以自己删除。
- **回退到旧版**：退出应用，留存当前的 `.agenthub`，再恢复升级前做的完整备份，装回旧版应用。
- **什么时候不能直接回退**：内核**不检查**数据库是否比程序新。旧版程序打开新版数据库时不会拒绝，也没有测试覆盖这种情况。所以不要让旧版程序直接打开新版用过的数据库，要恢复升级前的备份。回退到 1.7.0 以前的版本时，可以用 `history.db.pre-1.7.0.bak`（复制为 `history.db`，配同期的 `uploads`）。

## 日志怎么看

- 内核写 `logs/kernel.log`，超过 5 MB 时改名为 `kernel.prev.log`（旧的那份被覆盖）。桌面外壳写 `desktop-main.log` 和 `desktop-kernel.log`（后者包含内核的标准输出和错误输出），同样 5 MB 轮换。
- 菜单「视图 → 打开运行日志目录」可以直接打开这个文件夹。已连接的界面也能通过 `GET /api/logs/recent` 读取 `kernel.log` 的最后几行（最多 1000 行）。
- **日志不做打码**，可能含工作目录路径、命令名、CLI 输出和错误原文；如果你在 Shell 里导出了密钥，CLI 自己的输出也可能带出来。分享前请逐行检查。

## 内核意外退出时会发生什么

这部分写的是桌面版（`packages/desktop`）。

- 桌面外壳只在启动时等内核就绪（最多 15 秒）。内核就绪后如果意外退出，外壳只在 `desktop-kernel.log` 里记一条 `Kernel 进程退出`，**不会自动重启它**，窗口也就连不上内核了。请退出并重新打开应用，再查看 `kernel.log`。
- 重新打开后，运行中被中断的任务**不会自动重跑**，可在会话里的“上次执行中断”卡片里核对。
- 启动阶段就失败的，会弹出“AgentFlagship 启动失败”。
- 浏览器开发模式（`pnpm dev`）同样没有自动重启。

## 常见报错

| 看到的文字 | 出处 | 原因与处理 |
| --- | --- | --- |
| `AgentFlagship 启动失败`，下方 `无法启动本地调度内核：` 加详情 | 桌面外壳启动内核失败 | 看详情：`未找到后端内核入口文件: …` 说明安装包或构建不完整，重新构建或重装；`启动 AgentFlagship 调度内核超时（端口 N）` 说明 15 秒内没就绪，查看 `desktop-kernel.log`；`Kernel 进程意外退出 (code=…, signal=…)` 说明内核刚启动就退出，查看 `kernel.log`；`内核子进程启动失败` 说明系统没能启动内核进程，查看 `desktop-kernel.log` |
| `内核启动失败`（在 `kernel.log` 里），后面是系统给出的错误 | 内核启动时出错 | 用 `pnpm dev` 时内核固定用 3001 端口（可用 `PORT` 改），端口被占用时会在这里失败；桌面版会自动找空闲端口 |
| `内核只允许本机回环监听` | 环境变量 `HOST` 或 `AGENT_OFFICE_HOST` 不是 `127.0.0.1` 或 `localhost` | 去掉这个变量 |
| `工作台升级前备份失败，已停止启动，请检查磁盘和权限` / `历史副本路径异常，已停止启动` | 生成 `history.db.pre-1.7.0.bak` 失败，或该路径不是正常文件 | 检查磁盘空间和权限；不要删除已有的快照 |
| `[CLI 未安装] 本机未检测到 …` | 派给的 CLI 没扫描到 | 在设置的 CLI 工具页安装或重新扫描；macOS 和 Linux 的桌面版用登录 Shell 的 `PATH` 找程序 |
| `本机内核连接失败，请重新启动 AgentFlagship。` / `请从本机打开 AgentFlagship` | 界面没能取得连接，或不是从本机地址打开 | 重启应用；不要用别的地址或在框架里打开界面 |
| `无法连接，请检查本机内核与开发凭据。` | 浏览器开发模式里凭据不对 | 内核每次重启都会换凭据：重新打开终端提示的凭据文件，刷新页面后再粘贴 |

数据库比程序新时，代码里**没有**对应的报错（见上文“什么时候不能直接回退”）。

## 安全地重置

1. 完全退出应用。
2. 把 `.agenthub` 改名（例如加上日期），不要直接删除，以便需要时找回。
3. 重新打开应用，会生成新的空数据目录。之前存的 API Key、会话和授权都不会带过来。
4. 项目仓库里可能还登记着旧的工作树。在项目里运行 `git worktree list` 查看，确认不需要后再自己清理。

## 报告问题时不要泄露什么

- 安全问题按 [`SECURITY.md`](../SECURITY.md) 私下报告，不要开公开 Issue。
- 不要附：API Key、`history.db` 及其 WAL/SHM、`.pre-1.7.0.bak`、未处理的日志、开发凭据文件、项目源码。
- 日志只截相关的几行，把用户名、项目路径、命令参数和 CLI 输出里的私人内容替换掉。
- 能用 [示例项目](../examples/last-seat/README.md) 复现的，用示例项目描述。
- 写明系统、架构、应用版本或提交号、是从源码运行还是安装包。

## English

Data lives in `<home>/.agenthub` on every OS (`history.db` with its `-wal`/`-shm`, `logs/`, `uploads/`, `skills/`, `mcp/`, `worktrees/`). Provider API keys are stored in plain text in `history.db`, so every backup contains them; the kernel does not tighten the data directory's permissions beyond the user's home directory (only the pre-1.7.0 snapshot is owner-only). Quit the app before backing up, copy the whole folder, and keep WAL/SHM with the database. Migrations run on start, one transaction per step; the current schema is 5 and the only automatic backup is the one-time `history.db.pre-1.7.0.bak`, so back up yourself before every upgrade. The kernel does not refuse a database newer than itself, so restore a pre-upgrade backup instead of opening newer data with an older build. Logs rotate at 5 MB and are not redacted. The desktop shell does not restart a kernel that exits after becoming ready: quit and reopen the app; interrupted tasks are not re-run. To reset, quit and rename `.agenthub` rather than deleting it. When reporting a problem, never attach keys, the database, raw logs or project code; report security issues privately as described in `SECURITY.md`.
