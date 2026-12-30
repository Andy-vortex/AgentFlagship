# 一个项目在运行，另一个等你点头

1. 打开项目 A，创建或选择会话。用顶部文件夹打开 B，再点 A 标签。再次选同一目录时返回上次会话；要另开对话，请用「新建会话」。同名目录显示不同的上级路径，完整路径在标签提示和总览里。
2. 「项目总览」包含收起的项目。点「待确认」定位原方案，点「待合入」进入对应回执。它们是跳转，不是授权。核对工作目录、候选 SHA 与验收结果后，才在原会话执行确认。任务回传不等于已合入。
3. 要收起标签，先切到其他项目再点 ×。后台仍按全局可用成员和并发槽位排队，未承诺同一 CLI 同时服务多个项目。「停止」仅作用于当前会话。**删除会话**则会清理会话和草稿，不是收起。
4. 项目以保存的工作目录路径为边界，不按目录名或远端 URL 合并；同一仓库的别名路径不要并行打开。项目用量按匹配会话与路径的交付回执汇总；轮内按调用编号去重。估算、未上报和未定价分开显示，分币种统计已定价部分，不是账单。
5. 标签顺序、每项目最后会话、已同步的输入草稿和已上传附件引用在本机保存。草稿为明文本地记录，不要输入密钥。保存失败会显示重试；有冲突先复制文本再刷新。刚输入但还未写入的文本、上传中的文件、滚动位置和运行中的进程不保证恢复。重启后检查回执与中断现场，不会自动批准或盲目重跑。

## 备份与降级

- 升级前退出所有窗口及内核，另存整个 ~/.agenthub/ 目录（含上传文件、SQLite 文件及其 WAL/SHM）、旧版应用，并单独保护工作项目与未提交改动。保留原件，不直接改动原件。
- 数据库结构需要升级时，内核先用 SQLite VACUUM INTO 在同目录生成 `history.db.schema-v<N>.bak`（N 是升级前的版本），检查 quick_check 后发布，不覆盖已有的备份（内容不同就另存为 `history.db.schema-v<N>.2.bak` 等，数字最大的是最近一次升级前的）；备份失败即停止启动。须预留数据库副本的磁盘空间。这个数据库快照不含上传文件或 Git 项目，不能替代完整备份。旧版程序留下的 `history.db.pre-1.7.0.bak` 只是当时的一次性快照。
- 当前的数据库结构版本和降级办法见 [运行手册](./OPERATIONS.md#升级自动备份与回退)，降级到更早的程序前请先看。多项目功能（v1.7.0）本身不加表、不搬历史，仅在已有 app_settings 中增加 workbench:v1 与按会话的 workbench:draft:v1: 前缀记录，v1.6.6 不读取这些键。
- 保守回退：退出并另存当前完整数据目录，恢复升级前完整副本和 v1.6.6 应用，离线核对会话数、附件与项目 HEAD 后再使用。若只能找回自动快照，在空白测试目录复制为 history.db，配合同期 uploads；不要和不同快照的 WAL/SHM 混用。回退到快照会暂时看不到之后的新记录，务必留存新版目录。不要自动回滚 Git 或覆盖草稿。

## 自测复现

按 README 安装依赖后执行 `node scripts/kernel-rs.mjs --only workbench.test.ts` 与 `node scripts/kernel-rs.mjs --only access.test.ts`。双仓库测试共用一个内核，把两个成员拦在同一同步点后才放行写入同名文件。Git、SQLite、HTTP 和测试脚本真实运行，模型为本地替身。另执行 pnpm build，再用装有 Playwright 和 Chrome 的 Python 运行 python3 scripts/verify-workbench-browser.py /tmp/af-workbench-evidence。该测试用合成待办，实启两次内核、换端口，核对标签、草稿、附件和跳转，不联系外部模型。

## English

Open folders from the top bar; reopening a path selects its last conversation. Use New Session for another conversation in that project. Hide an inactive tab with × without stopping workers. The overview includes hidden projects. A pending item navigates to a plan or receipt; it never approves or merges. Check the path and candidate SHA. Workers and concurrency slots are shared; usage is grouped by session and exact project path, not basename. Do not run the same repository under different aliases. Missing or estimated tokens and unpriced calls are not exact charges.

Quit and copy the entire ~/.agenthub/ folder, the previous app and project files before upgrading. Before it upgrades an existing database the kernel writes and checks `history.db.schema-v<N>.bak`, including committed WAL data but not uploads. See [Operations](./OPERATIONS.md#english) for the current schema version before downgrading. Tab order, recent conversations and saved drafts use additional app_settings keys. Drafts are plaintext. Do not enter secrets. Uploads in progress and unsaved keystrokes may be lost; interrupted workers require review, not automatic replay. To downgrade, quit, preserve the new data separately and restore the complete previous backup with v1.6.6. Never pair an older database with newer WAL/SHM files. Check history, uploads and project HEAD before resuming.
