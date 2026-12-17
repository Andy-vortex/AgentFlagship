# 更新日志（CHANGELOG）

### 版本路线 · Roadmap

| 阶段 | 解决的问题 |
| --- | --- |
| v1.0–v1.5 | 从本地派工到隔离工作树、交付证据、断点接力和逐条验收 |
| v1.6.x | 本机连接、双平台 CI、可校验发布、模块拆分、MIT 和可复跑自测 |
| v1.7.0–v1.9.0 | 多项目驻留、团队模板、Skill 与 MCP 项目授权 |
| v2.0.0 | 工位联动真实待办，最后一次开源发布；此后仅在本地自用 |

## 未发布（fork）

维护 fork `Andy-vortex/AgentFlagship` 在上游 v2.0.0（提交 `eb275b6`）之后的改动，尚未打包发布。仓库里没有 v2.0.0 标签，这里按 `eb275b6` 之后的提交整理。

### 安全修复

- 服务商 API Key 改为加密保存，主密钥单独存放；数据目录和其中的数据库、日志、附件、密钥文件在 macOS 和 Linux 上改为仅本人可读写。详见 [本机密钥存储](./docs/SECRETS.md)。
- 连接测试只把已保存的 Key 发回它原来保存的地址，且只接受 https 或本机 http。
- 读取其他 AI 工具的本机配置前，需要在设置里按来源逐个同意；撤回同意后立即停止读取并丢掉缓存。数据库结构升级到版本 6，新增两张同意表，升级后一律从“未同意”开始。
- 项目里的检查命令和初始化命令按内容征得同意后才运行，内容一变就重新询问；排队、恢复和经 MCP 派发的任务走同一道关。
- CLI 一键安装不再运行下载的脚本或 sudo；只运行普通包管理器安装，并且要先确认。
- 模型输出里的 HTML/SVG 预览改为点击后才运行，运行在不能联网的沙箱里；界面加上内容安全策略。
- 代码索引和文件读取路由只接受内核已知的工作区，并按真实路径检查，不能经符号链接读到工作区外。
- 聊天附件改为流式写盘，并限制单个文件、文件数和总大小。
- 执行成员的环境里去掉内核自己的启动和控制变量；超时或终止时在 macOS 和 Linux 上结束整个进程组，等真实退出后再结算；超时单独记录；取不到退出状态时不再算成功。
- Electron 从 35 升级到 45，打包工具链和若干依赖升级到有修复的版本，移除不再使用的 3D 依赖。

### 可靠性

- 内核遇到未处理的错误时，记录（隐去令牌）、有限时间内关闭并以退出码 1 退出，不再带着损坏的状态继续运行。
- 桌面版在内核意外退出后自动重启：5 分钟内最多 3 次，窗口里显示状态；仍失败时交给用户选择重试、查看日志或退出。
- 普通失败不再让内核退出：WebSocket 握手中途断开、附件临时文件写入失败、向已关闭输入的子进程发送键入内容。
- 安装 CLI 超时后，状态能正确结束，不再一直显示“安装中”。
- 保存调度策略失败时如实报错，不再显示成已保存。
- 修复代码工作树标签页反复重新渲染的问题。
- 内核新增 `--ready-file` 启动参数；`/api/health` 返回协议版本。

### 测试与工具

- 内核接口写成契约（`docs/kernel-contract/`：HTTP 路由、WebSocket 事件、进程行为），从代码生成并由测试检查是否过期。
- 新增 `packages/kernel-conformance`：只从外部检查内核的测试，覆盖全部 85 个 HTTP 操作、16 种事件和 11 个 MCP 工具，以及完整的派工流程；另有可选的基准测试。
- Lint 扩大到整个仓库，启用推荐规则、React Hooks 和无障碍规则，界面现有告警设上限，只能减少。
- CI 增加 Windows；新增依赖漏洞审计（带到期日的白名单）、密钥扫描、CodeQL 和 Dependabot。
- 测试在 Windows 上用目录联接代替符号链接。

### 文档

- 新增 [威胁模型](./docs/THREAT-MODEL.md)、[接口导读](./docs/INTERFACE.md)、[运行手册](./docs/OPERATIONS.md)、[第三方内容说明](./THIRD-PARTY-NOTICES.md)、[维护说明](./MAINTAINERS.md)、[CI 检查说明](./docs/CI-GATES.md)。
- 按代码更新 SPEC、架构说明、安全报告和贡献指南；README 顶部说明本 fork 与上游的关系。

## [2.0.0] - 2026-12-17

[最终开源版](./docs/releases/v2.0.0.md) · [自测范围与逐次数据](./docs/selftest/v2.0.0.md)

- 3D 工位按会话、线程及批次展示状态。点名牌或待处理栏打开原审批卡、失败终端或交付回执；断线后不可操作。已回传不等于已合入。
- 在办公室打开期间，若目标分支被其他提交推进，点工位查看回执时重新核对，不沿用旧的待合入状态。复核区分有效返工与已达标项目，用量单列返工和估算。
- 内核从隔离工作树回读本次交付，检查目标、常见文本非空、JS/TS 和严格 JSON 语法，并与 Git 对象核对。新任务最多尝试 6 次（含首次）；真实进程中断不自动重启，原有断点确认边界不变。
- 文件检查未通过时直接反馈诊断；已授权的测试失败能唯一定位到责任任务时，重派该任务及依赖者，重验新 SHA。复核提供结构化测试统计及截断状态，未识别不填零，不转发命令输出及成员原文。
- 新增工位状态回归和真实浏览器导航检查。多项目压力用同一个调度器处理 8 个同名 Git 项目，核对发布内容与重启状态。数据库保持 schema 5。
- 同步中英文说明。正式发布后 GitHub 停止更新，历史版本和 MIT 授权继续保留。

## [1.9.0] - 2026-12-17

[Skill / MCP 项目权限](./docs/releases/v1.9.0.md) · [授权、用量和迁移说明](./docs/plugins.md)

按项目管理规范文件与 11 个内置 MCP 工具，默认关闭。变更规范内容或前置范围后重新确认；显式点名也遵守禁用状态。项目总览按调用次数、耗时和返回字节统计插件用量，插件面板保留最近 100 条回执。旧版调用方需为工具提供会话 ID。

## [1.8.0] - 2026-12-17

[团队模板](./docs/releases/v1.8.0.md) · [模板使用、格式与回退](./docs/teams.md)

方案卡可套用三种模板，编辑成员、角色、路由与验收底线，按项目同角色记录展示首次回传率。支持严格 JSON 导入导出；批准时再次校验成员与规则，在运行快照保留实际选择，不授权额外检查、不移除既有检查。

## [1.7.0] - 2026-12-17

[多项目并行工作台](./docs/releases/v1.7.0.md) · [数据备份与回退](./docs/workbench.md)

按工作目录驻留多个项目。收起标签不停止任务；按项目聚合待确认、待合入和调用记录。切换或重启后恢复已保存草稿和附件；停止当前会话不再清空全局成员状态。历史表仍为 schema 5。

## [1.6.6] - 2026-12-17

[可接续交付自测](./docs/releases/v1.6.6.md) · [逐次证据](./docs/selftest/v1.6.6.md)

加入 30 次接续演练、20 项独立离线判定及宿主回归、3 场压力题。将漏跑与重复执行列为失败；不改数据库、权限和默认路由。

## [1.6.5] - 2026-12-17

[从最后一个预约名额，看懂一次交付](./docs/releases/v1.6.5.md)

通过真实程序的界面截图和 30 秒派工动图说明方案确认、隔离验收和断点接力。补齐中英文安装说明、安全报告路径、贡献指南和 Issue / PR 模板。发布检查同时校对两种语言的下载地址。

## [1.6.4] - 2026-12-16

[拆分调度、存储与会话展示](./docs/releases/v1.6.4.md)

保持现有派工、审批和恢复入口不变，按职责拆分三个大文件。新增指令与附件审批、嵌套回滚和派工卡折叠特征测试，并限制拆分范围内的单文件不超过 1500 行。

## [1.6.3] - 2026-12-16

[从工作树到可核验的安装包](./docs/releases/v1.6.3.md)

根包和四个核心包、README 下载地址、版本说明与实际 DMG 使用同一版本。发布前核对提交和双平台 CI，发布后重新下载比对 SHA-256。

## [1.6.2] - 2026-12-16

[固定构建环境与自动检查](./docs/releases/v1.6.2.md)

锁定 pnpm 12.16.1，CI 使用 Node.js 24.18.0。为四个核心包添加带类型信息的 ESLint，清理存量未使用的变量和未显式处理的异步调用。推送分支及提交 PR 时，在 Linux 和 macOS 上依次安装锁定依赖、检查原生组件、lint、类型检查、自动化回归、构建；macOS 另验临时镜像和数据库升级。

项目自有代码改用 [MIT 许可证](./LICENSE)；桌面包附带许可全文，第三方商标和素材仍归各自权利人。

## [1.6.1] - 2026-12-16

[本地服务会话认证](./docs/releases/v1.6.1.md)

内核只在本机回环地址监听，每次启动生成独立的随机凭据。API（含健康检查、上传和产物预览）需要 Bearer；实时连接同时核对来源与本次会话。跨域和 Host 按本机名称与端口精确匹配。未认证不会启动派工。

## [1.6.0] - 2026-12-16（稳定构建）

[独立复核与逐条验收说明](./docs/releases/v1.6.0.md)

- 用实际执行历史判定主控是否独立。主控参与过执行，不再调用复核模型自评通过；未自动切换服务商。
- 按任务逐条核对差异、检查与责任映射。新验收记录绑定候选 SHA；原先可跨条目拼凑的引用不再放行。
- 交付回执增加缺口筛选、实际交付路径、下游定位与脱敏摘要。精准返工指令带入对应标准；没有差异依据时不自动返工。
- 项目实绩区分随批通过、直接返工、依赖重验与可核算费用。旧版批次不补造新数据，不改变数据库版本。
- 直接从 1.5.1 升级的用户同时获得 1.5.2 的 CLI 断点接力。

## [1.5.2] - 2026-12-16（稳定构建）

[CLI 异常退出与断点接力](./docs/releases/v1.5.2.md)

- 已审批批次中的工作成员明确异常退出后，保留独立工作树和候选，不再直接消耗下一次重试。允许无已交付项的首任务从原基线恢复。
- 聊天和链路视图列出退出码、接手人、受影响任务和剩余次数。支持原成员重试或明确改派；改派不等于继续执行，续做不等于合入。
- 续做核对原审批、Git 现场、前置提交、成员和费用档；重新排队后再次中断不额外记账。换人不重置每项最多三次的上限。
- 增加受控进程退出、真实 Git 工作树、React 确认界面及 Chrome 操作回归。没有新增数据库表或依赖。

## [1.5.1] - 2026-12-16（稳定构建）

[长会话分页与重连说明](./docs/releases/v1.5.1.md)

- 桌面端启动、切换会话及历史翻页按需从 SQLite 读取，保留跨页待确认方案。原有全量协议继续兼容。
- WebSocket 重连按当前页核对消息版本、顺序与删除，未变动的消息不再重发正文。翻页保留生成中的消息。
- 交付看板可单独取回本会话的原始指令，无需加载整段历史。

## [1.5.0] - 2026-12-16（稳定构建）

[长会话、更新检查和验证范围](./docs/releases/v1.5.0.md)

- 对话按 100 条分页，旧页按消息定位；待确认方案及正在生成的内容跨页保留，回到最新即可查看断线期间的补充消息。
- 根据桌面端上报的系统和架构选择 DMG，不把预发布版当成正式更新，也不推荐降级。
- 测试和桌面打包前核对五处版本号、首页、变更日志与版本说明；打包写入对应构建通道。

## [1.5.0-rc.1] - 2026-12-16（发布候选版）

[重连修复、性能实测与复验方法](./docs/releases/v1.5.0-rc.1.md)

- 修复断线后只刷新交付回执、消息时间轴未同步的问题；重连快照仅回应请求窗口。
- 设置、监视栏、2D 和 3D 模块按需加载，移除阻塞首屏的外部字体请求。
- 新增断线补齐、保留草稿、重复订阅、按需加载与候选版版本顺序检查。

## [1.5.0-beta.4] - 2026-12-16（Beta 预览）

[按项目实绩选人：推荐门槛、确认流程与执行追踪](./docs/releases/v1.5.0-beta.4.md)

- 派工前按角色和可用成员给出建议及依据；样本不足、领先不明显时不推荐。
- 采纳、改选与不采纳随审批原子保存。明确人选即锁定，不要求先换人；审批时重新验证，防止使用过期选择。
- 项目实绩新增选择与执行人核对、项目经验保存；派工卡复用同工作区经验。无需数据库迁移，不自动改派。

## [1.5.0-beta.3] - 2026-12-16（Beta 预览）

[项目实绩：成员画像、同类任务比较与统计边界](./docs/releases/v1.5.0-beta.3.md)

- 读取同工作区留存的交付快照，按实际执行人和任务角色记录回传、重试与执行时长，续做不重复计数。
- 对照相同角色组合下的单人和多人批次，区分验收通过与已合入，说明未纳入记录和小样本限制。
- 支持只读刷新与脱敏摘要导出；不迁移数据库，不改变 Beta 2 试验协议或默认派工。

## [1.5.0-beta.2] - 2026-12-16（Beta 预览）

[离线评测工作台：操作、兼容与恢复](./docs/releases/v1.5.0-beta.2.md)

- 设置中新增评测工作台，支持三组预算模板、本机导入、逐题对照、异常行定位和脱敏汇总。
- 桌面与 CLI 共用同一套分析规则；修复字符串误判为批准、试跑证据不足仍提示下一条、部分计量缺失掩盖已知超支的问题。
- Beta 1 原版记录只读，不迁移数据库；不启动付费任务，不自动改变派工。

## [1.5.0-beta.1] - 2026-12-16（Beta 预览）

[从 v1.3.0 升级：版本说明、并发实测与使用边界](./docs/releases/v1.5.0-beta.1.md)

- AF-19：交接单增加逻辑尝试明细、计量来源与日期单价，未知费用保持未知。
- AF-20～21：冻结 20 道离线合约及宿主用例；新增单/双成员建议与首次派工试算，不改变实际调度。
- AF-22～24：提供 15 次试跑与 180 次正式试验空表、轮换顺序、停止条件与离线汇总。真实对照待用户批准，不开启默认推荐路由。
- 增加真实工作树与确定性子进程的调度测试，覆盖并发上限、同文件顺序与部分失败。修复正式版与同版本 beta 的升级顺序。没有新增数据库迁移。

## [1.4.0] - 2026-12-16（候选版，随 v1.5.0 Beta 1 一并纳入）

- AF-11～13：可信验收清单、CLI 角色矩阵、点名不匹配时等待用户选择；独立副本准备受限 npm 依赖并仅重验原 SHA。
- AF-14～15：差异清单、64 KiB 边界和与候选绑定的只读分块摘要。摘要只证明字节覆盖情况，不是模型验收。
- AF-16～17：失败标准关联到任务、后继和两个视图。新候选必须重新检查和复核，不能复用旧通过记录。
- AF-18：新增可重置的「最后一席」合成项目、HTTP 并发断言和浏览器重放脚本。未新增数据库迁移。

<a id="delivery-130"></a>
## [1.3.0] - 2026-12-16（候选版，未正式发布）

### 交付与恢复

- **分开看执行、验收和合入。** 聊天、历史待办和 2D 拓扑读取同一份交付记录。即便原目录有草稿，已通过验收的成员也不会因为尚未合入而被标为失败。
- **只核对，不重复执行。** 手工快进后可核对目标仓库、分支、完整提交与审批证据。重启时先查实际目标，已完成的合入只补记一次。下一阶段仍需确认。若目标发生变化，保留现场并要求重新核验。
- **从「等我处理」定位具体批次。** 可导出不含提示词、工作区绝对路径和完整日志的 JSON 接班单。将无效的单线程重试改为把指令带回输入框，保留草稿且不自动发送。
- **区分验收受阻与代码错误。** 对未授权检查、隔离环境缺少已声明依赖、差异不完整和检查失败分别提示。不会自动安装依赖，也不会把未覆盖的变更判为通过。
- **修复空环境显示。** 区分内核连接与可用成员数，避免出现「运行 1/0」。

### 可复查的验证范围

代码基线为 `v1.2.0`（`93aea67`），候选代码为 `fa579cd`。以下为 macOS Apple Silicon 本地结果，后续说明提交仅修改文档。

| 验证 | 结果 | 边界 |
| :--- | :--- | :--- |
| 类型检查、构建 | 通过 | Node.js 24.18.0，pnpm 12.16.1 |
| 自动化测试 | 204 通过，0 失败，2 跳过 | 含独立镜像测试；另有 18 项应用外壳断言 |
| 中断重放 | 3 个中断点，各 10 次 | 临时 Git 仓库和 SQLite 实跑；模拟中断点、成员执行和复核响应，未新增模型调用 |
| 浏览器 | 6 个场景 × 2 种宽度通过 | 合成历史数据，1280 / 1440 像素 |
| 本地桌面应用 | 隔离启动 4 次通过 | 检查首次启动、草稿保留和连续重启后的待确认卡；非完整原生 UI 人工验收 |

真实 Claude CLI 规划和 Codex 执行配合 Claude 复核的两项测试未运行。上述结果不代表真实模型成功率，也不代表已验证 Windows、Linux 或 Intel Mac。

**复测：** 安装锁定依赖后运行 `pnpm typecheck`、`pnpm test`、`pnpm build`。macOS 镜像测试为 `pnpm --filter @agent-office/desktop test:mac-image`。有 Python Playwright 和 Chrome 时，可运行 `python3 scripts/verify-delivery-browser.py ./test-results/delivery`。不要使用生产项目或真实会话作为测试夹具。

### 升级与回退

数据库由 schema 4 升级到 5，新增交付事件和后续阶段去重记录。首次启动前请退出旧应用，完整备份本机 `~/.agenthub` 数据目录。降级前先另存试用期间的数据，再恢复旧版应用与升级前的整套备份，不要混用不同时间的数据库、WAL 和 SHM 文件。安装包仅在本地完成临时签名验证，未做 Apple 公证。

## [1.2.0] - 2026-12-14（本地构建）

- 增加分阶段计划、耗时诊断、原子审批和指定成员等待。2D 视图显示运行实例、去重成员、实际交接和验收事件。
- 增加按工作区授权的 Claude Code 复核。CLI 可能将候选差异发往配置的模型服务并产生费用。自动检查、主控验收和合入分别报告。

## [1.1.1] - 2026-12-14

- Claude 规划保留用户登录和默认网关配置，继续禁用工具、Hooks 和 MCP。拒绝异常退出或不完整的规划结果，受阻卡片提供重新规划入口。

## [1.1.0] - 2026-12-09

- **规划与确认**：「只做方案」不执行，`开始执行方案` 确认唯一待执行的原方案并沿用其目标与附件。复杂规划失败会显示原因，不默默改为单任务。
- **任务依赖与并发**：每轮最多 12 项；同 Git 工作区默认 3 个执行名额、可调至 6，全应用最多 6 个，同一成员一次一项。验收角色等待前置任务交付，2D 区分排队、执行和回传。
- **候选验收**：子任务先交付到隔离候选分支；项目明确授权的检查在候选上执行，API 主控按同一个提交 SHA 复核。可归因的返工重新验证；无权限、证据缺失、主控不可用或目标有未提交改动时不合入。CLI 主控的代码自动复核暂未开放。
- **本轮汇报**：区分产物、验收、合入和中断；重启不会自动重跑未确认任务。

---

## [1.0.2] - 2026-12-09

### 交互归位与版本管理
- **主窗口默认执行**：发布任务后不再自动弹出右侧终端监视栏，仅自动选中最新运行线程；用户可通过 `⌘J` 或顶栏按钮按需打开实时终端。
- **侧栏折叠入口归位**：折叠按钮从顶栏迁移到左侧栏「新建会话」上方，展开与收起态均保持唯一入口并保留 `⌘B` 快捷键。
- **桌面端版本信息**：统一 5 个工作区包版本为 `1.0.2`，打包时写入版本、构建时间、Git Commit 与更新通道，设置中心新增「关于与更新」。
- **检查更新与安装包下载**：GitHub Release 检查更新、版本比较、更新说明展示与 macOS 安装包下载入口均已接入；当前不启用静默热更新，避免未校验的程序自替换。

---

## [1.0.1] - 2026-12-09

### 更清爽的工作汇报与任务总结
- **任务与方案默认折叠**：工作汇报改为「一问一答 · 过程全折叠」阅读流，用户的提问保持醒目，主控规划、方案确认和执行细节按需展开，不再让高噪过程淹没最终结果。
- **底部状态栏静默聚合**：空闲态只保留 MCP 连接状态与主控摘要；运行态自动冒泡最多 2 个活跃 Agent，其余折叠为 `+N 运行中`，点击右侧聚合入口向上弹出完整监控面板。
- **侧栏折叠按钮就近迁移**：折叠/展开入口从顶栏迁移到左侧栏「新建会话」上方，展开与收起态都可在同一位置操作，保留 `⌘B` 快捷键。
- **主窗口默认执行与版本管理**：发布任务不再自动弹出右侧终端监视栏；设置中心新增「关于与更新」，展示当前版本、构建时间、Git Commit 与更新通道，并支持检查 GitHub 正式版与下载安装包。

### CLI 品牌与界面适配补强
- **12 款 CLI 品牌补强**：补齐市面主流 Agent CLI 的扫描条目与原装品牌瓷砖，统一官方 Logo、配色和识别信息，避免商店列表出现缺项或错位。
- **响应式文字重叠修复**：优化主控卡片顶栏、宽窄屏侧栏和工作区的布局约束，减少文字重叠并提高桌面端适配度。

---

## [1.0.0] - 2026-12-08

### AgentFlagship 正式版品牌升级与极简桌面体验
- **全新品牌与秒开桌面端**：正式由 `AgentOffice` 更名为 **`AgentFlagship`**（`com.agentflagship.desktop`），全面替换桌面应用名、系统菜单、窗口标题、顶部导航栏品牌标识与网页 Favicon；移除冗余开屏等待视频，恢复秒开直达主工作台。
- **全新原生 macOS 圆角矩形图标与主画布暗标**：基于定制 `agentflagship-icon.png` 生成 1024×1024 macOS Squircle 图标、256×256 Web 图标及 512×512 透明暗标 PNG；清空主界面多余快捷卡片与浮窗文字栏，将 `AgentFlagship` 低调透明暗标融入主画布背景。
- **全局桌面阅读字号升级**：全面适度调大正文、Markdown 汇报、输入框、顶栏（`44px`）、侧栏（`260px`）、底栏（`30px`）与系统设置中心的字号，兼顾高分屏清晰度与单行布局紧凑感。
- **极简 2D 多 Agent 链路拓扑（`Flow2DView` / `AgentTaskNode`）**：收敛节点尺寸至 `206×96px`，去除终端预览噪音，仅保留**各家官方 Logo 瓷砖、消费模型名、Token 用量、完成度进度条**以及主控 ↔ 子 Agent 的**真实传送链路粒子与状态微标签**。
- **正式版环境净化**：移除历史演示及 `E2E` / `demo-repo` 测试会话与索引残留，默认新建会话标题调整为「默认工作区」，完整保留用户已配置的服务商路由与技能库。

### 核心能力与体验定型（合入近期全部优化）
- **12 款大厂 Agent CLI 预集成与一键 API 预设**：内置 Claude Code、Codex、OpenCode、Aider、Antigravity、Grok、Cursor、Tencent CodeBuddy、Gemini、Qwen、Kimi 与 GitHub Copilot，并支持 DeepSeek 等一键 API 预设。
- **极简聚焦汇报与流式降噪**：状态/进度汇报仅聚焦当前或最新一轮任务，自动剥离工具调用前中间旁白与英文思考前导；主控规划与方案确认单默认突出展示当前任务拆解，思考细节按需折叠。
- **全链路持久化诊断日志**：内核与桌面主进程运行日志统一落盘至 `~/.agenthub/logs/`（5MB 自动轮转），提供 `GET /api/logs/recent` 与「打开运行日志目录」快捷入口，并修复 `supervisor-mcp.json` 入口路径。

---

## [0.4.2] - 2026-12-08

### 12 款大厂 Agent CLI 预集成与一键 API 预设
- **新增 6 款官方 CLI 工具原生适配**：在原有 Claude Code、Codex、OpenCode、Aider、Antigravity、Grok 基础上，新增 **Cursor CLI**、**Tencent CodeBuddy / WorkBuddy**、**Gemini CLI**、**Qwen Code**、**Kimi Code CLI** 与 **GitHub Copilot CLI**，覆盖官方图标瓷砖、额度探测与调度路由。
- **右侧/左侧栏降噪与 API 预设**：左侧栏仅展示本机已安装 CLI 与已配置 API 成员（`+ 更多` 直达设置中心）；模型设置新增 DeepSeek、Kimi、Qwen、GLM、OpenRouter 一键预设及自动生成虚拟成员开关。

### 桌面端沉浸式开机动画
- **全屏带声开屏启动（`packages/desktop/`）**：打包内置 `splash.html` 与定制 `startup.mp4` 启动动画，在调度内核冷启动与主窗口渲染就绪前无缝衔接播放，消除启动白屏等待。

### 全链路持久化诊断日志与排查工具
- **内核日志落盘与查询接口（`kernel/src/utils/logger.ts` / `server.ts` / `index.ts`）**：自动记录启动信息、HTTP 全局未捕获异常（`app.onError`）、WebSocket 发送/连接告警及进程级 `uncaughtException` / `unhandledRejection` 至 `~/.agenthub/logs/kernel.log`（超过 5MB 自动轮转 `kernel.prev.log`）；新增 `GET /api/logs/recent` 查询接口。
- **桌面壳与前端报错落盘（`desktop/src/logger.ts` / `kernel-manager.ts` / `main.ts`）**：同步落盘子内核 `stdout`/`stderr` 与生命周期事件至 `~/.agenthub/logs/desktop-kernel.log`，并将主进程异常及渲染进程 `console-message`（warn/error）、`did-fail-load`、`render-process-gone` 写入 `desktop-main.log`；菜单栏「视图」新增「打开运行日志目录」快捷入口。

### 缺陷修复
- **修复 `supervisor-mcp.json` 入口路径写入问题（`mcp-server.ts`）**：当内核以 `.ts` 源码（dev 热重载）启动时优先使用同包已编译 `dist/index.js`，若无编译产物则保护既有的有效 `.js` 配置不被 `.ts` 路径覆写（回退使用本地 `tsx`），避免打包版或主控 CLI 挂载 MCP 失败。

---

## [0.4.1] - 2026-12-08

### 各公司官方原版 Logo 与原生 App Icon 瓷砖
- **原版品牌配色与矢量徽标还原（`cliTheme.tsx`）**：
  - **Claude Code (Anthropic)**：暖陶土色实底 `#D97757` + 纯白官方 12 芒星（行内保持 `#D97757`）。
  - **Antigravity (Google)**：纯白 `#FFFFFF` 底 + **Google 四色渐变**悬浮弧拱（通过 `React.useId()` 隔离 SVG 渐变 ID）。
  - **Codex CLI (OpenAI)**：纯白 `#FFFFFF` 底 + 纯黑 `#0D0D0D` 官方六瓣花结（行内自适应深浅主题黑白）。
  - **Grok CLI (xAI)**：修正此前错误的橙色，还原为纯黑 `#09090B` 底 + 纯白 `#FFFFFF` 黑洞斜切环与细微高光轮廓。
  - **OpenCode**：修正此前错误的青色，还原为官方暖炭黑 `#211E1E` 底 + `#FDFCFC` / `#6E6B6B` 双层嵌套框。
  - **Aider**：基于 `aider.chat` 官方 `android-chrome-384x384.png` 与 `GlassTTYVT220` 字体测绘，还原深墨绿 CRT 底 `#042111` + 荧光磷光绿像素小写 `a`（`#1CFF88`，行内 `#14B014`）。
  - **Gemini / DeepSeek / OpenAI API 识别**：补充官方原生标识与配色。
- **全站方形头像统一升级**：将左侧栏、顶栏主控下拉、群聊成员条、办公目录、2D 拓扑主控与任务节点的半透明彩框替换为统一的 `getCliTileStyle` 原生 App Icon 瓷砖，主控使用外圈金色隔离环。

### 极致桌面 IDE 感界面重塑
- **40px 沉浸式桌面标题栏（`TopBar.tsx` / `index.css` / `desktop.ts`）**：高度由 `52px` 精简为 `40px`，内置 `.ao-drag-region` 拖拽区与 macOS 交通灯 `78px` 安全留白；新增工作区路径微胶囊与 `26px` 精密视图分段器；移除臃肿 `MCP SYNC` 彩框与左侧重复折叠按钮（全站仅顶栏左上角保留唯一 `rail-expand-toggle`）。
- **`⌘B` 可折叠 IDE 双模式侧栏（`LeftRail.tsx` / `useOfficeStore.ts`）**：`≥1180px` 宽屏默认展开 `244px` 混合工作台（顶部 `+ 新建会话` 与记忆徽标、中部最近 8 条会话直切列表 + 无框扁平在岗智能体、底部 `36px` 单行工具条）；收起态为 `52px` 极窄导轨。
- **主对话区与底部状态栏降噪（`GroupChat.tsx` / `WorkStatusFooter.tsx`）**：空状态升级为「主控原生瓷砖 + 2 列快捷建议卡片网格」；输入框采用 `.ao-composer-shell` 焦点光晕与无框幽灵微按钮底栏；底栏收敛为 `26px` 极简 IDE 状态条并承接 MCP 呼吸灯。
- **全局快捷键与阴影修复（`App.tsx` / `index.css`）**：补全 `.shadow-ao-modal` 分层阴影并微调深/浅三层表面明度；新增 `⌘B`（侧栏）、`⌘J`（终端监视栏）、`⌘,`（系统设置）、`⌘⇧N` / 桌面端 `⌘N`（新建会话）、`⌘K`（指令面板）。

### 系统设置中心极简化交互（`SettingsModal.tsx` / `RoutingPolicyTab.tsx`）
- **分组导航与清晰页头**：左侧导航梳理为「常用配置（CLI 工具 / 模型与 API / 调度与省流）」、「扩展能力（技能规范 / 本地中转）」、「运行洞察（派单与能耗）」，默认打开直达「CLI 工具」2 列原生品牌卡片网格。
- **渐进披露消灭表单墙**：服务商与自定义虚拟成员列表默认以干净卡片呈现，新建/编辑表单按需展开、保存自动收起；技能列表新增关键词即时筛选。
- **macOS 风格策略开关**：将密集复选框升级为带白话说明的 Dial Toggle 开关与「5 / 10 / 30 分钟 / 不限时」分段超时选择器；主控指定模型、切流阈值与人设提示词默认收纳进「高级定制」可折叠栏。

### Electron 桌面客户端打包（macOS arm64）
- **内置调度内核静态托管（`kernel/src/server.ts` / `index.ts`）**：新增 `AGENT_OFFICE_UI_DIST` 前端静态资源托管与目录穿越校验，单内核进程即可同时承载 UI、HTTP 与 WebSocket。
- **桌面外壳与环境自愈（`packages/desktop/`）**：实现单实例锁、`hiddenInset` 无边框标题栏、原生菜单与 `⌘O` 文件夹选择器、`resolveLoginShellEnv()` 登录 Shell `PATH` 恢复、Node `>= 22` 解析、1024×1024 应用图标生成（`generate-icon.mjs`）及 `pnpm deploy --prod` 独立无软链打包脚本（`prepare-bundle.mjs`），一键产出 `AgentOffice.app` 与 `.dmg` 安装镜像。

### 缺陷修复
- **修复新建会话提示「会话不存在」（`packages/ui/src/api/client.ts`）**：统一为 `createSession` 与 `getSession` 解包后端外层 `{ session: SessionDetail }` 包装并清空残留 `errorBanner`。
- **修复独立 `.app` 启动缺少 `typescript` 报错（`packages/kernel/package.json`）**：将 `typescript` 正式加入内核生产 `dependencies`，并在 `prepare-bundle.mjs` 将打包态 `@agent-office/shared` 入口指向 `./dist/index.js`，彻底消除仓库外运行时的 `ERR_MODULE_NOT_FOUND` 与 `ERR_UNSUPPORTED_NODE_MODULES_TYPE_STRIPPING`。

---

## [0.4.0] - 2026-12-08

### 高效代码库理解与精准查档（里程碑 1）
- **版本化 SQLite 增量迁移底座（`database.ts`）**：建立基于 `PRAGMA user_version` 与 `schema_migrations` 的事务型增量迁移机制（`v1` → `v4`），无损兼容历史库升级。
- **增量 AST 代码骨架索引器（`repo-indexer.ts` / `repository.ts`）**：新增 `repo_files`、`repo_symbols`、`repo_edges` 与 `repo_symbols_fts`（`trigram` 全文索引）；基于 TypeScript Compiler AST 按 `mtime_ms` + `sha256` 增量抽取 TS/TSX/JS/JSX（含原型挂接）及 Python/Go/Rust/Java 符号签名与跨文件依赖边，压缩生成带精准行号与入度排序的 `Repo Map`。
- **MCP 精准查代码工具与 HTTP 接口（`mcp-server.ts` / `orchestrator.ts` / `server.ts`）**：注册 `get_repo_map`、`find_symbol`、`read_symbol_body`、`find_references`，并开放 `GET /api/repo/status`、`POST /api/repo/index`、`GET /api/repo/map`、`GET /api/repo/symbols/search`、`GET /api/repo/symbol/body`、`GET /api/repo/references`。

### 0-Token 项目蓝图、精准 Context Pack 与错误诊断压缩（里程碑 2）
- **持久化项目架构蓝图（`project-blueprint.ts` / `get_project_blueprint`）**：纯本地零 Token 提取技术栈、包管理器、标准 `build/typecheck/test/dev` 命令、模块入口分布与已置顶工程红线（带指纹缓存，`project_blueprints`），主控规划与 Worker 均自动按需注入；新增 `GET /api/repo/blueprint`。
- **任务精准上下文包（`context-pack.ts`）**：自动汇集目标文件精确符号骨架、1-Hop 上游依赖导出契约、1-Hop 下游调用方影响面，以及同批次活跃兄弟线程的 **`[并行防冲突禁改边界]`** 并持久化至 `context_packs`；新增 `POST /api/repo/context-pack` 与 `GET /api/sessions/:id/context-packs`。
- **构建/测试错误日志压缩器（`diagnostic-compactor.ts`）**：清洗 ANSI 与打包噪音、按 `file:line:code:message` 去重并附带出错行前后 ±4 行源码上下文，显著削减返工纠偏 Token（实测压缩率 93%+），同时严格拦截 `.env`/私钥路径读取。

### Prompt 前缀缓存对齐、Worktree 依赖共享与归因看板（里程碑 3）
- **Prompt 前缀缓存对齐与缓存命中提取（`orchestrator.ts` / `provider-router.ts`）**：重构主控规划与 Worker Prompt 结构，将完全稳定的静态前缀（人设/规范/蓝图/纪律/稳定全局 Repo Map）严格置于 `---` 分隔线之前、动态内容置后，并从 Anthropic / OpenAI / DeepSeek / Gemini 提取 `cachedPromptTokens`。
- **Worktree 依赖共享与 `.agentoffice.json` 支持（`worktree-manager.ts`）**：自动探测软链共享 `node_modules`、`packages/*/node_modules`、`apps/*/node_modules`、`.venv`、`.turbo`、`.next/cache`（支持 `.agentoffice.json` 配置 `sharedDirs` 与 `setupCommands`），写入 `$GIT_COMMON_DIR/info/exclude` 并在 `collectDiff`/`finalizeAndCleanup`/`cleanupWorktree` 全程隔离清理，杜绝软链入库或误删源目录。
- **全链路 Token 效率归因看板（`repository.ts` / `server.ts` / `DispatchLogsTab.tsx`）**：新增 `task_token_telemetry` 表与 `GET /api/telemetry/token-efficiency`，在派单日志页顶部上线「Token 效率与省流归因」4 格指标条（总消耗拆解、静态前缀可缓存占比与复用命中、Context Pack 均值、返工浪费占比与诊断压缩省流）。

### 3D 办公室与稳定性精修
- **3D 乒乓球桌精修（`magpie-scene3d.js`）**：压平 `pingPongTable.glb` 左半台烘焙红拍凸起并覆设纯净比赛蓝台面与标准白线，校准台面高度 `0.7743m`，消除多余第 3 把球拍与浮空现象。
- **反向审计 Bug 修复（`delivery-verifier.ts` / `orchestrator.ts` / `repo-indexer.ts`）**：修复 `stripSystemSections` 遇到 `## ` 提前退出跳过导致 Repo Map/Checkpoint 误触发 `file` 交付核验的隐藏 Bug；补齐 `threadSavedDiagChars` 与 `lastIndexedAtByWorkspace` 生命周期清理。

---

## [0.3.0] - 2026-12-07

### 反重力级四层长记忆与上下文压缩引擎
- **SQLite FTS5 全文倒排索引与跨会话混合检索（`database.ts` / `repository.ts`）**：新增 `messages_fts`（`trigram` 分词）虚拟表及增删改自动同步触发器（`trg_messages_fts_ai` / `trg_messages_fts_au` / `trg_messages_fts_ad`），启动时幂等回填存量消息；新增 `searchHistoryMessages`（支持 FTS5 `trigram` + 2 字中文/中英混合关键词 `LIKE` 兜底 + 时间窗过滤 + 同工作区跨会话检索与当前会话加权）及 `getMessageWithContext`（读取未截断原文及相邻问答上下文）。
- **模型上下文窗口自适应记忆预算（`session-memory.ts` / `orchestrator.ts`）**：新增 `computeMemoryBudget`、`estimateMessagesTokens` 与 `shouldTriggerStructuredCompaction`，根据当前模型真实 `context_window`（`≥180K`、`100K~180K`、`<100K`）动态扩容原文记忆与召回预算（200K+ 主控最高保留 36 条 / 24,000 字符近期原文 + 7,000 字符关联召回 + 4,500 字符结构化检查点），并按 Token 阈值与溢出条数门控触发压缩。
- **5 段结构化 Checkpoint 压缩与噪音清洗（`session-memory.ts` / `orchestrator.ts`）**：升级 `buildDeterministicRollingSummary` 与 `STRUCTURED_CHECKPOINT_SYSTEM_PROMPT`，固化 5 段式检查点结构（`1. 用户目标与关键请求` / `2. 已完成进展与关键数据结论` / `3. 关键发现、决策与避坑` / `4. 涉及文件与任务状态` / `5. 待跟进事项`）；自动过滤冗长 `SUPERVISOR_PLAN` 模板与 CLI 警告噪音，并为每条记忆附带 `[MM-DD HH:mm]` 时间戳。
- **时间与关键词感知成对历史召回与防误触发（`session-memory.ts` / `delivery-verifier.ts`）**：新增 `extractDateRangeFromHint`（解析「昨天 / 昨晚 / 前天 / M月D日 / MM-DD」）与 `buildRelevantHistoricalRecall`（成对召回历史提问与完整回答原文），并在交付核验器跳过记忆召回分段以避免误判交付物要求。

### MCP 主动查档工具、`/compact` 命令与前端一键检查点
- **新增 2 个 MCP 查档工具（`mcp-server.ts` / `orchestrator.ts`）**：注册 `search_conversation_history` 与 `read_history_message`，支持 Agent 在主控上下文不足时主动翻查全量历史归档与读取单条原文上下文。
- **新增 3 个 HTTP 接口与聊天斜杠命令（`server.ts` / `orchestrator.ts`）**：开放 `POST /api/sessions/:id/compact`、`GET /api/sessions/:id/history/search` 与 `GET /api/messages/:id/detail`；支持在聊天框输入 `/compact` 或 `/压缩记忆` 立即执行结构化检查点压缩。
- **历史抽屉一键「压缩检查点」（`client.ts` / `HistoryDrawer.tsx`）**：新增 `apiClient.compactSession`，历史侧边栏会话摘要卡片支持一键触发检查点压缩并展开查看 5 段式结构化压缩记忆。

---

## [0.2.0] - 2026-12-07

### 3D 办公室全面升级
- **全套 Style A 高精 PBR 家具换血**：通过腾讯混元 3D 渲染并替换全屋核心家具模型（`deskSet.glb`、`chairDesk.glb`、`loungeSofaLong.glb`、`loungeDesignSofa.glb`、`tableCoffeeGlass.glb`、`bookcaseOpen.glb`、`kitchenCoffeeMachine.glb`、`pingPongTable.glb`、`pottedPlant.glb`）。
- **家具缩放与全屋布局精修**：修复 `_placeGlbFurniture` 先旋转后缩放导致的宽高轴错位问题；将双联长沙发、咖啡吧台、东侧书架与电视柜全面贴墙齐边，移除穿模摆件，并将东南角蓝色街机与自动售货机调正朝向室内。
- **屋顶工位独立吊灯系统**：由 3 盏扩容至 **11 盏吊灯**（全部 8 个工位正上方各配 1 盏专属吊灯 + 3 盏公共休闲区吊灯），并均衡扩展 5 区域点光源，全部联动本机时间自动/手动开关灯系统。
- **曲面显示器动态双系统桌面**：为全部 8 台曲面显示器贴合弧形动态显示层，随机分配 **macOS / Windows 11** 双系统桌面，支持 `ide` / `chart` / `doc` 办公画面与 `snake` / `breakout` / `tetris` 小游戏画面，并自动联动工位 Agent 工作状态。
- **昼夜同源全景城市窗景**：北墙三扇窗户共享 `768×256` 城市天际线全景贴图，白天呈现晴空白云与自然楼群，黄昏渲染晚霞，夜晚同一批建筑点亮万家灯火、霓虹灯带与弯月繁星。
- **自由行为模拟与 DIY 空间**：空闲 Agent 不再固定站立，可自由随机走动、打电脑、打乒乓球、接咖啡、去售货机取零食或坐沙发看书；新增 `Office3DDiyDrawer` 自由装饰抽屉与时间/照明预览。

### 多 CLI 扩展与品牌识别升级
- **新增 Antigravity CLI（`agy`）与 Grok CLI（`grok`）支持**：完成本地 CLI 扫描安装、事件流解析（`step_update`/`result` 与 `thought`/`text`）、本地配置模型及上下文上限自动探测（读取 `~/.gemini/antigravity-cli/magpie-settings.json` 与 `~/.grok/config.toml`）与实时 Magpie 网关同步。
- **官方品牌图标与统一 Logo**：在智能体列表、聊天卡片、顶栏与标签页换装 Antigravity、Grok 等高辨识度官方品牌 SVG 图标与 AgentOffice 精密徽标。

### 全链路流式输出与富媒体预览
- **聊天与终端双路同步流式**：统一优化主控直复、子任务与第三方 API 的流式增量输出，屏蔽 CLI 非 JSON 警告行与底层思考噪音污染，长代码块在流式期间自动折叠并支持完成时自动闭合。
- **内嵌 HTML / SVG 与工作区资产实时预览**：支持 HTML / SVG 成品内嵌沙盒预览（源码切换、放大、新窗口打开、下载）；新增 `GET /api/workspace/asset` 安全只读接口与 Markdown 安全外链、内嵌图片卡片渲染。

### 通用任务交付落地核验（Delivery Gate）
- **新增通用交付核验引擎（`delivery-verifier.ts`）**：所有任务收尾前自动识别并核验期望交付物（文本回答、有效 `http(s)://` 链接、图片、完整闭合 HTML/SVG、工作区文件落盘与真实存在性）。
- **自动精准返工与前端核验条**：缺失必要交付物时自动触发携带具体缺失清单的 `NEEDS_REWORK` 返工；在主聊天汇报卡片与右侧代码工作树面板实时展示交付核验徽章与产物直达入口。

### 会话记忆、派单台账与内存/显存优化
- **对话记忆与派单透视**：新增超长会话滚动摘要（`session-memory.ts`）、历史检索抽屉升级，以及 `DispatchLogsTab` 派单台账可视化面板。
- **资源瘦身与零垃圾文档约束**：取消多余总结文档落盘；限制 SQLite WAL 与 `log_snapshot` 体积上限、自动清理孤儿 Worktree；实施前端缓冲区限幅与 LRU 淘汰、Three.js 几何/材质/纹理 `dispose()` 闭环及 `dprCap: 1.5` 显存保护。

### 宣传视频工程
- 新增 `promo-video/` 基于 Remotion 的 AgentOffice 宣传片工程源码与素材资源（构建输出目录 `promo-video/out` 已忽略）。

---

## [0.1.0] - 2026-12-05

- 初始化 AgentOffice 多智能体本地研发指挥舱：支持 `Claude Code`、`Codex CLI`、`OpenCode`、`Aider`、第三方 API 模型管理、Magpie / CC Switch 本地中转扫描、Git Worktree 隔离验收、自适应思考调度、分层成本路由及 2D/3D 协同工作台。
