# 运行手册：在自己电脑上使用 AgentFlagship

给在自己电脑上运行本应用的人看。报错文字、设置页名称和数据库版本按提交 `f29b182` 核对（2026-12-22）。这里写的报错文字都能在代码里找到；没有写进来的情况，不代表不会发生。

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
| 升级前快照 | `history.db.schema-v<N>.bak`（Rust 内核在每次升级已有数据库前生成并校验，`N` 为升级前的版本；可能还有 `history.db.schema-v<N>.2.bak` 等，见“升级、自动备份与回退”） |
| 旧版升级前快照 | `history.db.pre-1.7.0.bak`（1.7.0 到 2.0.0 的旧版程序可能留下；现在的内核不生成它，也不改它的内容） |
| API Key 的主密钥 | `secret.key` |
| 内核日志 | `logs/kernel.log`、`logs/kernel.1.log` … `logs/kernel.4.log`（旧版程序可能留下 `logs/kernel.prev.log`） |
| 桌面外壳日志 | `logs/desktop-main.log`、`logs/desktop-kernel.log`，以及对应的 `.prev.log` |
| 附件 | `uploads/<会话ID>/` |
| Skill 文件 | `skills/*.md`（项目里还可以有 `.agenthub/skills/*.md`） |
| 主控的 MCP 配置 | `mcp/supervisor-mcp.json` |
| 执行成员的 Git 工作树 | `worktrees/<会话ID>/…` |
| 不再使用的工作树清单 | `worktree-leftovers.json`（坏了会另存成 `worktree-leftovers.broken-<时间>.json` 再重建；这个文件还在时，程序不会说“没有残留”。程序不会自动删它：你看过以后自己删掉或移走，再启动一次程序才恢复正常）；旁边的 `worktree-leftovers.lock`、`worktree-leftovers.<编号>.lock` 是写清单和删除时用的锁，不用备份 |
| 本地文件夹项目的内部副本和写回备份 | `local/<项目编号>/`：`mirror/` 是副本，`journal/` 是没写完的那次写回，`history/` 是撤销要用的备份，`replaced/` 是选择覆盖时被换下的你的版本，`set-aside/` 是更新副本前从里面挪出来的、别处可能没有的文件（要留的从这里拿走，不要的可以自己删） |
| 本地文件夹项目的锁 | `local-locks/`（空文件，不用备份） |

macOS 和 Linux 上，内核每次启动会把数据目录及 `logs`、`uploads`、`mcp` 里的文件设为仅本人可读写（目录 0700、文件 0600）。Windows 上不设置权限位，依靠用户目录本身的权限。完整说明见 [`process.md` 的数据目录一节](./kernel-contract/process.md#data-directory)。

## 备份与恢复

- **先完全退出应用。** 桌面版退出时会关闭内核；用 `pnpm dev` 运行的，在终端里停掉。数据库开着时复制，可能复制到不完整的状态。
- **整份复制 `.agenthub` 文件夹。** `history.db-wal`、`history.db-shm` 必须和 `history.db` 一起复制、一起恢复；不要把不同时间的数据库和 WAL/SHM 混在一起。
- **`secret.key` 决定已存的 API Key 能否解开。** 它和数据库一起恢复，Key 就还能用；只恢复数据库、不带它，已存的 Key 会显示为未填写，需要重新输入（不会报错退出）。如果你要把备份交给别人或放到云盘，把 `secret.key` 分开保管。详见 [`SECRETS.md`](./SECRETS.md)。
- **工作树和项目分开备份。** `worktrees/` 里是执行成员的 Git 工作树，它们和你的项目仓库互相登记。你的项目、未提交的改动请在项目里自己备份。启动时不删任何工作树：没有对话再用的，只记进 `worktree-leftovers.json`（路径、属于哪个对话和任务、为什么算残留、什么时候发现的），文件夹原地不动；`logs/kernel.log` 里有一行说明有几个（搜 `WORKTREE`）；清单写不进去或者没查全的那次，日志逐个写出路径和原因。你删除对话时才删它的工作树：先在清单里记“正在删”，写不进去就不删；程序中途停了，下次启动会分清：记了还没动的写回 `left`，删到一半的写 `half`，都不会自动接着删。文件夹删了、但项目仓库里的登记还在或可能还在（例如项目盘没接，或者数据目录搬过家），清单的 `note` 会写明，接上以后可以再删一次。删对话时没删掉的，日志里每个文件夹有一行说明原因。分支 `agentoffice/<任务ID>` 始终留在项目仓库里。
- **删除对话。** 点删除后 5 秒才真的删，之前撤销什么都不会少，之后不能撤销。成员的工作树里有别处没有的成果、或者有看不清的地方时，先列清楚再问你；你同意后删掉工作树，同意之后又变了的那个不删。没能看全的文件夹（比如东西太多或者电脑正忙，30 秒里没看完，或者在隔离清单里）也会问，框里写明“没能看全”；它不删，留在原处并记进 `worktree-leftovers.json`。放成员文件夹的地方整个看不了时，对话不删，告诉你是哪里、为什么。动手之前先问遍每个文件夹能不能删：有程序正在用、又变了、没给你看过，就什么都不删，也不会因此进隔离清单或残留清单，处理好以后再删会从头问。要留下的文件夹先记进残留清单，记不进去就什么都不删，对话也不删。然后一个一个删，最后一刻才发现有一个删不掉的，对话也不删，并告诉你是哪个、为什么、另外几个已经删了。同一段对话同时只有一次删除在做；没做完时界面写“正在删除”，不再问你删不删。问你的框出来满 1 秒后按钮才起作用，免得上一个框的双击点到它。分支始终留着，删掉以后会告诉你是哪几个。文件夹留下了，或者文件夹删了但项目仓库里的登记还在，删完会列出是哪个、为什么、残留清单在哪里；没收到回话时，界面会再问，问到已经删掉就照清单补说，清单这次没查完或读不了，会说“没能确认”。还有成员在干活，或者这一轮还在验收、合入时不能删：等这一轮结束，或者点「全部停止」（他手上还没交付的改动会一起丢掉）。
- **本地文件夹项目**：你的文件夹在原来的地方，不在 `.agenthub` 里，要自己备份。`local/<项目编号>/` 是程序另存的一份，默认不含依赖目录、疑似含密码的文件和大文件，**不能当作你的文件夹的备份**。它里面有还没写回的成果，以及撤销写回要用的备份（每个项目最近 20 次、最多 30 天，过期的在下一次成功写回时删除）。
- **丢了或删了 `.agenthub`，对本地文件夹意味着什么**：已经写回的内容还在你的文件夹里；没写回的成果、撤销的机会，以及没写完的写回要用来恢复的备份，都会一起丢失。如果上次写回停在半路，先重新打开应用等它收拾完，再做备份、重置或搬动文件夹。
- **没有项目在用的内部副本**：换回旧的 `history.db` 或者丢了它，`local/` 里会剩下没有项目在用的副本。程序不会自己删它们，放多久都在；在设置的「关于与更新」里能看到每一份在哪、多大、从什么时候起没有项目、里面查到了什么，删除要你看过之后再确认。名字带 `.deleting` 的是删到一半停下的，或者只是改了名、还没开始删的。启动时两种都不动：不接着删，也不改名，哪怕你上次确认过。设置里会写明是哪一种、现在叫什么、在哪；要删就再点一次删除，看过剩下的内容再确认。它是某个项目的那一份时不列在这里，由项目来说：只改了名的，在项目里点「重新读取文件夹」或者移除项目，会先改回原名，在那之前这个项目不能规划和派工；删到一半的，再移除一次项目，同样先看过再确认。里面有读不了的文件或文件夹时不会删，会说明是哪一处。查的时候可以取消，开始删以后就不能中断了。连着这一份的成员工作目录（临时文件夹里的 `agentoffice-run-…`）程序不会删，留在原处，每次启动在日志里记一行；Git 项目的仓库找不到时（比如盘没接上），它的候选目录也一样留着，只记日志。`local/leftovers.json` 是这些事的记录，不要手改。
- **恢复**：退出应用，把当前的 `.agenthub` 改名留存，再把备份放回原位。

## 升级、自动备份与回退

- 启动时，内核读取数据库的结构版本（`PRAGMA user_version`），按顺序补上缺少的迁移步骤。一次升级的所有步骤是一个事务：任何一步失败，或者中途被强行结束，数据库都整个退回升级前的样子，内核停止启动，旧版程序仍然能打开它。当前结构版本是 12（版本 7 为小世界，版本 8 为本地文件夹项目登记表，版本 9 重建小世界账本与装备表并新增布局、里程碑和隔离表，版本 10 新增组织架构四张表，版本 11 新增本地文件夹项目的两张表，版本 12 新增定时任务的两张表，并给消息表加上“由哪个定时任务发出”等两列）。
- **每次升级已有数据库前自动备份**：Rust 内核在把已有数据库从旧版本 `N` 升级之前，会用 `VACUUM INTO` 生成并校验 `history.db.schema-v<N>.bak`（全新数据库不生成备份），并在启动时封存其中残留的明文 API Key（[`process.md`](./kernel-contract/process.md#sqlite-database)）。即便如此，仍建议每次升级前按上一节自己做一份完整备份。
- **同一个版本可能有几份备份**：升级没成、你用旧版又写了东西、以后再升级时，内核不会拿旧备份充数，而是另存一份 `history.db.schema-v<N>.2.bak`、`history.db.schema-v<N>.3.bak`……**数字最大的那份，就是最近一次从版本 `N` 升级前那一刻的数据库**（没有数字的是第 1 份）；只有内容逐字节相同时才沿用上一份。已有的备份不会被别的内容盖掉（只会封存其中的明文 API Key）。备份做不成，就不升级，并说明原因。
- **备份不会自动删除**，每份大约和数据库一样大。确认升级后的数据没有问题、也不再需要回退时，可以自己删；拿不准就留着数字最大的那份。
- **数据库很大时**：升级要先做一份备份，期间别的内核（例如某个 CLI 的 MCP 服务）最多等 5 秒。大约从 700 MB–1 GB 起（在一台固态硬盘的电脑上量的，慢盘会更小），它们可能等满后退出，并说“历史数据库正被另一个程序占用”。数据不受影响，等升级完再打开即可。
- 数据目录里可能有旧版程序首次升级到 1.7.0 及以后版本时生成的一次性快照 `history.db.pre-1.7.0.bak`。它早于 API Key 加密，里面的 Key 可能是明文。现在的内核不生成它，也不改它的内容；macOS 和 Linux 上启动时只把它的权限收紧为仅本人可读写（0600）。不再需要时可以自己删除。
- **回退到旧版**：退出应用，留存当前的 `.agenthub`，再恢复升级前做的完整备份，装回旧版应用。
- **什么时候不能直接回退**：Rust 内核会拒绝打开比自己支持的版本（当前为 12）更新的数据库，不修改原文件也不生成 `-wal`/`-shm` 就退出（报错原文：`数据库版本 <found> 高于本内核支持的版本 12，请使用更新的内核；数据库未被改动`）。上游 v2.0.0 及更早的程序不做这项检查：它会直接打开新版数据库，也不执行本 fork 的同意规则，所以不要用它打开升级过的数据库。回退到旧版时请先退出应用，恢复对应的 `history.db.schema-v<N>.bak`（有几份时取数字最大的那份；先把原来的 `history.db`、`history.db-wal`、`history.db-shm` 一起移走，再把备份复制为 `history.db`，配同期的 `uploads`）或升级前做的完整备份（若回退到 1.7.0 以前的版本，可用旧版留下的 `history.db.pre-1.7.0.bak`）。

## 日志怎么看，哪些会打码

- 内核写 `logs/kernel.log`（JSON 行），超过 5 MiB 时按 `kernel.1.log` … `kernel.4.log` 轮换，最老的丢弃（旧版程序可能留下 `kernel.prev.log`）。桌面外壳写 `desktop-main.log` 和 `desktop-kernel.log`（后者包含内核的标准输出和错误输出），同样 5 MB 轮换。
- 菜单「视图 → 打开运行日志目录」可以直接打开这个文件夹。已连接的界面也能通过 `GET /api/logs/recent` 读取 `kernel.log` 的最后几行（最多 1000 行）。
- **内核日志每一行写盘前都会打码**：会隐去会话令牌、`Bearer`、`afsec:`、WebSocket 子协议令牌和常见 Key 形态；但工作目录路径、命令名、CLI 输出原文和错误原文不做打码，桌面外壳日志（`desktop-main.log`、`desktop-kernel.log`）也不做打码；如果你在 Shell 里导出了密钥，CLI 自己的输出也可能带出来。分享前请逐行检查。

## 内核意外退出时会发生什么

这部分写的是桌面版（`packages/desktop`）。

- 内核就绪后如果意外退出，桌面外壳会自动重启它：等 1 秒、3 秒、10 秒，**5 分钟内最多 3 次**。期间窗口里会提示“后台服务意外停止，正在自动重新启动……”。
- 重启成功后窗口重新加载并连上新内核（新令牌，端口尽量沿用原来的）。停止时正在执行的任务已经中断，**不会自动重跑**，可在会话里的“上次执行中断”卡片里核对；之前已自动保存的输入还在，之后输入的内容可能没保存。
- 3 次都失败后停止自动重启，弹出“后台服务多次意外停止”，可以选“重试”“打开日志目录”“退出 AgentFlagship”或“稍后”。
- **限制**：只有已经就绪过的内核退出才会触发自动重启；启动阶段就失败的，会弹出“AgentFlagship 启动失败”并退出应用。桌面端关闭内核时先关闭其 stdin（`--exit-when-stdin-closes`），让内核自行走完关闭收尾，最多等 10 秒；POSIX 上第 8 秒补发一次 `SIGTERM`，到 10 秒仍未退出才强杀；Windows 上不发信号，若 10 秒内未自行退出才调用 `kill()`（TerminateProcess）强制结束（强制结束时数据库依靠 SQLite 的 WAL 恢复）。重启策略本身有测试（`packages/desktop/test/kernel-restart.test.mjs`），和 Electron 窗口的接线没有自动化测试。
- 浏览器开发模式（`pnpm dev`）没有自动重启。

## 常见报错

| 看到的文字 | 出处 | 原因与处理 |
| --- | --- | --- |
| `AgentFlagship 启动失败`，下方 `无法启动本地调度内核：` 加详情 | 桌面外壳启动内核失败 | 看详情：打包态 `找不到 AgentFlagship 后台程序（…）` 说明安装不完整或被杀毒软件隔离，重新安装或在杀毒软件里恢复；开发态 `未找到 Rust 内核二进制: …` 说明需先运行 `cargo build --release -p agentflagship-kernel`；`AF_KERNEL_BIN 指向的 Rust 内核不存在: …` 说明环境变量路径无效；`启动 AgentFlagship 调度内核超时（端口 N）` 说明 30 秒内没就绪，查看 `desktop-kernel.log`；`Kernel 进程意外退出 (code=…, signal=…)` 说明内核刚启动就退出，查看 `kernel.log`；`内核子进程启动失败（…）` 说明系统没能启动内核进程，查看 `desktop-kernel.log` |
| `后台服务多次意外停止` | 自动重启用完 3 次 | 先点“打开日志目录”看 `kernel.log` 里的 `FATAL` 行，再选“重试” |
| `内核启动失败`（在 `kernel.log` 或终端里），后面是系统给出的错误 | 内核启动时出错 | 用 `pnpm dev` 时内核固定用 3001 端口（可用 `PORT` 改），端口被占用时会在这里失败；桌面版会自动找空闲端口 |
| `内核只允许本机回环监听` | 环境变量 `HOST` 或 `AGENT_OFFICE_HOST` 不是 `127.0.0.1` 或 `localhost` | 去掉这个变量 |
| `升级前备份失败，已停止启动，请检查磁盘和权限: …` | 生成或校验 `history.db.schema-v<N>.bak` 失败 | 检查磁盘空间和权限；不要随意删除已有的有效快照 |
| `迁移到版本 N 失败: …` | 升级的某一步做不下去，原因在后面；整个升级已经退回，数据没有被改动 | 再启动通常还会停在同一处。先用原来的旧版程序，数据都在；把 `kernel.log` 里的这一行发给开发者 |
| `升级没有开始，已停止启动：… 不是有效的备份文件，…` | 有别的文件占着 `history.db.schema-v<N>.bak`（或带数字的那种）这个名字；数据没有被改动 | 把这个文件移到别处，再启动 |
| `历史数据库正被另一个程序占用（通常是另一个 AgentFlagship 内核正在准备数据），…` | 另一个内核（例如某个 CLI 的 MCP 服务）正在升级数据库，等了 5 秒还没完；磁盘和权限没有问题 | 稍等片刻再打开。一直这样的话，关掉正在用 `history.db` 的其他程序 |
| `历史数据库的文件正被别的程序打开着，…` | 只在 Windows 上：杀毒、备份或同步软件占着 `history.db` 或它的 `-wal`、`-shm`；也可能是上一个内核刚被强行结束，等了 5 秒还没退干净 | 稍后再试；经常这样的话，把数据目录加进那个软件的排除名单 |
| `无法读写历史数据库，已停止启动，请检查磁盘和权限: …` | 磁盘满了、没有权限，或读写出错 | 按后面的系统错误处理 |
| `历史数据库已损坏，或者不是数据库文件，…` | `history.db` 的内容读不通 | 先把整个 `.agenthub` 复制一份留存，再按上文“备份与恢复”恢复 |
| `[CLI 未安装] 本机未检测到 …` | 派给的 CLI 没扫描到 | 在「设置 → 本地工具」安装或重新扫描；macOS 和 Linux 的桌面版用登录 Shell 的 `PATH` 找程序 |
| `候选已保留；下面这些工作区命令第一次出现或内容有变化，需要你确认后才会执行。…` | 项目的检查命令第一次出现或内容变了 | 在「设置 → 模型调度」核对命令原文，确认或拒绝 |
| `单个文件不能超过 25MB` / `一次最多上传 10 个文件` / `本次上传的文件合计不能超过 50MB` | 上传超出限制 | 缩小或分批上传 |
| `密钥文件长度异常，已保存的 API Key 暂不可用: …` / `无法读取密钥文件，已保存的 API Key 暂不可用: …`（日志） | `secret.key` 损坏或读不到 | 已存的 Key 需要重新输入。下次需要加密时，读不出的密钥文件会被改名为 `secret.key.unusable-<时间戳>` 保留，再生成新密钥 |
| `本地服务连接失败，请重新启动 AgentFlagship。` / `请从本机打开 AgentFlagship` | 界面没能取得连接，或不是从本机地址打开 | 重启应用；不要用别的地址或在框架里打开界面 |
| `无法连接，请检查本地服务与开发凭据。` | 浏览器开发模式里凭据不对 | 内核每次重启都会换凭据：重新打开终端提示的凭据文件，刷新页面后再粘贴 |

数据库比程序新时，Rust 内核会直接报错并退出：`数据库版本 <found> 高于本内核支持的版本 12，请使用更新的内核；数据库未被改动`。请升级到更新版本，或退出应用后恢复对应的 `history.db.schema-v<N>.bak`（有几份时取数字最大的）或升级前完整备份（见上文“什么时候不能直接回退”）。

## 怎么更新

应用不会自动检查或下载更新，也没有“检查更新”按钮，不会为此联网。设置里「关于与更新」只显示当前版本号和一句说明。本 fork 目前不发布安装包，要更新请拉取源码重新构建；更新前先按上文“备份与恢复”做一份备份。上游 v2.0.0 的安装包**不含本 fork 的修复**，不要用它来“升级”。

## 安全地重置

1. 完全退出应用。
2. 把 `.agenthub` 改名（例如加上日期），不要直接删除，以便需要时找回。
3. 重新打开应用，会生成新的空数据目录。之前存的 API Key、会话和授权都不会带过来；本地文件夹项目要重新导入，之前没写回的成果和撤销记录只在改名留存的那份里。
4. 项目仓库里可能还登记着旧的工作树。在项目里运行 `git worktree list` 查看，确认不需要后再自己清理。

## 报告问题时不要泄露什么

- 安全问题按 [`SECURITY.md`](../SECURITY.md) 私下报告，不要开公开 Issue。
- 不要附：API Key、`secret.key`、`history.db` 及其 WAL/SHM、`.pre-1.7.0.bak`、未处理的日志、开发凭据文件、项目源码。
- 日志只截相关的几行，把用户名、项目路径、命令参数和 CLI 输出里的私人内容替换掉。
- 能用 [示例项目](../examples/last-seat/README.md) 复现的，用示例项目描述。
- 写明系统、架构、应用版本或提交号、是从源码运行还是安装包。

## English

Data lives in `<home>/.agenthub` on every OS (`history.db` with its `-wal`/`-shm`, `secret.key`, `logs/`, `uploads/`, `skills/`, `mcp/`, `worktrees/`, `local/`). `local/<id>/` holds the internal copy of a local folder project, results not written back yet, and what an undo of a write-back needs (the last 20 per project, up to 30 days); it is not a backup of your folder, which stays where it is and is yours to back up. Losing the data folder loses unwritten results and undos, not what is in your folder already. Let the app finish an interrupted write-back before you back up, reset or move the folder. Quit the app before backing up, copy the whole folder, and keep WAL/SHM with the database; `secret.key` is needed to open saved API keys. Migrations run on start, all steps of one upgrade in one transaction, so a failed or killed upgrade leaves the database as it was (current schema version: 12); before upgrading an existing database from version `N`, the Rust kernel creates and verifies `history.db.schema-v<N>.bak` (if a backup of that version with other content is there already, `history.db.schema-v<N>.2.bak` and so on: the highest number is the database just before the last upgrade; the kernel never deletes one; fresh databases get no backup; a `history.db.pre-1.7.0.bak` comes from an older release and is never created or rewritten, only its file mode is tightened to 0600 on macOS and Linux), though you should still back up yourself before every upgrade. The Rust kernel refuses to open a database newer than itself without modifying it; to roll back, move `history.db` and its `-wal`/`-shm` away and restore the matching `history.db.schema-v<N>.bak` (the highest number if there are several) or a full pre-upgrade backup. Kernel logs rotate at 5 MiB across `kernel.1.log` … `kernel.4.log` and redact tokens and keys on every line (paths, commands, raw errors and desktop shell logs are not redacted). On shutdown, the desktop shell closes kernel stdin and waits up to 10 s (sending `SIGTERM` at 8 s on POSIX; no signal on Windows before `kill()` / TerminateProcess at 10 s). The desktop shell restarts a kernel that exits after becoming ready (1 s, 3 s, 10 s; at most three times in five minutes), then asks the user; interrupted tasks are not re-run. The app never checks for or downloads updates; to update, pull the source and rebuild. To reset, quit and rename `.agenthub` rather than deleting it. When reporting a problem, never attach keys, the database, raw logs or project code; report security issues privately as described in `SECURITY.md`.
