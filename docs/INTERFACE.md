# 内核接口导读

本文是读者导引，不是规范。内核接口的唯一依据是 [`docs/kernel-contract/`](./kernel-contract/README.md)；两者不一致时以契约为准。本文按提交 `f29b182` 核对（2026-12-22）。

## 内核是什么

内核（`crates/kernel`）是桌面应用背后的本地服务进程：保存会话和设置，调度 AI CLI 与 API 模型，管理 Git 工作树，并通过回环地址上的 HTTP 和 WebSocket 把这些能力交给界面。它还能以 `--mcp-stdio` 模式作为 MCP 服务，供主控 CLI 调用。

## 怎么启动，怎么知道端口和令牌

- 桌面外壳（`packages/desktop/src/kernel-manager.ts`）从 3001 开始找一个空闲端口，通过环境变量 `PORT` 与 `--ready-file <路径>` 参数直接启动内核程序（没有 Node IPC 通道）。
- 内核开始监听后把就绪消息 `{"type":"kernel-ready","port":…,"token":…}` 写入 `--ready-file`（仅本人可读）。桌面外壳读取后用令牌轮询 `GET /api/health`，从启动算起最多等 30 秒（`packages/desktop/src/kernel-launch.ts` 的 `readyTimeoutMs`）。
- 其他启动方（例如一致性测试套件）同样通过 `--ready-file <路径>` 获取就绪消息。
- 令牌每次启动都换新，不进环境变量。参数、环境变量、退出码和数据目录见 [`process.md`](./kernel-contract/process.md)。

## 客户端怎么认证

- HTTP：每个 `/api/*` 请求带 `Authorization: Bearer <令牌>`；`Host` 必须是 `127.0.0.1:<端口>` 或 `localhost:<端口>`，带 `Origin` 时也必须是这两个本机地址之一。
- WebSocket：连接 `ws://127.0.0.1:<端口>/ws`，令牌放在子协议里：`agentflagship.v1, auth.<令牌>`。
- 桌面界面通过 preload 桥 `window.agentOfficeDesktop.getKernelSession()` 取令牌；浏览器开发模式要用户手动粘贴开发凭据文件的内容。细节见 [`ws.md`](./kernel-contract/ws.md) 和 [`process.md` 的 HTTP 一节](./kernel-contract/process.md#http-surface-rules-shared-by-all-routes)。

## HTTP 路由

[`openapi.yaml`](./kernel-contract/openapi.yaml) 里共有 **122** 个操作：121 个在 `/api` 下，另一个是静态界面。可以这样数：

```sh
grep -cE '^    (get|post|put|delete|patch):' docs/kernel-contract/openapi.yaml
```

按用途大致分为：

| 类别 | 路径前缀 | 操作数 |
| --- | --- | --- |
| 健康检查与首屏数据 | `/api/health`、`/api/bootstrap` | 2 |
| 会话、消息、方案、交付、恢复、草稿、附件 | `/api/sessions`、`/api/messages`、`/api/threads`、`/api/deliveries`、`/api/uploads`、`/api/workbench` | 36 |
| 成员、CLI、服务商、本地中转 | `/api/agents`、`/api/cli-store`、`/api/custom-agents`、`/api/providers`、`/api/local-relays` | 15 |
| 调度策略与用量 | `/api/routing-policy`、`/api/telemetry` | 6 |
| Skill 与项目记忆 | `/api/skills`、`/api/memories` | 8 |
| 代码索引与工作区文件 | `/api/repo`、`/api/workspace` | 11 |
| 用户同意 | `/api/external-sources`、`/api/workspace-commands` | 5 |
| 其他 | `/api/logs`、`/api/office3d`、`/api/worktree-leftovers` | 6 |
| 小世界 | `/api/world` | 13 |
| 本地文件夹项目 | `/api/local-projects` | 11 |
| 组织架构 | `/api/org` | 6 |
| 定时任务 | `/api/schedules`、`/api/sessions/{id}/schedules` | 7 |
| 静态界面 | `/{uiPath}` | 1 |

每个操作的参数、返回结构和错误码（`x-codes`）都在 `openapi.yaml` 里。所有 `/api` 路由还可能返回 401、403 和 `500 INTERNAL_ERROR`。

## WebSocket 事件

服务端有 28 种事件，客户端有 3 种消息（[`ws.md`](./kernel-contract/ws.md)，结构定义在 [`ws/`](./kernel-contract/ws/server-events.schema.json)）。用平常话说：

- **会话与消息**：会话新建或变化、消息新增或更新、主控回答的流式文字、重连时发给本连接的会话快照。
- **执行**：线程状态变化、任务从一个线程交接到另一个线程、批次验收状态、执行成员终端的输出。
- **配置变化**：成员列表、Skill、服务商、调度策略、项目记忆变了；CLI 安装进度；残留成员工作目录清单变了。
- **小世界、本地文件夹、组织架构与定时任务**：账本、里程碑、布局和个人资料变化；本地文件夹项目的状态与进度；组织架构被替换；定时任务变化、运行或跳过。
- **错误**：HTTP 请求已经应答之后，后台调度失败。

客户端可以订阅某个会话（可要求补一份快照），向某个线程的终端输入文字，或调整终端尺寸。事件没有序号，也不重放；断线后靠订阅时的快照和 REST 路由补齐。

## MCP 工具

`--mcp-stdio` 模式提供 11 个工具：`match_and_load_skill`、`propose_execution_plan`、`dispatch_worker`、`inspect_and_verify`、`search_conversation_history`、`read_history_message`、`get_repo_map`、`find_symbol`、`read_symbol_body`、`find_references`、`get_project_blueprint`。输入结构见 [`mcp-tools.json`](./kernel-contract/mcp-tools.json)。每个工具按项目授权，初始关闭（[`plugins.md`](./plugins.md)）。

## 协议版本

`GET /api/health` 返回 `protocolVersion`，当前为 **2**，也是 `openapi.yaml` 的 `info.version`。只增加内容（新路由、新事件、新的可选字段）时不变；任何可能让现有客户端出错的改动都要加一。客户端发现版本不符时不应默默配对，应该停下并提示用户。界面每次连上都会核对：没读到版本之前，确认类按钮不能按并写明原因，这期间的点击不补发；版本不符时除了停止、暂停和保存草稿，什么改动都不发，并提示“内核和界面不是同一版，请重启应用”。

## 怎么核对一个内核

`packages/kernel-conformance` 只从外部检查内核：经 HTTP、WebSocket 和 stdio，不导入内核源码。

```sh
pnpm test:kernel-rs                                                                     # 检查本仓库的 Rust 内核
AO_KERNEL_CMD='["/path/to/kernel"]' pnpm --filter @agent-office/kernel-conformance test  # 检查另一个内核程序
```

被检查的内核必须支持 `--ready-file`。测试给每个文件一个全新的临时 HOME，并用假程序替换所有 AI CLI，不会运行真实 CLI，也不联网。覆盖情况和未覆盖的原因见 [契约 README 的 Coverage 一节](./kernel-contract/README.md#coverage) 和 [`uncovered.json`](./kernel-contract/uncovered.json)。

`openapi.yaml` 手工维护，改了路由或返回类型要在同一个改动里更新它。`ws/` 下的结构从协议类型生成，不能手改；改了协议类型后按 [契约 README](./kernel-contract/README.md#files) 的命令重新生成。`pnpm test` 只查契约里能和 TypeScript 源码对上的部分：`ws/` 的结构、`openapi.yaml` 里与 `packages/shared` 同名类型的字段及必填项，以及小世界、组织、本地文件夹的路由和错误码声明。它不核对内核实际有哪些路由、实际返回什么：路由清单由内核的 cargo 测试 `contract_operation_list_matches_openapi`（`crates/kernel/src/server.rs`）核对，真实响应由上面的 `pnpm test:kernel-rs` 核对。

## English

This is a reader's guide; [`docs/kernel-contract/`](./kernel-contract/README.md) is the single source. The kernel (`crates/kernel`) is the local service behind the desktop app. The desktop shell picks a free port from 3001, passes it as `PORT` along with `--ready-file <path>`, and reads `{"type":"kernel-ready","port","token"}` from that file (there is no Node IPC channel). Every `/api` request carries `Authorization: Bearer <token>` and a loopback `Host`/`Origin`; the WebSocket carries the token in the sub-protocol `agentflagship.v1, auth.<token>`. `openapi.yaml` has 122 operations (121 under `/api` plus the static UI); count them with the `grep` above. There are 26 server events and 3 client messages, and 11 MCP tools in `--mcp-stdio` mode. `protocolVersion` is 2 and is `info.version` of `openapi.yaml`; a client must not pair silently with a different version. The UI checks it on every connection: until the kernel has answered, the buttons that agree to something are off and say why, and to a kernel of another version it sends no change at all except a stop, a pause and the draft of a message. Check any kernel with `pnpm --filter @agent-office/kernel-conformance test`, pointing `AO_KERNEL_CMD` at it.
