//! The default skills seeded into a new library, and the one-time upgrade of the two
//! prerequisite skills (`ensureDefaultSkills` of skill-manager.ts). Text is the TypeScript kernel's.

use std::path::Path;

pub struct DefaultSkill {
    pub filename: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub triggers: &'static [&'static str],
    pub prerequisite: bool,
    pub scope: &'static str,
    pub body: &'static str,
}

pub const LEGACY_SUPERPOWERS_HEADING: &str = r#"# Superpowers 工程前置规范 (Prerequisite Workflow)"#;

pub const DEFAULT_SKILLS: &[DefaultSkill] = &[
    DefaultSkill {
        filename: r#"superpowers.md"#,
        name: r#"Superpowers 规划前置"#,
        description: r#"皇冠主控前置流程：在方案规划前强制执行需求澄清、设计先于编码、无冲突文件拆分与验收命令定义"#,
        triggers: &[r#"superpowers"#, r#"前置"#, r#"规划"#, r#"brainstorming"#, r#"plan"#, r#"设计"#, r#"拆解"#],
        prerequisite: true,
        scope: r#"supervisor"#,
        body: r#"# Superpowers 规划前置规范 (Supervisor Planning Workflow)

## 主控规划铁律
1. **流程优先于实现（Using Superpowers）**：拆解任务前先确认适用的工作流与领域规范——先锁定方案边界，再套用架构/UI/QA 等专业规范。
2. **澄清与设计先于编码（Brainstorming）**：面对新功能、组件改造或行为变更，先梳理清晰真实目标、接口契约、约束条件与影响文件清单，严禁未经设计直接发散派单。
3. **小步精准拆解（Writing Plans & Parallel Dispatch）**：将复杂任务拆为边界清晰、目标文件互不冲突的小粒度子任务；每个子任务必须写明精确文件路径、关键符号改动与验证命令；仅对无共享状态冲突的任务并行派发。
4. **明确验收标准**：每个涉及代码改动的子任务都必须在 `executionSpec` 中写明交付前需执行的验证命令（如 `typecheck` / `build` / `test`）。

## 规划前检查点
- [ ] 目标范围、模块边界与共享类型契约清晰无歧义
- [ ] 并行子任务之间无核心文件写冲突
- [ ] 已为下游子 Agent 指定明确的验证命令与完成判据
- [ ] 禁止自动落盘回答/总结文档：除非用户明确要求写文档并指定路径，否则严禁将回答、分析记录或汇报写为新建的 `.md`/`.txt` 文件，直接通过响应流返回"#,
    },
    DefaultSkill {
        filename: r#"superpowers-worker.md"#,
        name: r#"Superpowers 执行验收前置"#,
        description: r#"子 Agent 执行前置纪律：强制系统化根因调试、最小精准改动、TDD 闭环与交付前实证验收"#,
        triggers: &[r#"superpowers-worker"#, r#"调试"#, r#"debug"#, r#"tdd"#, r#"verify"#, r#"验收"#, r#"修复"#],
        prerequisite: true,
        scope: r#"worker"#,
        body: r#"# Superpowers 执行与验收前置纪律 (Worker Execution Workflow)

## 执行铁律
1. **系统化根因调试（Systematic Debugging）**：遇到报错、Bug 或测试失败时，严禁拍脑袋堆补丁；必须先复现问题、读取完整报错堆栈与上下文定位根因，再实施最小精准修复。
2. **测试驱动与回归防护（TDD）**：实现新逻辑或修复缺陷时，优先明确失败复现条件或最小回归验证点，以「确认问题 → 精准实现 → 复验通过」形成闭环。
3. **严守改动边界**：只修改与当前任务相关的目标文件，不擅自重构无关代码，不残留临时调试日志或类型逃逸（`any`）。
4. **证据先于宣称（Verification Before Completion）**：在未实际运行 `typecheck` / `build` / `test` 等验证命令并确认输出通过前，严禁宣称“已完成”或“已修复”；最终回复必须附带真实命令与结果摘要。
5. **禁止自动落盘回答/总结文档**：除非用户或任务目标文件明确要求创建文档，否则严禁将对话回答、分析过程、执行汇报另存为工作区中的 `.md`/`.txt` 占用空间文档，直接输出到回复文本即可。

## 交付前自检
- [ ] 若为修复任务：已定位并消除根因，而非掩盖表象
- [ ] 若改动代码：已实际执行类型检查/构建/测试并确认通过"#,
    },
    DefaultSkill {
        filename: r#"architecture-spec.md"#,
        name: r#"架构规范"#,
        description: r#"用于需求分析、系统边界划分、接口契约对齐与多文件并发开发规划"#,
        triggers: &[r#"架构"#, r#"设计"#, r#"规划"#, r#"方案"#, r#"spec"#, r#"api"#, r#"重构"#, r#"后端"#, r#"内核"#, r#"模块"#],
        prerequisite: false,
        scope: r#"both"#,
        body: r#"# 架构规范 (Architecture Spec)

## 思考框架
1. **契约优先**：先锁定共享类型与接口 DTO，再拆分前后端子任务，严禁在子任务之间出现字段歧义。
2. **职责边界**：按照领域模块拆分任务（如数据持久层、路由网关、调度引擎、界面组件），避免多个子 Agent 同时修改同一个核心文件。
3. **安全与幂等**：所有状态变更需考虑异常回滚、路径边界校验与进程资源清理。

## 验收清单
- [ ] 类型检查（TypeScript strict）零报错
- [ ] 模块边界清晰，无循环依赖
- [ ] 核心路径具备错误处理与持久化恢复能力"#,
    },
    DefaultSkill {
        filename: r#"ui-precision.md"#,
        name: r#"精密UI规范"#,
        description: r#"对标 Linear 与 Teenage Engineering 的极简碳黑工业美学与交互细节规范"#,
        triggers: &[r#"ui"#, r#"前端"#, r#"界面"#, r#"页面"#, r#"样式"#, r#"组件"#, r#"3d"#, r#"2d"#, r#"布局"#, r#"css"#, r#"react"#],
        prerequisite: false,
        scope: r#"both"#,
        body: r#"# 精密工业 UI 规范 (UI Precision)

## 视觉铁律
1. **色彩阶梯**：主背景 `#09090B`，表面 `#111113`，悬浮层 `#18181B`；严禁使用紫蓝渐变、发光阴影与 AI 味装饰。
2. **物理分割线**：统一使用 `1px solid rgba(255, 255, 255, 0.08)` 发丝线构建精密网格感。
3. **字体排版**：数字、百分比、耗时、代码变更统计强制使用等宽字体与 `tabular-nums`，防止动态刷新时布局抖动。

## 验收清单
- [ ] 无多余圆角厚重阴影与渐变色彩
- [ ] 交互状态信号灯严格克制（绿/琥珀/红/灰）
- [ ] 响应式与滚动容器不溢出"#,
    },
    DefaultSkill {
        filename: r#"qa-verification.md"#,
        name: r#"质量验收规范"#,
        description: r#"用于单测编写、代码审查、Diff 核验与回归测试的质量保障框架"#,
        triggers: &[r#"测试"#, r#"单测"#, r#"验收"#, r#"qa"#, r#"bug"#, r#"修复"#, r#"review"#, r#"检查"#, r#"lint"#, r#"verify"#],
        prerequisite: false,
        scope: r#"both"#,
        body: r#"# 质量审查与验收规范 (QA Verification)

## 审查流程
1. **变更范围核对**：检查 `git diff` 是否严格覆盖目标文件且未引入无关改动。
2. **边界与异常**：排查空值处理、异步竞态、超时保护、进程退出清理与权限校验。
3. **可验证输出**：优先运行项目 `typecheck` / `test` 脚本，并保留客观测试输出作为回执依据。

## 验收清单
- [ ] 所有目标文件改动符合执行规范
- [ ] 无遗留调试日志或类型逃逸 (`any`)
- [ ] 验证命令执行通过或给出明确诊断"#,
    },
];

/// The in-place upgrade of an existing `superpowers.md` / `superpowers-worker.md`: the legacy
/// planning skill is rewritten, and either one without the no-answer-documents rule gets it
/// appended. `None` leaves the file alone.
pub fn upgrade(item: &DefaultSkill, path: &Path) -> Option<String> {
    if item.filename != "superpowers.md" && item.filename != "superpowers-worker.md" {
        return None;
    }
    let current = std::fs::read_to_string(path).ok()?;
    let has_scope = current.lines().any(|line| {
        let lower = line.to_lowercase();
        lower.strip_prefix("scope").is_some_and(|rest| rest.trim_start().starts_with(':'))
    });
    if item.filename == "superpowers.md" && current.contains(LEGACY_SUPERPOWERS_HEADING) && !has_scope {
        let legacy = super::parse_front_matter(&current, item.name);
        let triggers: Vec<String> = item.triggers.iter().map(|s| s.to_string()).collect();
        return Some(super::serialize(&super::Fields {
            name: item.name,
            description: item.description,
            triggers: &triggers,
            enabled: legacy.enabled,
            prerequisite: legacy.prerequisite,
            scope: "supervisor",
            body: item.body,
        }));
    }
    if !current.contains("禁止自动落盘回答") && (current.contains("Superpowers") || current.contains("前置")) {
        let rule = if item.filename == "superpowers.md" {
            "\n- [ ] 禁止自动落盘回答/总结文档：除非用户明确要求写文档并指定路径，否则严禁将回答、分析记录或汇报写为新建的 `.md`/`.txt` 文件，直接通过响应流返回"
        } else {
            "\n- [ ] 禁止自动落盘回答/总结文档：除非用户或任务目标文件明确要求创建文档，否则严禁将对话回答、分析过程、执行汇报另存为工作区中的 `.md`/`.txt` 占用空间文档，直接输出到回复文本即可"
        };
        return Some(format!("{}{rule}\n", current.trim_end()));
    }
    None
}
