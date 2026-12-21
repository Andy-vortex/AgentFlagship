# AgentFlagship 开发规范（SPEC.md）

> **核对范围**：2026-12-17 按提交 `cc87b8a`（分支 `rust/stage1-kernel-contract`，即上游 `eb275b6` 加上本 fork 的修复）逐节对照代码改写。标「设计意图」的段落写的是目标，不是对当前行为的描述；其余段落描述该基线提交时的行为（注：文中 `packages/kernel` 指向的 TypeScript 内核已于阶段 1 移除，现行内核为 `crates/kernel` 的 Rust 实现）。
>
> 内核的对外接口（HTTP、WebSocket、MCP、进程参数、数据目录）以 [`docs/kernel-contract/`](./docs/kernel-contract/README.md) 为准，本文只做概述。入门见 [`docs/INTERFACE.md`](./docs/INTERFACE.md)。

## 1. 产品定位

- **名称**：界面和安装包叫 AgentFlagship；代码里的包名仍是 `agent-office`（根包）和 `@agent-office/*`（子包）。是否改名尚未决定。
- **形态**：本机单用户桌面应用。Electron 外壳启动一个本地内核进程，界面通过回环地址上的 HTTP 和 WebSocket 与内核通信。
- **平台**：CI 在 Linux、macOS、Windows 上跑 lint、类型检查、测试和构建（`.github/workflows/ci.yml`）。安装包只有 macOS Apple Silicon 的打包与验收脚本（`pnpm package:mac`、`pnpm verify:mac`）；`packages/desktop/package.json` 里配置了 Windows（nsis）和 Linux（AppImage）打包目标，但仓库里没有对应的验收步骤。
- **做什么**：用户在会话里给“主控”成员发指令。主控整理方案；需要时等用户确认；再把子任务派给“执行成员”（本机 AI CLI 或配置的 API 模型）。每个执行成员在独立的 Git 工作树里改代码。内核回读改动、运行经用户同意的检查，写出交付回执，并把“已回传”“已验收”“已合入”分开记录。

### 设计意图（不是行为说明）

以下原则来自项目早期，界面即将重做，可能调整：

1. 主屏一眼看清协作流、2D/3D 工作流视图和调用详情；低频配置收进设置。
2. 任何成员都可以被选为主控，主控通过本地 MCP 服务获得调度工具。
3. 先出方案、用户拍板、再执行。
4. 会话、附件引用、调用链路和项目经验保存在本机，重启后恢复现场。

## 2. 仓库结构

pnpm workspace，`pnpm-workspace.yaml` 收录 `packages/*`，共 5 个子包：

```text
packages/
├── shared/              # 前后端共用的协议与类型（protocol.ts、store-types.ts、consent.ts 等）
├── kernel/              # （已于阶段 1 移除）原 Node.js/TypeScript 内核；现由 crates/kernel 的 Rust 内核替代
│   └── src/
│       ├── index.ts         # 入口：服务模式或 --mcp-stdio 模式
│       ├── server.ts        # Hono HTTP 路由 + ws WebSocket 网关
│       ├── local-access.ts  # 会话令牌、Host/Origin 校验
│       ├── consent-routes.ts, fatal-exit.ts, ready-file.ts, ui-csp.ts
│       ├── db/              # node:sqlite 数据库、迁移、密钥加密、用户同意记录
│       ├── uploads/         # 附件流式落盘与大小限制
│       ├── scanner/         # CLI 扫描、安装策略、其他工具配置的读取（需同意）
│       ├── pty/             # 伪终端、Git 工作树、执行成员环境变量
│       ├── mcp/             # 主控 MCP 服务、插件（Skill/MCP）授权
│       ├── supervisor/      # 规划、派工、回读、检查、回执、恢复
│       ├── providers/       # 第三方模型 API（Vercel AI SDK）
│       ├── indexer/         # 代码索引、项目蓝图、上下文包
│       └── utils/           # 日志、文件权限、工作区边界
├── ui/                  # React + Vite 界面
├── desktop/             # Electron 外壳：启动内核、重启策略、preload 桥
└── kernel-conformance/  # 从外部按接口契约检查任意内核的测试包，另含基准测试
```

内核（现为 `crates/kernel`，原 `packages/kernel` 已于阶段 1 移除）不引入浏览器或 Electron 依赖。仓库里另有 `examples/last-seat`（示例项目）、`scripts/`（检查、发布、调度实验脚本）和 `promo-video/`（宣传视频工程，不在 workspace 内，不参与构建）。

## 3. 核心模块

### 3.1 数据库与本机存储（`kernel/src/db`、`uploads`）

- 使用 Node.js 自带的 `node:sqlite`。数据文件是 `~/.agenthub/history.db`（`os.homedir()` 下的 `.agenthub`），WAL 模式。
- 结构版本记在 `PRAGMA user_version`，当前为 **6**；每一步迁移单独成事务，并记录在 `schema_migrations` 表。版本 6 新增两张用户同意表。完整的表清单和各版本内容见 [`process.md` 的 SQLite 一节](./docs/kernel-contract/process.md#sqlite-database)，以 `database.ts` 里的 `SCHEMA_MIGRATIONS` 为准。
- 主要表：`sessions`（会话、工作目录、主控、是否需要确认方案；`plan_status` 取 `IDLE`/`PLANNING`/`AWAITING_PLAN_APPROVAL`/`EXECUTING`/`COMPLETED`）、`messages`（类型 `USER_TEXT`/`SUPERVISOR_PLAN`/`PLAN_APPROVAL_CARD`/`THREAD_CARD`/`EXECUTION_FEEDBACK`/`SYSTEM_EVENT`，带全文索引）、`thread_nodes`（状态 `PENDING`/`DISPATCHING`/`RUNNING`/`REVIEWING`/`REWORKING`/`DONE`/`FAILED`）、`attachments`、`project_memories`、`providers`、`custom_agents`、`app_settings`，以及代码索引、交付记录和同意记录等表。
- 服务商 API Key 加密保存（`afsec:v1:`，AES-256-GCM），主密钥是同目录的 `secret.key`。详见 [`docs/SECRETS.md`](./docs/SECRETS.md)。
- 附件流式写入 `~/.agenthub/uploads/<会话ID>/`。单个文件不超过 25 MB，一次最多 10 个文件、合计不超过 50 MB（`uploads/multipart-stream.ts`），超出返回 413。
- 主控是本机 CLI 时，提示词里给出附件的本机路径；主控是 API 模型时，`providers/provider-router.ts` 把图片转成 base64 数据随请求发送。
- 第一次在已有数据库上启动 1.7.0 及以后的版本时，内核先用 `VACUUM INTO` 生成 `history.db.pre-1.7.0.bak`；以后不再生成，也不修改它（`db/workbench-backup.ts`）。

### 3.2 主控、MCP 工具与方案确认（`kernel/src/mcp`、`supervisor`）

- **主控**：每个会话选一名成员当主控，可以是本机 CLI 或配置的 API 成员。各 CLI 的规划调用参数在 `supervisor/ops-planning.ts`。当前只在 Claude Code 主控的调用里传入 `--mcp-config`，指向 `~/.agenthub/mcp/supervisor-mcp.json`，由它以 `--mcp-stdio` 启动内核的 MCP 服务。
- **执行成员不挂主控工具**：派出去干活的 CLI 不带 MCP 配置，以 `AGENT_OFFICE_ROLE=worker` 启动，环境变量里去掉内核自己的变量（`pty/worker-env.ts`）。各 CLI 的非交互参数在 `supervisor/orchestration-support.ts` 的 `buildPurifiedCliArgs`，例如 Claude Code 用 `--permission-mode acceptEdits`，Codex CLI 用 `exec --sandbox workspace-write`。
- **尝试次数**：每个任务最多尝试 6 次，含第一次（`supervisor/repair.ts` 的 `MAX_DELIVERY_ATTEMPTS`）。
- **方案确认**：会话开启“方案确认”（默认开启）时，主控提交方案后会话进入 `AWAITING_PLAN_APPROVAL`；用户确认（`POST /api/sessions/{id}/plan/approve`）、提出修改（`plan/revise`）或取消（`plan/cancel`）。关闭时方案整理完直接派发。每阶段最多 12 项任务（`supervisor/planning-json.ts`），默认并行 3 项，可设 1–6 项（`supervisor/task-graph.ts`）。
- **MCP 工具（11 个）**：`match_and_load_skill`、`propose_execution_plan`、`dispatch_worker`、`inspect_and_verify`、`search_conversation_history`、`read_history_message`、`get_repo_map`、`find_symbol`、`read_symbol_body`、`find_references`、`get_project_blueprint`。输入定义见 [`mcp-tools.json`](./docs/kernel-contract/mcp-tools.json)。每个项目初始全部关闭，按项目授权，每次调用都重新检查（[`docs/plugins.md`](./docs/plugins.md)）。
- **验收与合入**：内核在工作树里回读改动、核对 Git 快照，运行检查。检查命令来自项目自己的文件（目前是可信基础提交里 `package.json` 的 `scripts`），每组命令按内容哈希单独征得用户同意，内容一变就重新询问；未同意时本轮停下、保留候选，原因记为 `CHECK_PERMISSION`（[`process.md` 的 User consent 一节](./docs/kernel-contract/process.md#user-consent)）。合入只做快进（`git merge --ff-only`，`pty/run-integration.ts`），并要求原仓库、分支、提交和授权都对得上。
- **`@` 点名**：消息里的 `@成员名` 跳过主控规划，直接派给该成员（`supervisor/ops-directives.ts`）。

### 3.3 CLI 扫描与安装（`kernel/src/scanner`）

- **扫描**：在 `PATH` 和一组常见目录里找固定清单上的可执行文件，Windows 上用 `where`；找到后运行 `<程序> --version`（3 秒超时）。清单和目录见 [`process.md` 的 CLIs 一节](./docs/kernel-contract/process.md#clis-the-kernel-scans-and-runs)。
- **安装**：内置安装命令先分类（`scanner/install-policy.ts`）。只有普通的包管理器安装（npm、pnpm、brew、pip、uv tool、winget）会在用户点“确认安装”后由内核不经 shell 运行，10 分钟超时；其余命令（下载脚本再执行、需要 sudo 等）只显示出来，让用户自己在终端里运行后重新扫描。
- **其他工具的配置**：读取其他 AI 工具的本机配置（用于本地中转、模型名探测）必须先在设置里按来源逐个同意；不同意时内核不打开这些文件。

### 3.4 界面（`packages/ui`）

当前实现：

- 主界面：左侧是会话协作流和输入框（拖拽、粘贴、附件按钮上传）；顶部有主控切换、方案确认开关、进度、急停和视图切换（2D 拓扑 / 3D 办公室 / 办公列表 / 分屏）；监视栏显示调用指令、`@xterm/xterm` 终端、回执与差异。
- 2D 视图用 `@xyflow/react` 和 `@dagrejs/dagre`。3D 视图是一间办公室，用 `three` 和 `@react-three/fiber` 写在 `ui/src/office3d/`（说明见该目录的 `README.md`），只加载白名单里 `ui/public/models/` 下的 Kenney CC0 模型（来源见 [`THIRD-PARTY-NOTICES.md`](./THIRD-PARTY-NOTICES.md)）；没有 WebGL 时退回列表。
- 设置弹窗分页：CLI 工具、模型与 API、调度与省流、Skill / MCP、本地中转、项目实绩、评测工作台、派单与能耗、关于与更新；支持跟随系统、浅色、深色三种主题。
- 模型输出里的 HTML/SVG 预览默认只显示源码。用户点“运行预览”后，才在没有同源权限的沙箱 iframe 里运行，该页面不能联网（内核下发的内容安全策略见 [`process.md` 的 Static UI 一节](./docs/kernel-contract/process.md#static-ui-and-content-security-policy)）。

#### 设计意图（不是行为说明）

界面即将整体重做。以下视觉规范保留作背景，不代表当前代码逐项做到：配色克制，用细分割线代替厚阴影；状态只用小圆点和细标签；数字用等宽字体，避免跳动；动效柔和；低频配置收进设置；3D 办公室和 2D 视图都能点选线程并联动详情。

## 4. 验收标准（当前可运行的检查）

1. `pnpm install --frozen-lockfile` 后，`pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build` 全部通过（CI 在三个系统上运行这四步）。
2. `pnpm dev` 同时启动内核（`--dev-ui`，端口 3001）和 Vite 界面（端口 5173）；`pnpm dev:desktop` 构建并启动桌面版。
3. 重启后，会话、消息、附件引用、线程状态和回执从数据库恢复；运行中被中断的任务不会自动重跑，等用户在“上次执行中断”卡片里处理。
4. 内核接口与 [`docs/kernel-contract/`](./docs/kernel-contract/README.md) 一致：`pnpm test` 里的契约漂移检查和 `pnpm --filter @agent-office/kernel-conformance test` 负责核对。
