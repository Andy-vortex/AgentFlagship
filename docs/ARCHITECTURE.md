# 架构说明

## 模块地图

仓库是 pnpm 工作区，`packages/` 下有 5 个包（2026-12-17 按提交 `cc87b8a` 核对）：

| 包 | 名称 | 做什么 |
| --- | --- | --- |
| `shared/` | `@agent-office/shared` | 内核和界面共用的类型与纯函数（派工、交付、同意、模型路由、3D 办公室数据等）。 |
| `kernel/` | `@agent-office/kernel` | 本机调度内核：Node/TypeScript，HTTP + WebSocket 只监听 127.0.0.1，SQLite 数据库，监工编排，CLI 子进程，MCP stdio 模式。依赖 `shared`。 |
| `ui/` | `@agent-office/ui` | React 界面，构建后由内核作为静态页面提供。依赖 `shared`。3D 办公室在 `ui/src/office3d/`（`three` + `@react-three/fiber`，按需懒加载，纯逻辑在 `logic/` 并有单元测试，说明见该目录 `README.md`）。 |
| `desktop/` | `@agent-office/desktop` | Electron 外壳：找空闲端口、启动内核子进程、等内核就绪后打开窗口、内核意外退出时有限次重启。打包时把内核放进安装包的 `kernel/` 资源目录。 |
| `kernel-conformance/` | `@agent-office/kernel-conformance` | 只从外部检查内核的测试：启动一个内核进程，只通过 HTTP、WebSocket、MCP stdio 和进程行为验证契约，不导入内核源码（有测试守住这一点）。 |

## 分阶段替换内核

内核计划分阶段换成 Rust 实现，界面和桌面外壳不跟着改：

1. **写契约**：把现有内核的对外接口写成 `docs/kernel-contract/`，从源码生成，测试检查它是否过期。
2. **黑盒测试**：`kernel-conformance` 按契约检查内核；设置环境变量 `AO_KERNEL_CMD` 可以换成任何一个内核程序来跑同一套测试。
3. **Rust 内核**：新内核要通过同一套测试，才能替换现有内核。

接口的读法见 [接口导读](./INTERFACE.md)；各步进度只记在 [维护说明](../MAINTAINERS.md#路线) 里。

## 从“确认方案”到交付回执

一条排查路径：如果点击确认后看不到交付，依次核对方案修订号、同仓库可用槽位、线程现场和回执，最后才查渲染。以下路径均相对 packages/。

1. **界面状态**：ui/src/components/GroupChat.tsx 保留时间轴、滚动和输入。PlanCards 管审批与成员选择，ExecutionFeedbackCard 管交付与返工展示，ChatMarkdown、ChatFormatting、ChatStreaming 分别管预览、文本清理和流式阅读。
2. **编排入口**：kernel/src/supervisor/orchestrator.ts 持有同一组运行状态，保留原有方法签名。ops-directives → ops-planning → ops-approval 负责从指令到确认；ops-scheduling → ops-lifecycle → ops-workers 负责排队、线程、执行。ops-receipts 和 ops-recovery 负责回执和现场恢复。各模块用 Pick 声明所需依赖；只以类型导入入口，状态不复制、回调不提前捕获。
3. **数据边界**：kernel/src/db/repository.ts 持有单一 SQLite 连接和嵌套事务边界。queries-timeline、queries-runs、queries-indexing 等按数据职责拆开；repository-records 提供记录类型与转换。子模块不创建新连接或自行提交外层事务。

## 防回归

- pnpm test 包含三个模块集合的 1500 行预算、审批意图和嵌套事务回滚测试。迁移或重命名模块时同步维护 scripts/module-size.test.mjs。
- pnpm build 后，在装有 Chrome、Python Playwright 的本机运行 python3 scripts/verify-delivery-browser.py /tmp/af-advice --advice-only，以两个宽度验证派工选项、输入草稿、折叠和确认载荷。
- 改动派工链路时保留实际 Git 工作树、依赖顺序和未授权不合入的测试；不得只以模拟成功消息代替。
