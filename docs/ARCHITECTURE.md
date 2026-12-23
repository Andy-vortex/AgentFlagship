# 架构说明

## 模块地图

仓库包含 pnpm 工作区（`packages/` 下 4 个包）与 Cargo 工作区（`crates/` 下 2 个包）：

| 目录 | 名称 | 做什么 |
| --- | --- | --- |
| `shared/` | `@agent-office/shared` | 协议与纯函数（派工、交付、同意、模型路由、3D 办公室数据等），供界面与契约检查使用。 |
| `crates/kernel/` | `agentflagship-kernel` | 本机调度内核（Rust）：HTTP + WebSocket 只监听 127.0.0.1，SQLite 数据库，监工编排，CLI 子进程与收容，MCP stdio 模式。模块表见该目录的 [`README.md`](../crates/kernel/README.md)。 |
| `crates/contain/` | `contain` | 跨平台的进程树收容库；系统调用和 `unsafe` 代码只在这里。 |
| `ui/` | `@agent-office/ui` | React 界面，构建后由内核作为静态页面提供。依赖 `shared`。3D 办公室在 `ui/src/office3d/`（`three` + `@react-three/fiber`，按需懒加载，纯逻辑在 `logic/` 并有单元测试，说明见该目录 `README.md`）。 |
| `desktop/` | `@agent-office/desktop` | Electron 外壳：找空闲端口、启动内核子进程、等内核就绪后打开窗口、内核意外退出时有限次重启。打包时把内核放进安装包的 `kernel/` 资源目录。 |
| `kernel-conformance/` | `@agent-office/kernel-conformance` | 只从外部检查内核的测试：启动一个内核进程，只通过 HTTP、WebSocket、MCP stdio 和进程行为验证契约，不导入内核源码（有测试守住这一点）。 |

## 内核和其余部分的边界

- **契约**：内核的对外接口写在 [`docs/kernel-contract/`](./kernel-contract/README.md)。`openapi.yaml` 手工维护，WebSocket 结构从 `packages/shared/src/protocol.ts` 生成；测试检查它们和代码是否一致。读法见 [接口导读](./INTERFACE.md)。
- **黑盒测试**：`kernel-conformance` 按契约检查内核；设置环境变量 `AO_KERNEL_CMD` 可以换成任何一个内核程序来跑同一套测试。
- **历史**：内核原来是 TypeScript 写的（`packages/kernel`，最后一个提交 `5cd67ea`），已移除。两者有意的差别记在 [`open-questions.md`](./kernel-contract/open-questions.md) 和 [`parity.md`](./kernel-contract/parity.md)。

## 从“确认方案”到交付回执

一条排查路径：如果点击确认后看不到交付，依次核对方案修订号、同仓库可用槽位、线程现场和回执，最后才查渲染。

1. **界面状态**：`packages/ui/src/components/GroupChat.tsx` 保留时间轴、滚动和输入。PlanCards 管审批与成员选择，ExecutionFeedbackCard 管交付与返工展示，ChatMarkdown、ChatFormatting、ChatStreaming 分别管预览、文本清理和流式阅读。
2. **编排入口**：`crates/kernel/src/orchestrator/`。
3. **数据边界**：`crates/kernel/src/db.rs` 持有 SQLite 连接，所有读写经它的数据库线程；SQL 在 `repo/` 和各模块自己的文件里。

## 防回归

- pnpm test 包含模块规模 1500 行预算（`GroupChat.tsx` 与 `crates/kernel/src/**/*.rs`）。迁移或重命名模块时同步维护 scripts/module-size.test.mjs。
- pnpm build 后，在装有 Chrome、Python Playwright 的本机运行 python3 scripts/verify-delivery-browser.py /tmp/af-advice --advice-only，以两个宽度验证派工选项、输入草稿、折叠和确认载荷。
- 改动派工链路时保留实际 Git 工作树、依赖顺序和未授权不合入的测试；不得只以模拟成功消息代替。
