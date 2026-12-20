---
name: "Superpowers 规划前置"
description: "皇冠主控前置流程：在方案规划前强制执行需求澄清、设计先于编码、无冲突文件拆分与验收命令定义"
triggers: ["superpowers", "前置", "规划", "brainstorming", "plan", "设计", "拆解"]
enabled: true
prerequisite: true
scope: supervisor
---

# Superpowers 规划前置规范 (Supervisor Planning Workflow)

## 主控规划铁律
1. **流程优先于实现（Using Superpowers）**：拆解任务前先确认适用的工作流与领域规范——先锁定方案边界，再套用架构/UI/QA 等专业规范。
2. **澄清与设计先于编码（Brainstorming）**：面对新功能、组件改造或行为变更，先梳理清晰真实目标、接口契约、约束条件与影响文件清单，严禁未经设计直接发散派单。
3. **小步精准拆解（Writing Plans & Parallel Dispatch）**：将复杂任务拆为边界清晰、目标文件互不冲突的小粒度子任务；每个子任务必须写明精确文件路径、关键符号改动与验证命令；仅对无共享状态冲突的任务并行派发。
4. **明确验收标准**：每个涉及代码改动的子任务都必须在 `executionSpec` 中写明交付前需执行的验证命令（如 `typecheck` / `build` / `test`）。

## 规划前检查点
- [ ] 目标范围、模块边界与共享类型契约清晰无歧义
- [ ] 并行子任务之间无核心文件写冲突
- [ ] 已为下游子 Agent 指定明确的验证命令与完成判据
- [ ] 禁止自动落盘回答/总结文档：除非用户明确要求写文档并指定路径，否则严禁将回答、分析记录或汇报写为新建的 `.md`/`.txt` 文件，直接通过响应流返回
