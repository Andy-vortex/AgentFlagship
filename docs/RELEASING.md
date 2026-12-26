# 发布清单：正式版从 v1.6.3 起

> **本 fork 说明：** 这是上游的发布流程，`scripts/release.mjs` 里写死的仓库是上游 `19871017/AgentFlagship`（第 10 行），不能直接用于本 fork。本 fork 目前没有发布流程，也没有发布安装包。
>
> **Fork note:** this is upstream’s release process; `scripts/release.mjs` targets upstream `19871017/AgentFlagship` (line 10) and cannot be used for this fork as is. The fork has no release process and has published no installers so far.

> **上游声明：v2.0.0 是最终开源版。** 以下清单保留供复核。最终版须在同一提交、全新临时仓库中以预置判定器完成 R1–R10 真实演练并逐题举证。提交发生变化，十题全部重跑；不得复用其他提交的测试、安装包或 CI。全量回归和双平台 CI 未通过，不打标签、不创建草稿、不发布。发布后仅本地自用。

- [ ] 在干净分支同步根包、desktop、shared、ui 的 `package.json` 和 `crates/kernel/Cargo.toml` 的版本，更新 README.md、README.en.md 的标题、版本说明链接、校验示例和下载直链、CHANGELOG 和 docs/releases 下的版本说明。运行 `pnpm install --frozen-lockfile`，依次执行 `pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build`。核对版本说明和 MIT / 第三方声明。
- [ ] Apple Silicon 真机上执行 `pnpm --filter @agent-office/desktop test:mac-image`。隔离验证 Electron 启动与刷新、浏览器断线恢复；自有凭据的真实 CLI 仅在本地合成项目运行，不把用户数据放入 CI。
- [ ] 提交，执行 `pnpm package:mac`、`pnpm verify:mac` 和 `node scripts/release.mjs prepare`。检查实际镜像中版本、提交、通道、只读挂载、临时安装及历史库恢复；校验文件位于 packages/desktop/release/SHA256SUMS。只做 ad hoc 签名，不做付费公证。
- [ ] 先推送候选分支，核实同一 SHA 的 CI 全部成功，并在它上面手动运行一次 `CI`、看到 `macos` 任务跑完并通过（推送的 CI 不含 macOS：`gh workflow run ci.yml --ref <分支> -f macos=self-hosted`）、基线仍一致，才快进推送 main。main 同一提交的 CI 再次通过后在**同一提交**创建并推送附注标签。用正常的 gh 登录环境执行以下命令，不在隔离测试 HOME 下发布。

```sh
node scripts/release.mjs draft    # 不覆盖已有 Release，核对 GitHub 的两个远端摘要
node scripts/release.mjs publish  # 仅发布校验通过的草稿，设为 latest，重新下载比对
node scripts/release.mjs verify   # 只读复验；网络中断先确认发布状态，不重复发布
node scripts/release.mjs audit    # 分页比对所有远端标签和已公开 Release
```

`draft`、`publish`、`verify` 都先查这个提交的两轮 CI：推送到 main 的那一轮，和一轮手动触发的。手动那一轮要整轮成功，而且其中的 `macos` 任务真的跑过并通过（机型不限，在哪个分支上触发都行）。没有、失败、被取消、还没跑完，或者 `macos` 被略过，都会拒绝，并写明缺什么、怎么补。

- [ ] 验证 README 两个下载链接（应用里已没有检查更新功能，不用验证这一项）。若失败，停止推进；草稿不合格不得公开，不覆盖同名资产。不得覆盖已公开资产或移动旧标签。旧版缺失的历史记录仅补标为源码归档，不伪造安装包、签名或验收；归档不设 latest。回退前关闭程序并恢复匹配的备份。
