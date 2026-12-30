# AgentFlagship · v2.0.0 桌面版

> **这是 AgentFlagship 的维护 fork：`Andy-vortex/AgentFlagship`，维护者 `@Andy-vortex`。** 上游 `19871017/AgentFlagship` 停在 v2.0.0，不再公开维护；本 fork 在它的基础上继续做安全修复和改造，问题请提到本 fork，不要找上游（见 [维护说明](./MAINTAINERS.md)）。
>
> 下文的下载链接、CI 徽章和 v2.0.0 安装包都属于上游，**不含本 fork 的修复**；截图和动图也是上游 v2.0.0 时拍的，和现在的界面不完全一样。本 fork 目前没有发布安装包，请按下文“快速开始”从源码构建。本 fork 的改动见 [更新日志](./CHANGELOG.md) 的「未发布（fork）」一节。

**成员中途退出，已经写好的代码不用从头再来。** 在交付回执里核对候选提交和实际检查，再决定是换人接力、补环境重验，还是合入。切换项目不必停下手里的任务。

[下载 AgentFlagship-2.0.0-arm64.dmg](https://github.com/19871017/AgentFlagship/releases/download/v2.0.0/AgentFlagship-2.0.0-arm64.dmg) · [SHA256SUMS](https://github.com/19871017/AgentFlagship/releases/download/v2.0.0/SHA256SUMS) · [版本说明](./docs/releases/v2.0.0.md) · [English](./README.en.md) · [MIT](./LICENSE)

[![CI](https://github.com/19871017/AgentFlagship/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/19871017/AgentFlagship/actions/workflows/ci.yml)　macOS Apple Silicon · 仅本地 ad hoc 签名，未经 Apple 公证。先核对安装说明和校验值。

**上游声明：v2.0.0 是最终开源版。** 上游仓库保留源码、安装包和历史版本；上游后续开发仅供作者本地自用，不再公开发布功能或修复。已有 MIT 授权不变。本 fork 的维护方式见上方说明。

### v2.0.0：从工位找到需要你处理的事

点主控工位查看待审批方案，点异常成员查看终端，点受阻批次查看回执。打开回执时会重新核对目标分支；如果有人在办公室打开期间提交了其他改动，旧的通过结论不再沿用。工位不在镜头里，也可以从「本会话待处理」进入。点击只负责定位，不代替审批、授权或合入；断线时只显示快照。

![合成项目实测：研发已回传，验证脚本仍需授权，尚未合入](./docs/media/desk-v2.png)

**版本路线：** 1.6.6 接续实证 → 1.7 多项目 → 1.8 团队模板 → 1.9 项目权限 → 2.0 工位联动，结束公开迭代。[离线自测与边界](./docs/selftest/v2.0.0.md) · [逐次数据](./docs/selftest/v2.0.0.json)

**交付前先核对文件。** 在隔离工作树检查本次改动、目标文件、非空内容与常见脚本语法，再核对进入 Git 的内容。缺文件或明确可定位的失败会带诊断返工；新任务最多尝试 6 次（含首次）。缺依赖、未授权、无法定位责任的错误不盲目重派。进程异常退出仍保留现场，需确认后接力。

[Skill / MCP 插件](./docs/plugins.md) · 升级后每个项目从关闭状态开始。打开「设置 → 技能与扩展」，按需确认权限；禁用后拒绝新调用。

[团队模板](./docs/teams.md) · 保存一次派工选择，下次按当前项目的同角色实绩重新判断。模板能带走分工和验收要求，不能带走授权。

[多项目使用与降级](./docs/workbench.md) · 已保存草稿和附件按会话恢复。切换或收起标签不停止任务，重启不会擅自重新派工。

[定时任务](./docs/schedules.md) · 本 fork 新增，请从源码构建。到点把你写好的一句话发给主控；要动手的事只会先出方案，等你亲自确认才开工。到点会用到模型，可能产生费用。

[本地文件夹项目与小世界](./CHANGELOG.md#小世界组织架构本地文件夹) · 本 fork 新增，请从源码构建。不是 Git 仓库的普通文件夹也能派工：成员只改程序另存的一份，检查通过并经你同意后才写回，写回后可以撤销。小世界里，成员的成果合入后领金币，可以买服装和家具、布置 3D 办公室；它不影响派工和验收。导入上限、写回的限制和还没在真机上验证的磁盘见更新日志。

![派工预览：接口建议用 Codex，文档样本不足，不强行推荐](./docs/media/workstation.png)

## 最后一个名额，32 人同时预约，为什么只能成功 1 人？

因为库存只有一席。真正要追问的是：**另外 31 人是否明确收到售罄？成功请求重试时，会不会再扣一次？** 看一条「任务完成」消息，回答不了这两个问题。

| 你要做的决定 | 在 AgentFlagship 里看什么 |
| --- | --- |
| 接口和说明文档能一起做吗？ | 在方案卡核对依赖、写入文件和首次派发预算。参考本项目同角色的交付记录，样本不足就不推荐。选人不等于派发。 |
| 测试通过了，可以合入吗？ | 看「交付回执 → 逐条验收」。核对候选提交、实际执行人、改动与检查引用；「只看缺口」能找出缺测试证据的那一条。回传、验收、合入是三个状态。 |
| 写文档的成员退出，要重做接口吗？ | 「断点接力」先核对已交付的提交，换人后单独确认续做。不能复用的现场不自动合入，已完成的接口无需从头再写。 |

![30 秒：预览预算、参考项目记录选人、确认改派、检查缺失证据](./docs/media/dispatch.gif)

图示来自真实程序的独立合成测试场景，动图按步骤剪辑，临时路径已遮盖。不是一场连续的付费模型运行，也不是用户实测或速度对比。关闭动画也可按上表阅读。

### 不接模型，先验证业务规则

在仓库根目录，用 Node.js 24.18.0 运行：

```sh
node --test examples/last-seat/seat.test.mjs
```

这是单进程、内存库存示例，不是分布式事务保证。要体验派工，将 [最后一席](./examples/last-seat/README.md) 复制到独立的 Git 仓库，建立初始提交，打开该目录。给主控发：

> 只做方案，先不要执行。接口和文档分别交付。验收标准：最后一席并发只成功一次；相同请求重试不重复扣减；失败后按钮能恢复。请列出每项对应的测试。

先核对方案，再决定是否批准。默认并行 3 项，可设 1–6 项；每阶段最多 12 项。双成员并行要有两名适配且可用的成员、无未完成前置依赖、写入范围不冲突。可接入 Claude Code、Codex CLI、Gemini CLI 等本机工具或配置 API。识别到工具不等于该工具已登录、可担当任何角色或已通过真机测试。

[接续演练与离线自测报告](./docs/selftest/v1.6.6.md) · 30 次演练、15 道独立判定题、5 项宿主回归和 3 场压力题。模型由本地替身代替，不是用户成功率。

## 安装与升级

下载上面的 DMG 和 SHA256SUMS，放在同一目录运行 `shasum -a 256 -c SHA256SUMS`。确认输出为 `AgentFlagship-2.0.0-arm64.dmg: OK` 才继续。退出旧版，备份 `~/.agenthub/`，打开镜像，把应用拖入「应用程序」。若要降级，请恢复与旧版匹配的备份。

- **macOS 首次打开（未使用 Developer ID 签名，未经 Apple 公证）**：个人自用构建不做付费公证。本地 ad hoc 签名不证明开发者身份。只在确认安装包来自本仓库 Release 且 SHA-256 与该版本公布的校验值一致后，才考虑以下操作；没有可核对的校验值、校验失败或怀疑包已损坏时请停止，改从源码构建。如果只是 macOS 隔离提示，确认信任后可仅移除这个应用的隔离属性，不要关闭系统安全检查：
  ```bash
  xattr -dr com.apple.quarantine /Applications/AgentFlagship.app
  ```

## 快速开始（源码开发与打包）

### 环境要求
- Node.js 24.18.0（与 CI 和 .node-version 一致；亦允许 22.13+ 的 22.x）
- pnpm 12.16.1（根包 packageManager 固定版本）
- Rust 工具链（版本见 `rust-toolchain.toml`；`pnpm dev`、`pnpm dev:kernel` 与 `pnpm test` 需先编译 Rust 内核发布版）
- 本机已安装至少一个受支持的 AI CLI（或配置 API 预设）

### 安装与启动

```bash
# 1. 安装依赖
pnpm install --frozen-lockfile

# 2. 启动全栈开发环境（先编译 Rust 内核发布版，Kernel :3001 + UI :5173）
pnpm dev

# 3. 与 CI 一致的质量检查与生产构建
pnpm lint
pnpm typecheck
pnpm test
pnpm build

# 4. 调试与打包 macOS Electron 桌面客户端
pnpm dev:desktop      # 桌面端开发调试（独立构建，勿并行启动其他内核）
pnpm build:desktop    # 生成免安装 packages/desktop/release/mac-arm64/AgentFlagship.app
pnpm package:mac      # 一键打包 macOS .app 与 .dmg 安装镜像
```

浏览器开发：访问 http://127.0.0.1:5173 ，在本机打开内核终端提示的临时凭据文件，将内容填入连接框。不要把凭据放进 URL、日志或仓库。刷新后重新配对，重启内核会更换凭据。桌面版由 preload 自动配对，不用手动输入。

## 哪些操作需要你点头？

- 工作树只分离文件，不隔离系统权限。只在可信项目中授权执行检查。候选脚本、模型复核和合入分别有前提，不要把「已回传」当成「已上线」。
- 项目里的检查命令第一次出现或内容有变化时，都要你确认原文后才会运行。几条命令一起时，按钮上写「批准全部 N 条」，旁边写着还有几条没看过；有没看过的，第一下只提醒，再按一下才算。按「允许执行」时，要能看见命令，窗口和按钮都停稳了半秒，并且指针或 Tab 键是你自己移过去的，才算数；认不出的是盖在上面、却让鼠标穿过去的透明层（例如别的程序的悬浮窗）。读取其他 AI 工具的本机配置，要在设置里按来源逐个同意。
- 会话和设置保存在 `~/.agenthub/`。本地调度不等于离线推理：所选 CLI 或 API 可能把提示词、代码和差异发送给服务商并产生费用。请勿公开数据库、凭据、未脱敏日志或私有代码。
- 每个 Git 标签须对应一个公开 Release；中英文 README 的标题和下载链接须与可下载的版本一致。旧标签的源码归档不代表有对应安装包。发布期间以 [最新正式版](https://github.com/19871017/AgentFlagship/releases/latest) 为准，不混用不同版本的校验文件。

[工作流手册](./docs/WORKFLOWS.md) · [运行手册](./docs/OPERATIONS.md) · [威胁模型](./docs/THREAT-MODEL.md) · [接口导读](./docs/INTERFACE.md) · [架构边界](./docs/ARCHITECTURE.md) · [调度实验](./scripts/bench/README.md) · [更新日志](./CHANGELOG.md) · [发布清单](./docs/RELEASING.md) · [贡献指南](./CONTRIBUTING.md) · [安全报告](./SECURITY.md) · [维护说明](./MAINTAINERS.md)

## 代码许可与第三方商标

本项目自有代码采用 [MIT 许可证](./LICENSE)，版权归 19871017。允许使用、修改、分发和销售代码副本；分发副本或实质性部分时，请保留版权和许可声明。

各家 CLI 的名称、品牌图标和 Logo 等商标归各自权利人所有；本项目的 MIT 许可不授予第三方商标使用权，也不表示这些厂商为本项目背书。第三方代码、依赖及素材遵循各自的许可：3D 办公室用到的 three.js 和 React Three Fiber 是普通的 npm 依赖，各带许可文件；`packages/ui/public/models/` 里的角色、配件和家具模型都是 Kenney 的 CC0 素材，逐个列在 [Kenney CC0 说明](./packages/ui/public/models/LICENSE-CC0.txt) 里。逐项清单和待处理事项见 [第三方内容说明](./THIRD-PARTY-NOTICES.md)。
