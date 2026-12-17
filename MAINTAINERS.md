# 维护说明 · Maintainers

本仓库 `Andy-vortex/AgentFlagship` 是 AgentFlagship 的维护 fork，由 `@Andy-vortex` 维护。

## “维护”在这里指什么

- 本 fork 的 `main` 分支接收安全修复。
- 每个改动都由维护者审阅后才合入，包括维护者以外的人提交的改动（`.github/CODEOWNERS`）。
- 本 fork 正在做较大的改造：安全修复、分阶段用 Rust 内核替换现有内核、重做界面。进度和计划见下方“路线”。
- 个人维护，不承诺固定响应时限。

## 和上游的关系

- 上游 `19871017/AgentFlagship` 停在 v2.0.0，不再公开维护。上游的版权声明和 MIT 许可保持不变（[`LICENSE`](./LICENSE)）。
- 本 fork 的问题、修复请求和安全报告都提到本 fork，不要找上游：上游不处理本 fork 的代码。
- 上游发布的 v2.0.0 安装包不含本 fork 的修复。本 fork 目前没有发布安装包。

## 去哪里

- 使用问题和功能建议：本仓库的 Issues。
- 安全问题：按 [`SECURITY.md`](./SECURITY.md) 私下报告。
- 想提交改动：先读 [`CONTRIBUTING.md`](./CONTRIBUTING.md)。

## 路线

这是本 fork 的计划，不是已完成的功能：

- **Rust 内核**：进行中。第 1 阶段已完成：内核接口写成契约（[`docs/kernel-contract/`](./docs/kernel-contract/README.md)），并有一套只从外部检查内核的测试（`packages/kernel-conformance`）。之后由 Rust 内核按同一接口分阶段替换现有的 TypeScript 内核；替换完成前，现有内核继续使用。
- **界面**：计划整体重做，包括 3D 办公室。

## English

This repository, `Andy-vortex/AgentFlagship`, is the maintained fork of AgentFlagship, maintained by `@Andy-vortex`. Maintained here means: security fixes land on the fork's `main` branch, and every change is reviewed by the maintainer before merge. It is a personal project without a fixed response time. Upstream `19871017/AgentFlagship` is frozen at v2.0.0 and is not the place for problems with this fork; upstream's v2.0.0 installers do not contain the fork's fixes, and the fork has published no installers yet. Roadmap: a Rust kernel behind the same interface is in progress (stage 1, the interface contract and the black-box conformance suite, is done); a rebuilt interface, including the 3D office, is planned.
