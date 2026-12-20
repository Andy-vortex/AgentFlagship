# 威胁模型

本文描述提交 `cc87b8a` 时代码的实际边界（2026-12-17 核对），不是安全承诺。AgentFlagship 是本机单用户工具：它假设运行它的系统账户可信，不防同一账户下的其他程序。每条保护都写了代码位置和固定它的测试；接口细节以 [`docs/kernel-contract/process.md`](./kernel-contract/process.md) 为准。

## 要保护什么

| 资产 | 在哪里 |
| --- | --- |
| 模型服务商的 API Key | 数据库 `providers.api_key`（加密），主密钥 `~/.agenthub/secret.key` |
| 用户的项目和 Git 历史 | 用户打开的工作目录；执行成员的工作树在 `~/.agenthub/worktrees/` |
| 本机历史数据库 | `~/.agenthub/history.db`（及 `-wal`、`-shm`、升级前备份），含会话、消息、附件引用、回执、草稿 |
| 内核会话令牌 | 每次启动随机生成，只在内存里和就绪消息中 |
| 附件和日志 | `~/.agenthub/uploads/`、`~/.agenthub/logs/` |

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
| 网络 | 不信任 | 内核只监听本机回环地址。所选 CLI 或 API 会把提示词和代码发给服务商，这是用户选择的。 |

## 入口与现有保护

表中路径相对 `packages/`；以 `supervisor/`、`db/`、`pty/` 等开头的在 `packages/kernel/src/` 下；不带目录的测试文件在 `packages/kernel/test/` 下（历史记录：`packages/kernel` 的 TypeScript 内核及其单测已于阶段 1 移除，现行边界由 Rust 内核 `crates/kernel` 与黑盒套件 `packages/kernel-conformance` 守住）。

| 入口 | 保护 | 代码 | 固定它的测试 |
| --- | --- | --- | --- |
| 回环 HTTP | 只监听 `127.0.0.1`；`Host` 与 `Origin` 必须是本机地址加端口，否则 403；所有 `/api/*` 需要 `Authorization: Bearer <令牌>`，否则 401 | `kernel/src/local-access.ts`、`server.ts` | `kernel/test/local-access.test.ts`；`kernel-conformance/test/access.test.ts`（逐条路由检查无令牌和错误令牌） |
| WebSocket `/ws` | 同样的 Host/Origin 检查；令牌放在子协议里，应答只回显 `agentflagship.v1`；客户端握手中途断开不会让内核退出 | `local-access.ts`（`checkUpgrade`）、`server.ts` | `local-access.test.ts` 的 WS 用例 |
| 令牌的传递 | 32 字节随机数，每次启动新生成；通过父子进程 IPC 或权限 0600 的 `--ready-file` 交给启动方，不进环境变量；开发模式写进系统临时目录下仅本人可读的文件 | `local-access.ts`、`ready-file.ts`、`index.ts` | `kernel/test/ready-file.test.ts` |
| Electron 窗口与 preload 桥 | 渲染进程开启 `contextIsolation`、`sandbox`，关闭 `nodeIntegration`；窗口只能停留在内核地址，跳转和重定向被拦下；只有主窗口的顶层页面能取到令牌；外部链接交给系统浏览器 | `desktop/src/main.ts`、`preload.ts` | 无自动化测试 |
| 静态界面 | 内容安全策略：脚本只来自本源和 `index.html` 内联脚本的哈希；禁止被嵌入；预览页禁止联网 | `kernel/src/ui-csp.ts` | `kernel/test/ui-csp.test.ts` |
| 文件与代码索引路由 | 先解析真实路径，目标落在工作区之外（包括经目录符号链接）就拒绝；`/api/repo/*` 只接受内核已知的工作区 | `kernel/src/utils/workspace-boundary.ts` | `kernel/test/workspace-boundary.test.ts`（符号链接用例只在 macOS/Linux 运行） |
| 上传 | 流式写入，单个 25 MB、每次 10 个、合计 50 MB，超出 413 并删除临时文件；写盘失败只让这次上传失败 | `kernel/src/uploads/multipart-stream.ts` | `kernel/test/upload-limits.test.ts` |
| 工作区命令（检查脚本、初始化命令） | 每组命令按内容哈希征得同意，内容一变就重新询问；未同意不运行，排队、恢复和经 MCP 派发的任务走同一道关；运行时用临时 HOME、精简环境变量、离线 npm | `supervisor/workspace-commands.ts`、`run-review.ts`、`db/consent-store.ts` | `kernel/test/workspace-command-consent.test.ts` |
| 其他工具的配置文件 | 按来源逐个同意；同意前不打开；撤回后立即丢掉缓存的结果和密钥；读到的密钥不经接口返回 | `scanner/external-sources.ts`、`consent-routes.ts` | `kernel/test/external-source-consent.test.ts`；`kernel-conformance/test/consent.test.ts` |
| 插件授权（Skill / MCP） | 按项目，初始关闭，每次调用重新检查；文件内容或范围变了授权失效；撤销对已连接的客户端立即生效 | `kernel/src/mcp/plugin-registry.ts` | `kernel/test/plugins.test.ts` |
| MCP stdio（`--mcp-stdio`） | 由主控 CLI 作为子进程启动，直接打开同一个数据库，不经 HTTP，没有令牌；工具调用受上面的插件授权约束 | `kernel/src/index.ts`、`mcp/mcp-server.ts` | `kernel-conformance/test/mcp-stdio.test.ts`（只列工具，不调用） |
| API Key | AES-256-GCM 加密存储；接口和事件只返回打码后的值；连接测试只把已存的 Key 发回它原来的地址，且只允许 https 或回环 http | `db/secret-box.ts`、`providers/provider-test-request.ts` | `kernel/test/secret-storage.test.ts`、`provider-test-guard.test.ts` |
| 数据目录文件 | macOS/Linux 上目录 0700、文件 0600，每次启动收紧一遍 | `utils/private-files.ts`、`db/kernel-database.ts` | `secret-storage.test.ts`；`kernel-conformance/test/lifecycle.test.ts`（POSIX） |
| CLI 安装 | 只运行普通包管理器安装，需用户确认，不经 shell，10 分钟超时；下载脚本或 sudo 类命令只展示不运行 | `scanner/install-policy.ts`、`cli-installer.ts` | `kernel/test/cli-install-policy.test.ts` |
| 执行成员进程 | 环境里去掉内核自己的变量；超时或终止时在 macOS/Linux 上结束整个进程组并等真实退出；未知退出状态记为失败 | `pty/worker-env.ts`、`pty/pty-manager.ts` | `kernel/test/worker-env.test.ts`、`worker-timeout.test.ts`、`pty-exit.test.ts` |
| 内核内部故障 | 未捕获异常或未处理的 Promise 拒绝视为致命：记录（令牌和 `Bearer` 值打码），5 秒内关闭，退出码 1；普通失败不走这条路 | `kernel/src/fatal-exit.ts` | `kernel/test/fatal-exit.test.ts` |
| 内核意外退出后 | 桌面外壳按 1、3、10 秒退避重启，5 分钟内最多 3 次，之后停下交给用户；新内核有新令牌，窗口重新加载 | `desktop/src/kernel-restart.ts`、`main.ts` | `desktop/test/kernel-restart.test.mjs`（只测策略本身，不测 Electron 接线） |

## 剩余风险与不做的事

- **没有系统级沙箱。** Git 工作树只分开文件，不限制权限。执行成员和用户确认过的检查脚本以用户身份运行，能读写用户能访问的任何文件（包括本应用的数据目录），也能联网。只在可信项目里授权运行检查。
- **同一账户下的程序能读一切。** 数据库和 `secret.key` 在同一目录，同一账户的程序可以同时读到两者并解密。加密只防数据库或备份被单独带走。
- **其他数据不加密。** 会话、消息、草稿、附件、日志都是明文，只靠文件权限保护；Windows 上不设置权限位，依赖用户目录本身的权限。
- **`history.db.pre-1.7.0.bak` 可能含明文 Key。** 它早于加密步骤生成，为了能回退而保留（见 [`SECRETS.md`](./SECRETS.md)）。
- **用户导出的环境变量会传给 CLI。** 包括 Shell 里的 API Key 和代理设置，因为这些 CLI 依赖它们。
- **进程组之外的后代不受控。** 主动脱离进程组或会话的后台进程不会被结束。Windows 上没有进程组升级，只结束单个进程。
- **MCP stdio 没有令牌。** 同一账户下能启动内核程序的人就能用这个模式访问数据库，这和直接读数据库文件的风险相同。
- **日志只在致命错误路径打码。** 其余日志行可能含路径、命令名和错误原文。
- **macOS 安装包没有 Developer ID 签名和公证。** 只有 ad hoc 签名，不能证明发布者身份；本 fork 目前没有发布安装包。
- **界面没有检查协议版本。** 内核在 `/api/health` 报告 `protocolVersion`，当前界面不核对它（契约 README 已记录）。
- **桌面外壳的窗口与 preload 限制没有自动化测试**，只在代码里。

## English

This describes the code at commit `cc87b8a` (checked 2026-12-17), not a guarantee. AgentFlagship is a single-user local tool; it trusts the OS account it runs under and cannot protect against other programs running as that account.

- **Assets:** provider API keys (encrypted in the database, master key in `~/.agenthub/secret.key`), the user's projects and Git history, the local history database, the per-launch session token, uploads and logs.
- **Untrusted:** web pages, the opened repository (its scripts and config), plugins, model output, the network. The driven CLIs are partly trusted: they run with the user's permissions and no OS sandbox.
- **Protections today:** loopback-only listener with Host/Origin checks and a bearer token on every `/api` route and on the WebSocket; token handed over IPC or an owner-only ready file; sandboxed, context-isolated Electron renderer that only the main frame may get the token from; content security policy for the UI and a network-less preview page; real-path workspace boundaries; streamed, size-limited uploads; per-content consent for workspace commands and per-source consent for other tools' config; per-project plugin grants checked on every call; encrypted keys returned masked only; owner-only data files on POSIX; package-manager-only CLI installs after confirmation; worker environment stripping and process-group termination on POSIX; fatal-error exit with redaction; bounded kernel restart in the desktop shell. The table above names the code and the test for each.
- **Residual risks / non-goals:** no OS sandbox (worktrees separate files, not permissions); same-user programs can read the data directory including the key file; other data is plaintext; the pre-1.7.0 backup may hold plaintext keys; exported shell variables reach the CLIs; detached descendants and Windows process trees are not fully stopped; `--mcp-stdio` has no token; logs are redacted only on the fatal path; macOS builds are unsigned and unnotarized and this fork has published no installers; the UI does not check the protocol version; the Electron window restrictions have no automated test.
