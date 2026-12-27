# 贡献指南 · Contributing

本仓库是 AgentFlagship 的维护 fork（见 [维护说明](./MAINTAINERS.md)），接受改动。每个 PR 都由维护者 `@Andy-vortex` 审阅后才合入。安全问题请走 [安全报告](./SECURITY.md)，不要提交公开复现。

请从一个可复现的问题开始：在哪一步、预期发生什么、实际发生什么？尽量用 [最后一席](./examples/last-seat/README.md) 的副本或其他合成项目，不要用真实客户项目。

## 怎么提交改动

- **一个 PR 只做一件事**，拆成小的提交，每个提交说清楚为什么改。不要顺带重排无关文件。
- **行为修复先写一个失败的测试**，再改代码；重构前先在原实现上运行特征测试。沿用项目现有的测试方式（Rust 内核用 `cargo test`，黑盒与脚本测试用 `node:test` 经 `tsx` 运行，真实 Git 工作树、临时目录和临时数据库），不引入新的测试框架。参见 [模块划分](./docs/ARCHITECTURE.md)。
- **不要绕过检查**：不要为了通过而放宽预算、授权、合入检查或 lint 告警上限（见 [CI 检查说明](./docs/CI-GATES.md)）。
- **PR 描述按模板的三个标题写**：「改动目的与范围」「验证证据」「风险与恢复」（`.github/pull_request_template.md`）。
- **写明只在哪个系统上验证过。** CI 每次推送和 PR 在 Linux、Windows 上跑，macOS 要维护者手动触发；界面、桌面外壳和真实 CLI 只能在本机验证；列出你没测过的系统和场景。明确区分模拟数据、真实 CLI 运行和未验证项。
- **不要把秘密或私人信息放进 PR**：API Key、配对凭据、数据库、未处理的日志、本机路径、私有代码、安装包都不要提交或贴出。界面改动附处理过的前后截图。
- 引入第三方素材时写明来源和许可，并更新 [第三方内容说明](./THIRD-PARTY-NOTICES.md)。

## 本地检查

工具版本：Node.js 24.18.0（`.node-version`，CI 也用它；`package.json` 的 `engines` 另允许 22.13 以上的 22.x），pnpm 12.16.1（`package.json` 的 `packageManager`），Rust（版本见 `rust-toolchain.toml`），以及 Git。在仓库根目录依次运行，和 CI 的步骤一致：

```sh
pnpm install --frozen-lockfile
pnpm lint
pnpm typecheck
pnpm test
pnpm build
```

- `pnpm test` 已包含内核契约漂移检查与各包单元测试（需要已编译的 Rust 内核 release 二进制 `cargo build --release -p agentflagship-kernel`）。完整的黑盒内核一致性测试默认针对 Rust 内核，通过 `pnpm test:kernel-rs` 或 `pnpm test:conformance` 单独运行（CI 由 `rust-kernel-conformance` job 覆盖）。默认测试不需要模型凭据，也不运行真实 CLI。
- 改了内核路由或返回类型后，需同步更新手工维护的 `docs/kernel-contract/openapi.yaml`；改了 WebSocket 协议类型后，按 [契约 README](./docs/kernel-contract/README.md#files) 运行 `node --experimental-strip-types scripts/contract/generate.mts --write` 重新生成 WS schema，不要手改生成文件。
- **需要时才运行**（不在 `pnpm test` 里）：
  - 内核基准测试：`pnpm --filter @agent-office/kernel-conformance bench --out <输出路径，不带扩展名>`。
  - 用一致性测试检查另一个内核程序：`AO_KERNEL_CMD='["/path/to/kernel"]' pnpm --filter @agent-office/kernel-conformance test`。
  - macOS：`pnpm --filter @agent-office/desktop test:mac-image`（CI 只在 macOS 上跑这一步）。
  - 界面：装有 Chrome 和 Python Playwright 时，`pnpm build` 后运行 `python3 scripts/verify-delivery-browser.py <输出目录>`。
- 真实 CLI 可能收费，只在得到授权的隔离项目里运行。

发布由维护者按 [发布清单](./docs/RELEASING.md) 单独处理。项目代码按 [MIT](./LICENSE) 许可。

## English

This fork accepts changes; every pull request is reviewed by the maintainer, `@Andy-vortex`, before merge. Keep commits small and one purpose per pull request. For a behaviour fix, add a failing test first, using the existing `cargo test` (Rust kernel) and `node:test` (black-box and scripts) styles with real Git worktrees and temporary directories. Fill in the pull request template's three headings (purpose and scope, verification evidence, risk and recovery). Use Node.js 24.18.0, pnpm 12.16.1 and Rust (pinned in `rust-toolchain.toml`) and run `pnpm install --frozen-lockfile`, `pnpm lint`, `pnpm typecheck`, `pnpm test` and `pnpm build`, as CI does on Linux and Windows for every push and pull request (macOS runs only when a maintainer starts CI by hand); `pnpm test` already includes the kernel contract drift guard and requires a release build of the default Rust kernel (`cargo build --release -p agentflagship-kernel`), while the full black-box conformance suite (`pnpm test:kernel-rs` / `pnpm test:conformance`, defaulting to Rust) runs in the `rust-kernel-conformance` CI job and the benchmark (`pnpm --filter @agent-office/kernel-conformance bench --out <path>`) is opt-in. State which OS you verified on and what you did not test. Never put secrets, databases, raw logs, private paths, private code or binaries in a pull request. Report security issues privately as described in the security policy, and record the origin and licence of any third-party asset in `THIRD-PARTY-NOTICES.md`.
