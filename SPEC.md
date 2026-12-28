# AgentFlagship 开发规范（SPEC.md）

> **核对范围**：§2、§3.1–3.3、§4 按提交 `6d34a31` 对照 Rust 内核（`crates/kernel`）逐条核对，其中的行号以该提交为准；§1 的打包说明和 §3.4 的设置分页按 `f29b182` 核对（2026-12-22），这两节的其余段落最近一次核对是 `cc87b8a`（2026-12-17）。标「设计意图」的段落写的是目标，不是对当前行为的描述。
>
> 内核的对外接口（HTTP、WebSocket、MCP、进程参数、数据目录）以 [`docs/kernel-contract/`](./docs/kernel-contract/README.md) 为准，本文只做概述。入门见 [`docs/INTERFACE.md`](./docs/INTERFACE.md)。

## 1. 产品定位

- **名称**：界面和安装包叫 AgentFlagship；代码里的包名仍是 `agent-office`（根包）和 `@agent-office/*`（子包）。是否改名尚未决定。
- **形态**：本机单用户桌面应用。Electron 外壳启动一个本地内核进程，界面通过回环地址上的 HTTP 和 WebSocket 与内核通信。
- **平台**：CI 在 Linux 和 Windows 上对每次推送跑 lint、类型检查、测试和构建（`.github/workflows/ci.yml`）；macOS 上的同一套只在手动运行 CI 时跑（见 [`docs/CI-GATES.md`](./docs/CI-GATES.md)）。CI 还会在这些系统上（块分支只在改动和它有关时）打出未封装的桌面程序，核对随包的内核和许可文件，并启动一次（`scripts/verify-packaged-kernel.mjs`、`scripts/verify-packaged-app.mjs`）。安装包的打包与验收脚本只有 macOS Apple Silicon 的（`pnpm package:mac`、`pnpm verify:mac`）；`packages/desktop/package.json` 里配置了 Windows（nsis）和 Linux（AppImage）打包目标，仓库里没有这两种安装包的验收步骤。
- **做什么**：用户在会话里给“主控”成员发指令。主控整理方案；需要时等用户确认；再把子任务派给“执行成员”（本机 AI CLI 或配置的 API 模型）。每个执行成员在独立的 Git 工作树里改代码。内核回读改动、运行经用户同意的检查，写出交付回执，并把“已回传”“已验收”“已合入”分开记录。

### 设计意图（不是行为说明）

以下原则来自项目早期，可能调整：

1. 主屏一眼看清协作流、2D/3D 工作流视图和调用详情；低频配置收进设置。
2. 任何成员都可以被选为主控，主控通过本地 MCP 服务获得调度工具。
3. 先出方案、用户拍板、再执行。
4. 会话、附件引用、调用链路和项目经验保存在本机，重启后恢复现场。

## 2. 仓库结构

pnpm workspace，`pnpm-workspace.yaml` 收录 `packages/*`，共 4 个子包；另有 Cargo 工作区 `crates/`（`kernel`、`contain`）：

```text
packages/
├── shared/              # 前后端共用的协议与类型（protocol.ts、store-types.ts、consent.ts 等）
├── ui/                  # React + Vite 界面
├── desktop/             # Electron 外壳：启动内核、重启策略、preload 桥
└── kernel-conformance/  # 从外部按接口契约检查内核的测试包，另含基准测试

crates/
├── kernel/              # Rust 内核（agentflagship-kernel）
│   └── src/
│       ├── main.rs, server.rs, access.rs  # 启动、ready 文件、关机时限、HTTP/WS 管线、令牌与来源校验
│       ├── db.rs, repo/, history.rs       # rusqlite 数据库、迁移（sql/*.sql）、仓储与历史检索
│       ├── uploads.rs, secret.rs, fsutil.rs # 附件流式上传、API Key 加密（afsec:v1:）、权限收紧
│       ├── cli.rs, install.rs, sources.rs # CLI 扫描、安装分类、外部工具来源清单与同意读取
│       ├── process/, pty.rs, worktree.rs  # 子进程与环境净化、portable-pty 终端、Git 工作树
│       ├── containment.rs, consent.rs     # 进程树收容接入、工作区命令与本地中转授权
│       ├── mcp/                           # --mcp-stdio 换行分隔 JSON-RPC 服务与插件授权
│       ├── orchestrator/                  # 规划、派工、回读、验收、回执、退出确认、恢复
│       ├── code_index/, world/, org/      # 代码索引与上下文包、小世界、组织架构
│       ├── local/, schedule/              # 本地文件夹项目（副本、写回、撤销）、定时任务
│       └── providers/, relays/, ui.rs, logging.rs # 模型调用、本地中转、静态界面 CSP、日志轮换与打码
└── contain/             # 跨平台进程树收容库（隔离 OS FFI 与 unsafe 代码）
```

内核不引入浏览器或 Electron 依赖。仓库里另有 `examples/last-seat`（示例项目）、`scripts/`（检查、发布、调度实验脚本）和 `promo-video/`（宣传视频工程，不在 workspace 内，不参与构建）。

## 3. 核心模块

### 3.1 数据库与本机存储（`crates/kernel/src/db.rs`、`uploads.rs`）

- 使用 `rusqlite` 自带 SQLite（含 FTS5）。数据文件位于数据目录下的 `history.db`（默认 `~/.agenthub/history.db`，主目录解析见 [`process.md`](./docs/kernel-contract/process.md)），WAL 模式，busy timeout 5 秒。
- 结构版本记在 `PRAGMA user_version`，当前为 **12**（版本 7 新增小世界六张表，版本 8 新增本地文件夹项目登记表 `local_projects`，版本 9 重建小世界账本与装备表并新增布局、里程碑和隔离表，版本 10 新增组织架构四张表，版本 11 新增本地文件夹项目的确认大小和同步提交两张表，版本 12 新增定时任务两张表，并给消息表加两列）；每一步迁移单独成事务，并记录在 `schema_migrations` 表。完整的表清单和各版本内容见 [`process.md` 的 SQLite 一节](./docs/kernel-contract/process.md#sqlite-database)，迁移 DDL 以 `crates/kernel/sql/*.sql` 为准（后加的列由 `db.rs` 的 `ensure_column` 补齐）。
- 主要表：`sessions`（会话、工作目录、主控、是否需要确认方案；`plan_status` 取 `IDLE`/`PLANNING`/`AWAITING_PLAN_APPROVAL`/`EXECUTING`/`COMPLETED`）、`messages`（类型 `USER_TEXT`/`SUPERVISOR_PLAN`/`PLAN_APPROVAL_CARD`/`THREAD_CARD`/`EXECUTION_FEEDBACK`/`SYSTEM_EVENT`，带全文索引）、`thread_nodes`（状态 `PENDING`/`DISPATCHING`/`RUNNING`/`REVIEWING`/`REWORKING`/`DONE`/`FAILED`）、`attachments`、`project_memories`、`providers`、`custom_agents`、`app_settings`，以及代码索引、交付记录、同意记录、小世界和本地文件夹项目登记等表。
- 服务商 API Key 加密保存（`afsec:v1:`，AES-256-GCM），主密钥是同目录的 `secret.key`。详见 [`docs/SECRETS.md`](./docs/SECRETS.md)。
- 附件流式写入 `~/.agenthub/uploads/<会话ID>/`。单个文件不超过 25 MB，一次最多 10 个文件、合计不超过 50 MB（`crates/kernel/src/uploads.rs:15-17`），超出返回 413。
- 主控是本机 CLI 时，提示词里给出附件的本机路径；主控或执行成员是 API 模型时，只收到文字，不发送附件内容。
- 每次数据库结构升级前，Rust 内核先生成 `history.db.schema-v<N>.bak` 备份（[`process.md`](./docs/kernel-contract/process.md#sqlite-database)）；`history.db.pre-1.7.0.bak` 是旧版程序可能留下的文件，内核不生成它，也不改它的内容；macOS 和 Linux 上启动时只把它的权限收紧为仅本人可读写。

### 3.2 主控、MCP 工具与方案确认（`crates/kernel/src/mcp/`、`orchestrator/`）

- **主控**：每个会话选一名成员当主控，可以是本机 CLI 或配置的 API 成员。规划调用参数在 `orchestrator/planner.rs`（无工具规划时传入 `--strict-mcp-config --mcp-config '{"mcpServers":{}}'`，`run_claude_metered`，`:394-396`）；带工具直答调用参数在 `cli_args`（`orchestrator/direct.rs:248`），当前只在 Claude Code 主控的调用里传入 `--mcp-config`，指向 `~/.agenthub/mcp/supervisor-mcp.json`，由它以 `--mcp-stdio` 启动内核的 MCP 服务。
- **执行成员不挂主控工具**：派出去干活的 CLI 不带 MCP 配置，以 `AGENT_OFFICE_ROLE=worker` 启动，环境变量里去掉内核自己的变量（`KERNEL_ONLY_KEYS`，`process/env.rs:20`）。各 CLI 的非交互参数在 `orchestrator/receipt.rs` 的 `cli_args`（`orchestrator/receipt.rs:27`），例如 Claude Code 用 `--permission-mode acceptEdits`，Codex CLI 用 `exec ... --sandbox workspace-write`。
- **尝试次数**：每个任务最多尝试 6 次，含第一次（`orchestrator/managed.rs:24` 的 `MAX_ATTEMPTS`）。
- **方案确认**：会话开启“方案确认”（默认开启）时，主控提交方案后会话进入 `AWAITING_PLAN_APPROVAL`；用户确认（`POST /api/sessions/{id}/plan/approve`）、提出修改（`plan/revise`）或取消（`plan/cancel`）。关闭时方案整理完直接派发。每阶段最多 12 项任务（`parse`，`orchestrator/plan_json.rs:104,120-121`；`validate`，`orchestrator/graph.rs:129`），默认并行 3 项，可设 1–6 项（`read_policy`，`orchestrator/routing.rs:109`；`try_acquire`，`orchestrator/managed.rs:330`）。
- **MCP 工具（11 个）**：`match_and_load_skill`、`propose_execution_plan`、`dispatch_worker`、`inspect_and_verify`、`search_conversation_history`、`read_history_message`、`get_repo_map`、`find_symbol`、`read_symbol_body`、`find_references`、`get_project_blueprint`。输入定义见 [`mcp-tools.json`](./docs/kernel-contract/mcp-tools.json)。每个项目初始全部关闭，按项目授权，每次调用都重新检查（[`docs/plugins.md`](./docs/plugins.md)）。其中 `propose_execution_plan` 只在清单里，Rust 内核在授权检查后回答错误、不做规划（方案请从主对话提交，见 [`open-questions.md`](./docs/kernel-contract/open-questions.md)）。
- **验收与合入**：内核在工作树里回读改动、核对 Git 快照，运行检查。检查命令来自项目自己的文件（目前是可信基础提交里 `package.json` 的 `scripts`），每组命令按内容哈希单独征得用户同意，内容一变就重新询问；未同意时本轮停下、保留候选，原因记为 `CHECK_PERMISSION`（[`process.md` 的 User consent 一节](./docs/kernel-contract/process.md#user-consent)）。合入只做快进（`git merge --ff-only`，`stage` 和 `publish`，`orchestrator/git_run.rs:555,596`），并要求原仓库、分支、提交和授权都对得上。
- **`@` 点名**：消息里的 `@成员名` 跳过主控规划，直接派给该成员（`orchestrator/mention.rs:1`）。

### 3.3 CLI 扫描与安装（`crates/kernel/src/cli.rs`、`install.rs`、`sources.rs`）

- **扫描**：在 `PATH` 和一组常见目录里找固定清单上的可执行文件，Windows 上直接扫 `PATH` 各目录和 `%APPDATA%\npm`，不起 `where.exe`（`find_binary_windows` 和 `find_binary`，`cli.rs:505,538`）；找到后运行 `<程序> --version`（3 秒超时）。清单和目录见 [`process.md` 的 CLIs 一节](./docs/kernel-contract/process.md#clis-the-kernel-scans-and-runs)。
- **安装**：内置安装命令先分类（`plan_for`，`install.rs:84`；`manual_install_reason`，`cli.rs:339`）。只有普通的包管理器安装（`npm`、`pnpm`、`brew`、`pip`/`pip3`、`uv tool`）会在用户点“确认安装”后由内核不经 shell 运行，10 分钟超时；其余命令（含 `winget`、下载脚本再执行、需要 sudo 等）只显示出来，让用户自己在终端里运行后重新扫描。
- **其他工具的配置**：读取其他 AI 工具的本机配置（用于本地中转、模型名探测）必须先在设置里按来源逐个同意；不同意时内核不打开这些文件。

### 3.4 界面（`packages/ui`）

当前实现：

- 主界面：左侧是会话协作流和输入框（拖拽、粘贴、附件按钮上传）；顶部有主控切换、方案确认开关、进度、急停和视图切换（2D 拓扑 / 3D 办公室 / 办公列表 / 分屏）；监视栏显示调用指令、`@xterm/xterm` 终端、回执与差异。
- 2D 视图用 `@xyflow/react` 和 `@dagrejs/dagre`。3D 视图是一间办公室，用 `three` 和 `@react-three/fiber` 写在 `ui/src/office3d/`（说明见该目录的 `README.md`），只加载白名单里 `ui/public/models/` 下的 Kenney CC0 模型（来源见 [`THIRD-PARTY-NOTICES.md`](./THIRD-PARTY-NOTICES.md)）；没有 WebGL 时退回列表。
- 设置弹窗分页：本地工具、在线模型、模型调度、组织架构、技能与扩展、本地中转、项目实绩、评测工作台、派单与用量、关于与更新、小世界里的办公室；支持跟随系统、浅色、深色三种主题。
- 模型输出里的 HTML/SVG 预览默认只显示源码。用户点“运行预览”后，才在没有同源权限的沙箱 iframe 里运行，该页面不能联网（内核下发的内容安全策略见 [`process.md` 的 Static UI 一节](./docs/kernel-contract/process.md#static-ui-and-content-security-policy)）。

#### 设计意图（不是行为说明）

以下视觉规范保留作背景，不代表当前代码逐项做到：配色克制，用细分割线代替厚阴影；状态只用小圆点和细标签；数字用等宽字体，避免跳动；动效柔和；低频配置收进设置；3D 办公室和 2D 视图都能点选线程并联动详情。

## 4. 验收标准（当前可运行的检查）

1. `pnpm install --frozen-lockfile` 后，`pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build` 全部通过（CI 每次推送在 Linux 和 Windows 上、手动运行时也在 macOS 上运行这四步，并在 `pnpm test` 之前编译 Rust 内核发布版，`pnpm test` 里有脚本测试要用它）。
2. `pnpm dev` 同时启动内核（`--dev-ui`，端口 3001）和 Vite 界面（端口 5173）；`pnpm dev:desktop` 构建并启动桌面版。
3. 重启后，会话、消息、附件引用、线程状态和回执从数据库恢复；运行中被中断的任务不会自动重跑，等用户在“上次执行中断”卡片里处理。
4. 内核接口与 [`docs/kernel-contract/`](./docs/kernel-contract/README.md) 一致：`pnpm test` 里的契约漂移检查、`pnpm test:kernel-rs` 和 `pnpm --filter @agent-office/kernel-conformance test` 负责核对。
