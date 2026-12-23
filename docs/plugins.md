# Skill / MCP：授权跟随哪个项目？

**每个项目独立，初始全部关闭。** 在「设置 → 技能与扩展」核对工作目录，切换「MCP 工具」「Skill 授权」或「调用回执」。搜索名称或权限描述，点启用、阅读新增权限，再点确认授权。取消不改变状态。点禁用后下一次调用即被拒绝，已提交任务和已发送的上下文不会回滚。

## 文件与授权是两件事

「编辑规范库」管理本机 ~/.agenthub/skills/*.md。项目下的 .agenthub/skills/*.md 优先于同名全局文件，来源分别标识。导入不会自动获得项目权限；请先审阅原文，再启用。源文件关闭时即使有授权也不加载。正文、修改时间或前置标题/范围变化，原有授权不再匹配。前置规则可适用于主控、执行成员或两者。命令面板、输入框候选和任务执行均使用项目有效清单；发现文件不等于执行它。

## MCP 范围与兼容性

本版是现有主控 MCP 服务的项目级工具管理，不是外部扩展商店。工具发现仍可列出 11 个名称，调用时逐项重新检查。旧客户端须在每次调用中提供 session_id，目标项目从会话解析；不能把项目 A 的工作目录参数传给项目 B。无跨项目全局授权。通过本机内核和 stdio 访问同一 SQLite 文件，撤销不需要重连。该机制不替代操作系统沙箱，也不能限制其他独立运行的 CLI 自行加载的扩展。

| 能力 | 涉及工具 | 确认时应关注 |
| --- | --- | --- |
| 规范 | match_and_load_skill | 工具开关和被加载的规范都要授权 |
| 方案、派发、验收 | propose_execution_plan、dispatch_worker、inspect_and_verify | 免审批会话可能触发执行；直接派发会消耗模型额度或改动工作树 |
| 会话记录 | search_conversation_history、read_history_message | 检索可覆盖同项目会话，按 ID 读取原文只允许当前会话 |
| 代码和架构 | get_repo_map、find_symbol、read_symbol_body、find_references、get_project_blueprint | 可能读取本项目源码，更新本地索引或蓝图 |

## 回执与数据

项目总览显示插件累计调用、失败、拒绝、耗时和输出字节。调用包含执行失败，不含拒绝。Skill 加载及 MCP 调用分别记录，嵌套读取不等于两次模型调用。插件面板刷新可查看本项目最近 100 条记录，含时间、结果和会话编号；不存请求参数和返回正文。它不是费用或 token 估算，也不是每次推理的完整审计。项目采用目录路径作为边界，同项目不同会话共享授权；项目移动后需要重新确认。

授权和回执存在 app_settings 里，这项功能本身没有数据库结构变更。当前的数据库结构版本和降级办法见 [运行手册](./OPERATIONS.md#升级自动备份与回退)。升级前退出应用并另存整份 ~/.agenthub/、原应用和项目。降级必须先保留新版数据，再恢复 v1.8.0 及配套旧数据；旧版不识别项目授权，务必先检查旧版规范与 MCP 配置。不要混用不同时间的 WAL/SHM；详见 [回退说明](./workbench.md)。

## 复验

- `cargo test --locked -j 8 -p agentflagship-kernel skills::tests` 与 `cargo test --locked -j 8 -p agentflagship-kernel --test mcp_stdio`：临时 SQLite、独立读写连接、真实 MCP stdio 子进程，确认拒绝、授权、撤销及回执脱敏。
- `node scripts/kernel-rs.mjs --only mcp-stdio.test.ts`：黑盒一致性套件对真实 Rust 内核验证 `--mcp-stdio` 工具授权与回执。
- `pnpm --filter @agent-office/ui build` 后，使用装有 Chrome 与 Playwright 的 Python 运行 `python3 scripts/verify-plugins-browser.py /tmp/af-plugin-proof`。该演练用真实 UI 和 Rust 内核、合成会话，不调用外部模型。

## English

Settings → 技能与扩展 (skills and extensions) lists local Markdown skills and 11 built-in supervisor tools. Access starts off for every project, including on upgrade. Review and explicitly confirm each permission. Editing a skill or changing its automatic scope invalidates approval. Disabling a capability blocks new invocations on existing connections, not work already started. All tool requests now require session_id. Projects use the saved directory as their boundary. This controls the built-in server only, not third-party servers or independent CLI extensions.

The project overview counts plugin calls, failures, denials, latency and output bytes separately from model usage. The last 100 receipts per project omit arguments and output text. Grants and receipts live in app_settings. See [Operations](./OPERATIONS.md#english) for the current schema version and how to downgrade. Before downgrading, preserve new data and restore the matching v1.8.0 app and complete backup. Older versions do not enforce these grants.
