# CI 检查与安全门禁（维护说明）

本文说明仓库里每一道自动检查做什么、失败了怎么处理，以及哪些开关只有仓库所有者能在 GitHub 设置里打开。

## 每道检查做什么

| 检查 | 文件 | 什么时候跑 | 做什么 |
| --- | --- | --- | --- |
| 主流程 | `.github/workflows/ci.yml`（`verify`） | 每次推送、每个 PR、手动 | 在 Linux、macOS、Windows 三台机器上依次跑 `pnpm lint`、`pnpm typecheck`、`cargo build --release --locked -p agentflagship-kernel`（`pnpm test` 中有脚本测试依赖该二进制）、`pnpm test`、`pnpm build`。macOS 额外跑一次磁盘镜像安装演练（只有 macOS 有这一步）。 |
| Rust 内核 | `ci.yml` 里的 `rust-kernel` | 同上 | 在同样三台机器上安装 `rust-toolchain.toml` 固定的 Rust 版本，依次跑 `cargo fmt --all --check`（格式）、`cargo clippy --locked --all-targets -- -D warnings`、`cargo clippy --locked -p agentflagship-kernel --all-targets --features fault-injection -- -D warnings`（任何告警都算失败）、`cargo test --locked -p agentflagship-kernel`、`cargo test --locked -p agentflagship-kernel --features fault-injection --test fatal_exit`、`cargo test --locked -p contain`（时限 30 分钟）。Windows 上内核测试太慢，拆成 `core`、`local`、`local-runs` 三个任务（任务名如 `rust-kernel (windows-2025, local)`），其余几步只在 `core` 里跑；分片见下文。黑盒接口测试在单独的 `rust-kernel-conformance` job 运行。 |
| Rust 内核接口测试 | `ci.yml` 里的 `rust-kernel-conformance` | 同上 | 在 Linux、macOS、Windows 上编译 Rust 内核发布版并按分片跑 `pnpm test:kernel-rs --shard`（Ubuntu/macOS 为 `1/1`，Windows 拆为 `1/7`–`7/7`；时限 45 分钟，见下文）。 |
| 桌面打包与冒烟 | `ci.yml` 里的 `desktop-package` | 同上 | 在 Linux、macOS、Windows 上构建解包态桌面产物（`package:dir`），运行 `verify-packaged-kernel` 校验随包 Rust 内核，再运行 `verify-packaged-app` 做解包后启动冒烟（时限 30 分钟）；冒烟结尾会打印启动用时和目录大小，只供参考，不影响结论。 |
| 3D 办公桌与浏览器校验 | `ci.yml` 里的 `verify-desk-browser` | 同上 | 在 Ubuntu 上先编译 Rust 内核发布版与界面、运行 `scripts/delivery-fixture.test.mjs` 夹具自检，再以真实 Chrome 对隔离 Rust 夹具内核运行 9 项浏览器校验：3D 办公桌（`verify-desk-browser.py`）、错误页（`verify-errors-browser.py`）、小世界/重命名（`verify-world-browser.py`），以及交付 / 团队 / 历史 / 重连恢复 / 工作台 / 插件流程（`verify-delivery-browser.py`、`verify-team-browser.py`、`verify-history-browser.py`、`verify-rc-browser.py`、`verify-workbench-browser.py`、`verify-plugins-browser.py`）（时限 30 分钟）。 |
| 办公室气泡与代码改动着色 | `ci.yml` 里的 `verify-view-browser` | 同上 | 环境同上一行，另起一个任务并行跑：`verify-office3d-bubbles.py`（3D 办公室的气泡、心情和午休标记）和 `verify-diff-highlight.py`（检查器里带颜色的代码改动，在内核真实的内容安全策略下）。时限 30 分钟。 |
| 3D 办公室渲染预算 | `ci.yml` 里的 `verify-office3d-perf` | 同上 | 在 Ubuntu 上编译 Rust 内核发布版与界面，用真实 Chrome 跑 `verify-office3d-perf.mjs`：绘制次数、三角形、几何体、贴图、着色器程序和贴图字节数不得超过 `scripts/office3d-budget.json` 的上限，只计数、不看帧率。时限 45 分钟：2026-12-22 实测脚本约 19.5 分钟，加准备共约 22 分钟，留一倍余量。 |
| 依赖审计 | `.github/workflows/security.yml` 里的 `dependency-audit` | 推送到 main、每个 PR、每周一、手动 | 运行 `pnpm audit --json`，再用 `scripts/audit-gate.mjs` 判断：出现没有被白名单覆盖的高危（high）或严重（critical）漏洞就失败；中低危只列出，不拦。 |
| Rust 依赖审计 | `security.yml` 里的 `rust-advisories` | 推送到 main、每个 PR、每周一、手动 | 安装固定版本的 cargo-audit（0.23.0，带 `--locked`），对照 RustSec 漏洞库检查 `Cargo.lock`；有漏洞或警告（例如依赖已停止维护）就失败。目前没有白名单。 |
| 密钥扫描 | `security.yml` 里的 `secret-scan` | 同上 | 用 gitleaks 扫描本次推送或 PR 的提交（定时和手动时扫全部历史），发现疑似密钥就失败。 |
| 静态安全扫描 | `.github/workflows/codeql.yml` | 推送到 main、每个 PR、每周三、手动 | 用 CodeQL（`security-extended` 查询集）分析 JavaScript / TypeScript 代码，结果显示在仓库的 Security 页面。 |
| 性能取数（不是检查） | `.github/workflows/baseline.yml` | 只在推送名字以 `baseline/` 开头的分支时、或手动 | 在三台机器上把解包后的桌面应用启动三次，打印启动各段用时、空闲一分钟后的内存和安装目录大小，再跑一遍内核 bench，结果存成构建产物。只量数，不设门槛，别的检查不依赖它。 |
| 依赖更新 | `.github/dependabot.yml` | 每周 | 为 npm 依赖和 GitHub Actions 自动开更新 PR，小版本合并成一组。每个生态最多同时开 2 个（每个 PR 都会跑完整 CI，包括最紧张的 macOS）。 |

所有工作流默认只有读权限，只有 CodeQL 额外拿到“写入安全结果”的权限。

所有用到的 Action 都按完整的提交哈希固定，后面的注释写着对应的版本号（例如 `# v3.0.0`）。升级时由 Dependabot 开 PR，哈希和注释一起改；手动改时用 `gh api repos/<owner>/<repo>/git/ref/tags/<tag>` 查哈希（annotated tag 要再查一层 `git/tags/<sha>`），不要凭记忆写。

## Lint 规则与告警上限

- `pnpm lint` 实际运行 `scripts/lint-budget.mjs`，检查范围是整个仓库：源码、测试和脚本都算。
- 已启用 ESLint 推荐规则、typescript-eslint 推荐规则、React Hooks 规则和无障碍（jsx-a11y）规则。
- `no-control-regex` 只在少数确实要匹配控制字符的文件里关掉（剥离终端转义码、拒绝路径里的控制字符），名单在 `eslint.config.mjs` 的 `controlCharacterFiles`。其他文件仍然检查；只有同样的理由才能往名单里加文件。
- 界面源码里不许用 `dangerouslySetInnerHTML`（`no-restricted-syntax`，报 error）：模型输出、仓库内容和内核返回的文字一律当文字显示。
- 界面代码里已有的 Hooks 和无障碍问题暂时只算告警。每条规则的告警上限记录在 `scripts/lint-budget.json`。
  - 任何错误，或某条规则的告警数超过记录的上限（没列出的规则上限是 0），`pnpm lint` 就失败。问题只能变少，不能变多。
  - 修掉一些告警后，运行 `node scripts/lint-budget.mjs --write` 把更小的数字记下来，和修改一起提交。
  - 不要为了通过检查把数字改大；评审时注意这个文件的变化。
  - `lint-budget.json` 读不到、不是合法 JSON、或里面的数字不是非负整数时，检查直接失败，不会“没有上限就放行”。

### 失败了怎么办

- 报 error：按提示修代码。新规则合入后，其他分支 rebase 到 main 时先在本机跑一次 `pnpm lint`。
- 报某条规则超上限：修掉新增的告警，不要调高上限。

## Rust 内核的接口测试

- `pnpm test:kernel-rs` 不在 `pnpm test` 里，单独运行。它先编译 Rust 内核发布版，再逐个运行 `packages/kernel-conformance/test/` 下的所有接口测试文件（每文件均有超时保护，CI 用 `--shard` 分片并行）。
- Rust 内核自己的测试在 Windows 上的分片只写在 `scripts/kernel-unit.mjs` 的 `SHARDS` 里，`ci.yml` 只写分片的名字。Linux 任务用 `node scripts/kernel-unit.mjs --check`、每个 Windows 分片在开跑前，都会拿 `cargo test -- --list` 的结果核对：每条测试恰好属于一片，`ci.yml` 里每片恰好一个任务，否则失败。新加顶层模块时，把它写进 `SHARDS` 里的一片；没写时测试仍会在 `core` 里跑，但这道检查会失败。
- 所有测试文件必须全部通过（平台专属用例按平台规则跳过）。
- 本地运行需要先装好 Rust（版本见 `rust-toolchain.toml`）。

## 依赖审计与白名单

`scripts/audit-gate.mjs` 读 `pnpm audit --json` 的输出（pnpm 12 的格式：`advisories` 下每条有 `github_advisory_id`、`module_name`、`severity`），按下面的规则判断：

- 中危、低危：只在输出里列出（`below gate:`），不失败。
- 高危、严重：必须被 `scripts/audit-allowlist.json` 里的一条覆盖，否则失败（`FAIL: new ...`）。“覆盖”要同时满足：
  1. GHSA 编号相同；
  2. 包名相同（`package` 等于报告里的 `module_name`）；
  3. 报告里的严重度不高于白名单记的严重度。白名单记的是 high、实际变成 critical，就不再放行，要重新评估后改条目；
  4. 还没过期。
- 审计输出不是报告（比如 registry 出错时的错误 JSON）、文件读不到或不是合法 JSON、白名单读不到或格式不对：一律失败，不会放行。

### 白名单怎么写

每一条都必须有：

| 字段 | 要求 |
| --- | --- |
| `id` | GHSA 编号，例如 `GHSA-mrhx-c7xc-m3w5` |
| `package` | 受影响的包名，和 `pnpm audit` 报的 `module_name` 一致 |
| `severity` | `high` 或 `critical`，写评估时的严重度 |
| `reason` | 为什么暂时不能修、什么时候怎么修（至少 20 个字符） |
| `expires` | 到期日，`YYYY-MM-DD`，必须是真实存在的日期 |

### 到期

- 到期日当天仍然放行，第二天起这一条失效，所有 PR 和每周定时运行都会失败。日期按日历日比较（UTC），不是按字符串比较。
- 到期前 30 天起，每次运行都会在输出里打出 `WARNING: allowlist entry expiring soon: ...`，并在 GitHub 运行摘要页上显示一条警告（`::warning::`），但不失败。看到警告就该处理：升级修掉，或者重新评估后把到期日往后改，并在 `reason` 里写明新的判断。
- 漏洞修好、不再出现时，检查会提示 `allowlist entry no longer reported, remove it`，把这一条删掉。
- 目前只有一条：zod 3 的高危问题（GHSA-mrhx-c7xc-m3w5），修复只在 zod 4，需要和 ai SDK 一起升级，单独处理，到期日 2027-03-31（2027-03-01 起开始警告）。

### 本机怎么跑

```
pnpm audit --json > audit.json      # 有任何漏洞时这一步退出码非 0，正常
node scripts/audit-gate.mjs audit.json
```

`--allowlist <文件>` 和 `--today YYYY-MM-DD` 只用于测试。

## 密钥扫描误报

- 推送和 PR 只扫本次的提交；定时和手动运行扫 fork 上所有分支的全部历史，所以别的分支里的问题也会让它失败。
- 失败时先看日志里的 `File`、`Line`、`Commit`：确实是真密钥，就立即作废那个密钥，再处理历史；确认不是密钥（测试里编的样例值等），就把日志里的 `Fingerprint` 加进仓库根目录的 `.gitleaksignore`，上面一行写明理由。
- 指纹里带提交号：同一处内容被 rebase 或 cherry-pick 成新提交后，要为新提交再加一行。
- 现有的三条：RFC 6455 的 WebSocket 示例握手密钥（两处测试），和 Rust 日志脱敏测试里编造的密钥样子的字符串。

## 只有仓库所有者能打开的开关

以下设置在 GitHub 仓库的 Settings 里，代码改不了，需要所有者手动打开：

1. **在 fork 上启用 Actions**：fork 默认不运行工作流。打开仓库的 Actions 页面，点“I understand my workflows, go ahead and enable them”。定时任务（每周的审计和 CodeQL）在 fork 上也需要单独确认启用。
2. **Dependabot 提醒和安全更新**：Settings → Code security → 打开 Dependabot alerts 和 Dependabot security updates。`dependabot.yml` 只管定期更新，不打开这里就收不到漏洞提醒。fork 上 Dependabot 的定期更新默认也是关的，需要所有者打开。
3. **密钥扫描**：Settings → Code security → 打开 Secret scanning（公开仓库免费），建议同时打开 Push protection，推送含密钥的提交时直接拦下。这和工作流里的 gitleaks 互为补充。
4. **gitleaks 许可证**：仓库属于个人账号时不需要；属于组织时 gitleaks-action 要求在仓库 secrets 里配置 `GITLEAKS_LICENSE`，否则 `secret-scan` 会失败。
5. **CodeQL 结果**：公开仓库可直接使用。如果 Settings → Code security 里已经开了 CodeQL 的“默认设置”，要么关掉默认设置，要么删掉 `codeql.yml`，两者同时存在时上传会冲突。
6. **分支保护**：Settings → Branches 给 main 加规则，把 `CI`、`Security`、`CodeQL` 设为合并前必须通过。

## 注意

- `security.yml` 和 `codeql.yml` 只在推送到 main、PR、定时和手动时运行，普通分支推送不会触发。第一次运行时请看一下日志：审计门列出的条目是否和本机一致，gitleaks 有没有新的误报（处理方法见上面“密钥扫描误报”）。
- 每周定时运行失败时，GitHub 只通知仓库所有者。
- CI 里的 macOS 默认是 Intel 机器（`macos-15-intel`），手动运行 `CI` 时可以用 `macos` 输入换成别的；Apple Silicon 不在每次推送的检查里。
