# CI 检查与安全门禁（维护说明）

本文说明仓库里每一道自动检查做什么、失败了怎么处理，以及哪些开关只有仓库所有者能在 GitHub 设置里打开。

## 每道检查做什么

| 检查 | 文件 | 什么时候跑 | 做什么 |
| --- | --- | --- | --- |
| 主流程 | `.github/workflows/ci.yml` | 每次推送、每个 PR、手动 | 在 Linux、macOS、Windows 三台机器上依次跑 `pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build`。macOS 额外跑一次磁盘镜像安装演练（只有 macOS 有这一步）。 |
| 依赖审计 | `.github/workflows/security.yml` 里的 `dependency-audit` | 推送到 main、每个 PR、每周一、手动 | 运行 `pnpm audit`，再用 `scripts/audit-gate.mjs` 判断：出现不在白名单里的高危或严重漏洞就失败；中低危只列出，不拦。 |
| 密钥扫描 | `security.yml` 里的 `secret-scan` | 同上 | 用 gitleaks 扫描本次提交（定时和手动时扫全部历史），发现疑似密钥就失败。 |
| 静态安全扫描 | `.github/workflows/codeql.yml` | 推送到 main、每个 PR、每周三、手动 | 用 CodeQL 分析 JavaScript / TypeScript 代码，结果显示在仓库的 Security 页面。 |
| 依赖更新 | `.github/dependabot.yml` | 每周 | 为 npm 依赖和 GitHub Actions 自动开更新 PR，小版本合并成一组，最多同时 5 个。 |

所有工作流默认只有读权限，只有 CodeQL 额外拿到“写入安全结果”的权限。

## Lint 规则与告警上限

- `pnpm lint` 实际运行 `scripts/lint-budget.mjs`，检查范围是整个仓库：源码、测试和脚本都算。
- 已启用 ESLint 推荐规则、typescript-eslint 推荐规则、React Hooks 规则和无障碍（jsx-a11y）规则。
- 界面代码正在单独重做，里面已有的 Hooks 和无障碍问题暂时只算告警。每条规则的告警数量记录在 `scripts/lint-budget.json`。
  - 任何错误，或某条规则的告警数超过记录的数字，`pnpm lint` 就失败。问题只能变少，不能变多。
  - 修掉一些告警后，运行 `node scripts/lint-budget.mjs --write` 把更小的数字记下来，和修改一起提交。
  - 不要为了通过检查把数字改大；评审时注意这个文件的变化。

## 依赖审计白名单

`scripts/audit-allowlist.json` 里每一条都必须写明：漏洞编号（GHSA）、包名、原因和到期日。

- 到期后这一条自动失效，检查会失败，提醒重新评估。
- 漏洞修好、不再出现时，检查会提示删除这一条。
- 目前只有一条：zod 3 的高危问题，修复只在 zod 4，需要和 ai SDK 一起升级，单独处理，暂定到 2027-03-31。

## 只有仓库所有者能打开的开关

以下设置在 GitHub 仓库的 Settings 里，代码改不了，需要所有者手动打开：

1. **在 fork 上启用 Actions**：fork 默认不运行工作流。打开仓库的 Actions 页面，点“I understand my workflows, go ahead and enable them”。定时任务（每周的审计和 CodeQL）在 fork 上也需要单独确认启用。
2. **Dependabot 提醒和安全更新**：Settings → Code security → 打开 Dependabot alerts 和 Dependabot security updates。`dependabot.yml` 只管定期更新，不打开这里就收不到漏洞提醒。
3. **密钥扫描**：Settings → Code security → 打开 Secret scanning（公开仓库免费），建议同时打开 Push protection，推送含密钥的提交时直接拦下。这和工作流里的 gitleaks 互为补充。
4. **CodeQL 结果**：公开仓库可直接使用。如果 Settings → Code security 里已经开了 CodeQL 的“默认设置”，要么关掉默认设置，要么删掉 `codeql.yml`，两者同时存在时上传会冲突。
5. **分支保护**：Settings → Branches 给 main 加规则，把 `CI`、`Security`、`CodeQL` 设为合并前必须通过。
6. **Actions 版本固定**：新加的第三方 Action（`github/codeql-action`、`gitleaks/gitleaks-action`）目前按大版本标签引用，建议所有者核对后改成固定的提交哈希，和 `ci.yml` 现有写法一致。

## 注意

- 这些工作流在写好时还没有在 GitHub 上真正跑过，第一次运行时请留意结果。
- Windows 和 macOS 上的测试是否全部通过，要以第一次 CI 结果和真机实测为准。
