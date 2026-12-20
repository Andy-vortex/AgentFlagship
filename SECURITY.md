# 安全报告 · Security policy

本仓库是 AgentFlagship 的维护 fork，由 `@Andy-vortex` 维护（见 [维护说明](./MAINTAINERS.md)）。请勿在公开 Issue、PR、讨论或截图中披露安全细节。

## 怎么报告

1. 打开本仓库页面的 **Security** 标签，点 **Report a vulnerability**，通过这个私密入口提交。
2. 如果看不到这个入口：在本仓库的 Issues 新建一条，标题只写「请求安全报告私密渠道」，正文留空。不要附带问题详情、日志、截图或联系方式，等维护者回复私密渠道。
3. 私密渠道确认后，请提供：受影响的提交或分支、系统和架构、影响范围、最小化的合成复现条件和期望行为。不要发送密钥、`secret.key`、配对凭据、历史数据库或他人的项目。

本 fork 的问题请报告到本 fork，不要找上游 `19871017/AgentFlagship`：上游已停止维护，也不处理本 fork 的代码。

## 哪些版本会修

- 只修本 fork 的 `main` 分支。
- 上游发布的 v2.0.0 及更早的安装包不含本 fork 的修复，也不会再更新。本 fork 目前没有发布安装包。

## 其他

- 个人维护，不承诺固定响应时限。修复验证完成后再商定披露时间。
- 怀疑本机受影响时，先停止使用受影响的版本，并保留本地数据的备份（见 [运行手册](./docs/OPERATIONS.md)）。
- 当前的安全边界和已知的剩余风险见 [威胁模型](./docs/THREAT-MODEL.md)。

## English

This repository is the maintained fork of AgentFlagship, maintained by `@Andy-vortex`. Report vulnerabilities privately through this repository's **Security** tab → **Report a vulnerability**. If that entry is not shown, open an issue titled **Private reporting channel requested** with no details, logs, screenshots or personal data, and wait for a private channel. Then share the affected commit or branch, platform, impact and a minimal synthetic reproduction; never send secrets, `secret.key`, pairing data, databases or other people's code. Report fork problems here, not to upstream `19871017/AgentFlagship`, which is no longer maintained. Fixes go to this fork's `main` branch only; upstream's v2.0.0 installers do not receive them, and this fork has published no installers yet. This is a personal project without a fixed response time. See the [threat model](./docs/THREAT-MODEL.md#english) for current boundaries and residual risks.
