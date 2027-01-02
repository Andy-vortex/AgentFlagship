# 威胁模型

本文描述提交 `cc87b8a` 时代码的实际边界（2026-12-17 核对；保护表与剩余风险已于 D2 按 `6d34a31` 对照 Rust 内核更新；本地文件夹写回的内容按 `699ab725` 核对，2026-12-26；定时任务的内容按 `09e2dd1c` 核对，2026-12-27），不是安全承诺。AgentFlagship 是本机单用户工具：它假设运行它的系统账户可信，不防同一账户下的其他程序。每条保护都写了代码位置和固定它的测试；接口细节以 [`docs/kernel-contract/process.md`](./kernel-contract/process.md) 为准。

## 要保护什么

| 资产 | 在哪里 |
| --- | --- |
| 模型服务商的 API Key | 数据库 `providers.api_key`（加密），主密钥 `~/.agenthub/secret.key` |
| 用户的项目和 Git 历史 | 用户打开的工作目录；执行成员的工作树在 `~/.agenthub/worktrees/` |
| 本机历史数据库 | `~/.agenthub/history.db`（及 `-wal`、`-shm`、升级前备份），含会话、消息、附件引用、回执、草稿 |
| 内核会话令牌 | 每次启动随机生成，只在内存里和就绪消息中 |
| 附件和日志 | `~/.agenthub/uploads/`、`~/.agenthub/logs/` |
| 用户的本地文件夹（不是 Git 仓库的项目） | 用户选的位置；程序只在写回和撤销时改它 |
| 本地文件夹的内部副本和写回备份 | `~/.agenthub/local/<项目编号>/`，含文件原文，不加密 |

## 信任谁，不信任谁

| 对象 | 是否信任 | 说明 |
| --- | --- | --- |
| 本机用户 | 信任 | 所有授权、同意和合入都由用户决定。 |
| 桌面外壳（Electron 主进程） | 信任 | 启动内核、持有令牌、只把令牌交给主窗口。 |
| 同一系统账户下的其他程序 | 无法防范 | 能直接读数据目录（包括数据库和密钥文件）。 |
| 浏览器里的网页 | 不信任 | 不能访问内核接口（见下方 Host/Origin 和令牌）。 |
| 作为工作区打开的仓库（文件、脚本、配置） | 不信任 | 它的 `package.json` 脚本和 `.agentoffice.json` 初始化命令必须经用户按内容确认才会运行。 |
| 插件（Skill 文件、内置 MCP 工具） | 不信任，按项目授权 | 初始全部关闭；文件内容变了授权就失效。 |
| 模型输出（方案、回执、HTML 预览） | 不信任 | 当作待核对的材料；HTML 预览要用户点击才运行，且在沙箱里。 |
| 被驱动的 AI CLI（执行成员、主控） | 部分信任 | 用户自己安装，以用户权限运行，没有系统级沙箱。 |
| 定时任务 | 只替用户说话，不替用户点头 | 只有用户能建；到点把用户写好的一句话发进会话，之后的方案仍要用户批准。 |
| 网络 | 不信任 | 内核只监听本机回环地址。所选 CLI 或 API 会把提示词和代码发给服务商，这是用户选择的。 |

## 入口与现有保护

表中“代码”列路径相对仓库根；Rust 内核在 `crates/kernel/src/`，黑盒测试在 `packages/kernel-conformance/test/`（下文简写 `c/`），Rust 单测写模块名。

| 入口 | 保护 | 代码 | 固定它的测试 |
| --- | --- | --- | --- |
| 回环 HTTP | 只监听 `127.0.0.1`；`Host` 与 `Origin` 必须是本机地址加端口，否则 403；所有 `/api/*` 需要 `Authorization: Bearer <令牌>`，否则 401 | `crates/kernel/src/access.rs`、`crates/kernel/src/server.rs` | `access.rs` 单测；`c/access.test.ts`（逐条路由检查无令牌和错误令牌） |
| WebSocket `/ws` | 同样的 Host/Origin 检查；令牌放在子协议里，应答只回显 `agentflagship.v1`；客户端握手中途断开不会让内核退出 | `check_upgrade`（`crates/kernel/src/access.rs:94`）、`crates/kernel/src/server.rs` | `c/access.test.ts` 的 WS 用例 |
| 令牌的传递 | 32 字节随机数，每次启动新生成；只通过权限 0600 的 `--ready-file` 交给启动方，不进环境变量；开发模式写进系统临时目录下仅本人可读的文件 | `Access::new`（`crates/kernel/src/access.rs:30`）、`write_ready_file`（`crates/kernel/src/main.rs:227`） | `main.rs` 的 `ready_file_is_private_and_complete`；`c/lifecycle.test.ts` |
| Electron 窗口与 preload 桥 | 渲染进程开启 `contextIsolation`、`sandbox`，关闭 `nodeIntegration`；窗口只能停留在内核地址，跳转和重定向被拦下；只有主窗口的顶层页面能调用主进程的 IPC 通道（取令牌、选文件夹、打开外部链接等，一个不例外）；只有 http(s) 的外部链接交给系统浏览器 | `packages/desktop/src/main.ts`、`packages/desktop/src/preload.ts`、`packages/desktop/src/web-guards.ts`、`packages/desktop/src/ipc-sender.ts` | `packages/desktop/test/web-guards.test.mjs`（纯函数与模拟对象：主框架仅起始页、子框架仅 `/preview-frame.html` 与同源 `blob:`、`guardNavigation` 拦截未允许导航与全部重定向、`guardPermissions` 默认拒绝权限仅允许主框架 `clipboard-sanitized-write`）、`packages/desktop/test/ipc-sender.test.mjs`（`isMainWindowSender` 仅接受主窗口主框架内核根页；`mainWindowIpc` 登记的通道拒绝其他发送方；按源码核对 `main.ts` 的每个通道都经它登记）；`contextIsolation`/`sandbox`/`nodeIntegration`、`preload` 桥、外部链接处理及真实 Electron 窗口/会话/IPC 接线没有自动化测试 |
| 静态界面 | 内容安全策略：脚本只来自本源和 `index.html` 内联脚本的哈希；禁止被嵌入；界面页面只能连本机内核，不能连外部地址；预览页禁止联网 | `crates/kernel/src/ui.rs` | `ui.rs` 单测；`c/lifecycle.test.ts` |
| 文件与代码索引路由 | 先解析真实路径，目标落在工作区之外（包括经目录符号链接）就拒绝；`/api/repo/*` 只接受内核已知的工作区 | `crates/kernel/src/workspace_files.rs` | `crates/kernel/src/workspace_files_tests.rs`；`c/workspace.test.ts` |
| 上传 | 流式写入，单个 25 MB、每次 10 个、合计 50 MB，超出 413 并删除临时文件；写盘失败只让这次上传失败 | `crates/kernel/src/uploads.rs` | `c/uploads.test.ts` |
| 工作区命令（检查脚本、初始化命令） | 每组命令按内容哈希征得同意，内容一变就重新询问；未同意不运行，排队、恢复和经 MCP 派发的任务走同一道关；运行时用临时 HOME、精简环境变量、离线 npm | `crates/kernel/src/consent.rs`、`crates/kernel/src/orchestrator/batch_review.rs` | `c/consent-runs.test.ts`、`c/flow-run.test.ts` |
| 其他工具的配置文件 | 按来源逐个同意；同意前不打开；撤回后立即丢掉缓存的结果和密钥；读到的密钥不经接口返回 | `crates/kernel/src/sources.rs`、`crates/kernel/src/external_read.rs` | `c/consent.test.ts` |
| 插件授权（Skill / MCP） | 按项目，初始关闭，每次调用重新检查；文件内容或范围变了授权失效；撤销对已连接的客户端立即生效 | `crates/kernel/src/orchestrator/plugins.rs` | `orchestrator/plugins.rs` 单测；`c/parity.test.ts` |
| MCP stdio（`--mcp-stdio`） | 由主控 CLI 作为子进程启动，直接打开同一个数据库，不经 HTTP，没有令牌；几个内核同时启动时，只有一个做升级（一把写锁、一个事务），别的等它；工具调用受上面的插件授权约束 | `crates/kernel/src/mcp/` | `c/mcp-stdio.test.ts`、`crates/kernel/tests/mcp_stdio.rs`、`crates/kernel/tests/db_start.rs` |
| API Key | AES-256-GCM 加密存储；接口和事件只返回打码后的值；连接测试只把已存的 Key 发回它原来的地址，且只允许 https 或回环 http | `crates/kernel/src/secret.rs`、`crates/kernel/src/net.rs` | `secret.rs` 单测、`repo/providers.rs` 单测 |
| 数据目录文件 | macOS/Linux 上目录 0700、文件 0600，每次启动收紧一遍 | `crates/kernel/src/fsutil.rs` | `fsutil.rs` 单测；`c/lifecycle.test.ts`（POSIX） |
| CLI 安装 | 只运行普通包管理器安装，需用户确认，不经 shell，10 分钟超时；下载脚本或 sudo 类命令只展示不运行 | `crates/kernel/src/install.rs` | `install.rs` 单测 |
| 执行成员进程 | 环境里去掉内核自己的变量；三平台进程树收容、退出确认与工作树隔离（[`platforms.md`](./kernel-contract/platforms.md) 第 15、26 条）；未知退出状态记为失败 | `crates/kernel/src/process/env.rs`、`crates/kernel/src/pty.rs`、`crates/kernel/src/orchestrator/exit_confirm.rs` | `crates/kernel/src/process/tests.rs`、`crates/kernel/src/pty_tests.rs`、`c/flow-containment*.test.ts` |
| 导入本地文件夹 | 只有界面能发起（会话令牌，没有 MCP 工具，也没有定时任务能到这里），请求里要带用户的同意和所看说明的哈希；大文件夹再问一次，超过上限拒绝；疑似含密码的文件、链接和只在云端的文件默认不导入。规划和成员都用内部副本 | `crates/kernel/src/local/routes.rs`、`crates/kernel/src/local/scan.rs`、`crates/kernel/src/local/rules.rs` | `c/local-projects.test.ts`；`local/routes_tests.rs`、`local/scan_tests.rs` |
| 写回本地文件夹 | 见下文“本地文件夹写回” | `crates/kernel/src/local/publish.rs`、`crates/kernel/src/local/writeback/`、`crates/kernel/src/local/settle.rs`、`crates/kernel/src/local/undo.rs` | `c/local-approval.test.ts`、`c/local-write-back.test.ts`、`c/local-conflict.test.ts`、`c/local-write-back-killed.test.ts`；`local/publish_tests.rs`、`local/writeback/tests/` |
| 定时任务 | 见下文“定时任务” | `crates/kernel/src/schedule/`、`crates/kernel/src/orchestrator/scheduled_turn.rs` | `c/schedules.test.ts`、`c/schedule-gates.test.ts`、`c/schedule-turns.test.ts`；`schedule/*_tests.rs`、`orchestrator/scheduled_turn_tests.rs` |
| 内核内部故障 | panic 视为致命：记录（令牌和 `Bearer` 值打码），5 秒硬上限内收尾并退出码 1；普通失败不走这条路 | `install_panic_hook`（`crates/kernel/src/main.rs:246`） | `crates/kernel/tests/fatal_exit.rs` |
| 内核意外退出后 | 桌面外壳按 1、3、10 秒退避重启，5 分钟内最多 3 次，之后停下交给用户；新内核有新令牌，窗口重新加载 | `packages/desktop/src/kernel-restart.ts`、`packages/desktop/src/main.ts` | `packages/desktop/test/kernel-restart.test.mjs`（只测策略本身，不测 Electron 接线） |

## 本地文件夹写回

这是程序唯一会改用户本地文件夹的功能（写回，以及撤销写回）。

- **谁能触发，用户在哪一步同意。** 只有两条路：用户亲自在方案卡上批准了方案，这一轮检查和复核都通过后写回；或者用户在恢复区点「写回文件夹」（有冲突时可以选择用成员的版本覆盖）。没有经过用户批准就开始的方案、恢复后继续的那一轮，都要再点一次。直接派给成员的任务（用户点名，或主控用 MCP 工具派人）没有方案卡，结果不自动写回，恢复区也不给写回按钮：成果留在内部副本的候选分支，收尾消息和恢复区写明分支名和取回命令，命令由用户自己运行，把成果放进文件夹旁边的一个新文件夹。聊天里打“确认方案”不算批准，只会提示去看方案卡。批准和点击都带着用户当时看到的内容，内容变了就不算数。撤销也只由用户点击触发。
- **会写哪里。** 只写用户登记的那个文件夹里成员改过的文件：新建、修改、删除，或改可执行权限；需要时新建目录，或删掉因此变空的目录。写的时候旁边会短暂出现以 `.agentoffice-` 开头的临时文件和探测文件。每一步之前都核对文件夹还是原来那个，它自己和上级目录都没有换成链接；不是就不动。文件夹以外的路径、链接、子模块，以及成员新建的、名字像密码或密钥的文件一律拒绝。
- **不覆盖用户的改动。** 成员要改的文件用户也改过，或者被别的程序占用，整次写回停下，已经写的退回去。用户选择覆盖时，只换掉他看到的那个版本，换下的内容另存在 `replaced/`。放新文件只用“同名就失败”的方式，磁盘不支持这种方式时一个文件都不写。
- **内核被杀或断电以后。** 动用户的文件之前，先把日志和每个文件的新旧内容写进内部目录并落盘。下次启动、或下一次用到这个项目之前，先处理没做完的写回：用户仍然要它、而且没人动过这些文件，就接着写完；否则退回原样。用户后来改过的文件不动，并列出名字；断电时丢了的文件尽量用备份补回；补不回的列出名字，读不到的下次再试。
- **撤销。** 每个项目保留最近 20 次、最多 30 天。写回之后用户又改过的文件，撤销时不动。

## 定时任务

用户在对话顶部的「定时任务」里新建和查看，用法见 [`schedules.md`](./schedules.md)。

- **谁能触发。** 只有持会话令牌的用户能新建、修改、立即运行或删除，没有 MCP 工具能做这些。新建时要确认“到点后会调用模型，可能不止一次，可能产生费用”；换了那句话、时间安排或主控，要重新确认，按旧说明确认过的也要重新确认，确认之前不运行。
- **能做什么。** 到点把用户写好的一句话发进指定会话，交给主控。定时任务本身不写文件、不启动程序。
- **用户点头之前只读。** 从到点到用户亲自确认，内核只调用由它自己加的参数强制只读的东西，不靠提示词。在线模型不带任何工具。Claude Code 直接回答和整理记忆时只有 `Read`、`Grep`、`Glob`，不加载也不许用 MCP 工具，关掉用户的钩子和技能；写方案时没有任何工具。其他 CLI（Codex、Gemini、Qwen、Grok、OpenCode、Antigravity、Cursor、CodeBuddy、Kimi、Copilot）按官方文档没有可靠的只读办法，或者查不到依据，一律不调用：留一张卡，用户点「现在开始」才开始，那一下只让这句话开始，不等于批准方案。名单在 `crates/kernel/src/orchestrator/unattended.rs`，由 `c/schedule-read-only.test.ts` 和 `orchestrator/unattended_tests.rs` 固定。
- **不替用户点头。** 会话必须开着“方案确认”；这句话不能是批准用语、修改意见、`@` 点名、压缩记忆的命令，也不能点名没授权的技能；保存时查一次，发送时在同一个事务里再查一次。这一轮的方案总是等用户批准，之后关掉“方案确认”也一样；批准之前不派工、不合入、不写回，MCP 的 `dispatch_worker` 也被拒绝。
- **内核被杀以后。** 发消息、记一次运行、算下一次时间在同一个事务里，要么都有要么都没有，同一个时间点不会发两次。发出后规划被打断的，只记下来，不重发。关机期间错过的默认只记一笔；用户选了补跑，也只补最近的一次。

## 剩余风险与不做的事

- **没有系统级沙箱。** Git 工作树只分开文件，不限制权限。执行成员和用户确认过的检查脚本以用户身份运行，能读写用户能访问的任何文件（包括本应用的数据目录），也能联网。只在可信项目里授权运行检查。
- **同一账户下的程序能读一切。** 数据库和 `secret.key` 在同一目录，同一账户的程序可以同时读到两者并解密。加密只防数据库或备份被单独带走。
- **其他数据不加密。** 会话、消息、草稿、附件、日志都是明文，只靠文件权限保护；Windows 上不设置权限位，依赖用户目录本身的权限。
- **`history.db.pre-1.7.0.bak` 可能含明文 Key。** 旧版程序在加密之前生成了它，内核为了能回退而保留（见 [`SECRETS.md`](./SECRETS.md)）；Rust 内核生成的 `history.db.schema-v<N>.bak` 会在启动时封存明文 Key（见 [`process.md`](./kernel-contract/process.md#sqlite-database)）。
- **用户导出的环境变量会传给 CLI。** 包括 Shell 里的 API Key 和代理设置，因为这些 CLI 依赖它们。
- **写回本地文件夹仍有极小的空档。** 核对文件和替换文件是两个动作，中间别的程序可能刚好动了同一个文件。程序先把原文件挪到旁边再核对，发现不对就放回去，但挡不住同一账户下蓄意捣乱的程序。
- **写回在真实磁盘和真实断电下还没有验证。** 不支持硬链接的磁盘、写到一半被杀、断电丢文件，都只用自动测试模拟过。要人工验证的有：真的 exFAT、FAT32 磁盘，真的 SMB 网络共享，写回途中真的断电或拔盘。程序目前也不能提前告诉用户磁盘支不支持，要到写回前试过才知道。
- **内部副本不是隔离。** 成员以用户身份运行，工作目录是副本，但技术上仍能读写用户能访问的文件，包括原来的文件夹和没有导入的敏感文件。
- **定时任务会在用户不在时调用主控。** 它会把会话内容发给用户选的服务商，可能产生费用。只读靠 Claude Code 自己执行这些参数，内核没有再加一层系统沙箱；公司统一下发的钩子（managed policy）关不掉；它仍能读到同一账户能读的文件。用户亲自发的话不受这条限制：主控是本机 CLI 时，直接回答用的是这个 CLI 自己的权限设置。
- **进程树收容的剩余边界。** Linux（subreaper 垫片）与 Windows（Job Object）已收容脱离进程组的后代，macOS 进程层子进程有管道垫片、终端执行成员有看护进程（内核被 `SIGKILL` 后由它结束整棵树），但仍只针对非对抗性后代进程（[`platforms.md`](./kernel-contract/platforms.md) 第 15 条、[`open-questions.md`](./kernel-contract/open-questions.md) 第 28–30 条）：同用户下蓄意逃逸的进程无法防范；macOS 上脱离会话并切换用户的后代无法归因；Linux / macOS 上内核被 `SIGKILL` 时，正在运行的那一条 git 命令和版本探测不会被结束，会自己运行完；他人用户进程只报告不杀（触发工作树隔离）；Windows 下内核进程 DACL 收紧对 WER 崩溃转储的影响未实测。
- **MCP stdio 没有令牌。** 同一账户下能启动内核程序的人就能用这个模式访问数据库，这和直接读数据库文件的风险相同。
- **日志打码只覆盖密钥形态。** Rust 内核每行日志写盘前都会打码令牌、`Bearer`、`afsec:` 等敏感值，但工作目录、命令、CLI 输出原文和错误原文仍会记录，桌面外壳日志也不打码。
- **macOS 安装包没有 Developer ID 签名和公证。** 只有 ad hoc 签名，不能证明发布者身份；本 fork 目前没有发布安装包。
- **桌面外壳的 Electron 实际接线与部分窗口/preload 限制没有自动化测试。** 导航/重定向/权限守卫规则（`packages/desktop/test/web-guards.test.mjs`）和 IPC 主窗口主框架来源校验规则（`packages/desktop/test/ipc-sender.test.mjs`）已有单测，但 `contextIsolation`/`sandbox`/`nodeIntegration`、`preload` 桥、外部链接交给系统浏览器以及守卫挂到真实 Electron 窗口/会话/IPC 的接线仍没有自动化测试，只在代码里。

## English

This describes the code at commit `cc87b8a` (checked 2026-12-17; protections table and residual risks updated at `6d34a31` for the Rust kernel; local folder write-back checked at `699ab725`, 2026-12-26; scheduled tasks checked at `09e2dd1c`, 2026-12-27), not a guarantee. AgentFlagship is a single-user local tool; it trusts the OS account it runs under and cannot protect against other programs running as that account.

- **Assets:** provider API keys (encrypted in the database, master key in `~/.agenthub/secret.key`), the user's projects and Git history, the local history database, the per-launch session token, uploads and logs, the user's local folders, and the internal copies and write-back backups in `~/.agenthub/local/<id>/` (plaintext).
- **Untrusted:** web pages, the opened repository (its scripts and config), plugins, model output, the network. The driven CLIs are partly trusted: they run with the user's permissions and no OS sandbox.
- **Protections today:** loopback-only listener with Host/Origin checks and a bearer token on every `/api` route and on the WebSocket; token handed over an owner-only `--ready-file`; sandboxed, context-isolated Electron renderer whose main frame alone may call the main process (token, folder picker, external links); content security policy for the UI and a network-less preview page; real-path workspace boundaries; streamed, size-limited uploads; per-content consent for workspace commands and per-source consent for other tools' config; per-project plugin grants checked on every call; encrypted keys returned masked only; owner-only data files on POSIX; package-manager-only CLI installs after confirmation; worker environment stripping, cross-platform process-tree containment, exit confirmation and worktree quarantine; fatal panic exit with redaction; bounded kernel restart in the desktop shell. The table above names the code and the test for each.
- **Local folder write-back:** the only feature that changes a user's local folder. It starts in two ways only: a run whose plan the user approved on its card passes its checks and review, or the user clicks in the recovery list. A plan that started without that approval, and a resumed run, need the click; the result of a member named directly is not written back; typing the approval phrase approves nothing for such a project. It writes only files inside the registered folder, refuses links, submodules, new files with key-like names and a folder that was moved or replaced, and stops as a whole when the user changed a file too or another program has it open. Before anything is touched, a journal and both contents of every file are on disk; after a kill or power cut the next start carries the write-back through or puts it back, and names what it could not settle. An undo covers the last 20 write-backs, up to 30 days, and leaves files changed since alone.
- **Scheduled tasks:** created and viewed from the header of a conversation ([guide](./schedules.md#english)). Only the user, with the session token, can create, change or run one, after confirming that a run calls models, possibly more than once, and may cost money. A task posts one sentence into a session that asks for plan approval. Until the user says yes in person the kernel calls only what its own arguments hold to reading: an API model without tools, or Claude Code with `Read`, `Grep` and `Glob` alone, no MCP and no user hooks. Any other CLI supervisor is not called; a card waits for the user to start the sentence (`crates/kernel/src/orchestrator/unattended.rs`). It approves nothing: nobody is dispatched and nothing is merged or written back before the user approves that turn's plan, even if the setting is switched off meanwhile. The message, the run and the next slot are stored in one transaction, so a slot is never posted twice; an interrupted turn is noted and not sent again.
- **Residual risks / non-goals:** another work tree inside of a member's own, of which a failed removal took both the `.git` and the registration, cannot be told from a folder the member made, so what is left in it is taken into the delivery as the member's work ([contract](./kernel-contract/README.md)); a tiny gap remains between checking a file and replacing it during a write-back; volumes without hard links, kills and power loss are only simulated in tests, so real exFAT, FAT32 and SMB volumes and a real power cut or unplugged disk still need checking by hand; the internal copy is no sandbox; a scheduled task calls the supervisor while the user is away, which sends the conversation to the chosen provider and may cost money, and its reading-only rests on Claude Code enforcing the arguments (managed-policy hooks stay on); a CLI supervisor answering what the user typed uses its own permission settings; no OS sandbox (worktrees separate files, not permissions); same-user programs can read the data directory including the key file; other data is plaintext; the legacy pre-1.7.0 backup may hold plaintext keys (Rust `schema-v<N>.bak` backups seal plaintext keys on start-up); exported shell variables reach the CLIs; process-tree containment does not stop deliberate same-user escapes, macOS cannot attribute session-detached processes of another user, on Linux and macOS the one git command or version probe running when the kernel is killed is not ended and finishes by itself, other-user processes are reported rather than killed, and Windows WER crash dumps under DACL hardening are untested; `--mcp-stdio` has no token; kernel logs redact tokens/keys on every line but still record paths, commands and raw errors, and desktop shell logs are not redacted; macOS builds are unsigned and unnotarized and this fork has published no installers; the navigation/redirect/permission guard rules (`packages/desktop/test/web-guards.test.mjs`) and IPC main-frame sender check (`packages/desktop/test/ipc-sender.test.mjs`) have unit tests, but `contextIsolation`/`sandbox`/`nodeIntegration`, the preload bridge, external-link handling, and actual Electron window/session/IPC wiring have no automated test.
