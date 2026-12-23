# 团队模板：复用分工，不复用授权

在一张含可执行任务的待确认方案卡展开「团队模板」。先核对目录、当前主控、项目允许的检查。模板只作用于这一轮；另一个项目即便装有同名成员，也必须重新校验。无审批的自动派工不套用本功能。

| 预设 | 执行与复核 | 最低检查 |
| --- | --- | --- |
| 单人快速修复 | 一名执行者处理全部任务；独立主控复核仍保留 | test |
| 双成员评审 | 一名执行者与当前主控分工，不让执行者自审 | test + typecheck |
| 多成员并行开发 | 最多三名预置执行者，按匹配角色均衡分配，主控独立复核 | test + build |

1. 点击预设即预览本轮分工，不会派发。默认顺序按可用 CLI 标识排列，不代表实绩排名。要更换成员或收窄角色，编辑后点「校验并套用」。按角色顺序选择首个匹配者；均衡模式优先选择已分配任务较少的匹配者，同数按模板次序。任务依赖、文件范围、全局槽位和并发上限仍生效。没有两项独立就绪任务时，选择并行也不保证并发。
2. 对照每项同项目、同角色首次回传数/任务数。少于 5 项不推荐；其余沿用派工建议门槛（首次回传率至少 80%，有可比第二名时至少领先 10 个百分点）。没达到门槛时可以手动选择，但不会将配置包装成系统推荐。回传不等于验收或合入。
3. 导出已通过校验的 JSON，另一个会话可导入。未确认的编辑仅在卡片上临时保留，跨会话复用请显式导出。导入不会调用 CLI。名称是用户填写的文本，分享前自行检查。模板不带项目目录、历史统计、凭据、授权或脚本内容。
4. 点击原有的确认派发按钮才生效。派发前会重算可用成员、历史证据、方案版本和授权；失效需重新预览，不自动换人。模板不与单独改派叠加。所有模式均执行本项目原有的已授权检查；模板只能要求其中的最小集合，不能增加授权也不会取消其他检查。授权被撤销会阻止验收。

## 可移植 JSON 示例

以下示例需要安装 Codex，且当前主控不是 Codex。文件最大 16 KiB；成员 ID 必须已有工作区适配并在当前可用名单内。角色为 implement、design、docs、verify 或 other（未标注），模式 solo、pair 或 parallel，路由 by-role 或 balanced。单人和双成员评审各一名执行成员，并行模式可导入 2–6 名执行成员。拒绝重复成员、重复角色、未知字段、关闭独立复核、未授权检查、无匹配角色等情况。

~~~json
{
  "schema": "agentflagship-team-v1",
  "name": "预约快速修复",
  "mode": "solo",
  "members": [{"id":"codex","roles":["design","implement","verify","docs","other"]}],
  "routing": "by-role",
  "acceptance": {"independent":true,"checks":["test"]}
}
~~~

## 复验与降级

执行 `node scripts/kernel-rs.mjs --only flow-team.test.ts`。真实 Git/SQLite，模型为替身；断言成员锁定、双击幂等、执行文件和复核、重启回读。pnpm build 后可用安装了 Chrome 和 Playwright 的 Python 执行 python3 scripts/verify-team-browser.py /tmp/af-team-proof；预览使用真实内核与合成项目，拦截最终批准请求核对载荷，不执行外部模型。真实 CLI 独立用例在隔离仓库用单人模板锁定 Codex 返回指定文本，由测试夹具写入，Claude 对候选复核；不是自由编程能力评测。

团队模板本身没有数据库结构变更。当前的数据库结构版本和降级办法见 [运行手册](./OPERATIONS.md#升级自动备份与回退)。升级前退出并保留 v1.7.0 应用和整个 ~/.agenthub/，独立保存 Git 及未提交数据。降级前退出，另存新版数据后还原配套旧副本和旧应用；不要混用不同版本快照的 WAL/SHM。详见 [工作台数据说明](./workbench.md)。

## English

Open Team Templates on a pending plan. Quick fix uses one worker and test; paired review requires a separate supervisor plus test and typecheck; parallel development balances eligible roles and requires test and build. Every mode keeps independent review and all existing project checks. Templates never grant permissions. A preset is not a recommendation: below five same-role observations no recommendation is made. The original approval button is still required. Export the validated template to reuse it; edits are temporary. Import rejects unknown fields, invalid roles, unavailable workers and unauthorized checks. JSON is limited to 16 KiB. Team templates add no schema change of their own; see [Operations](./OPERATIONS.md#english) for the current schema version before downgrading. Before an upgrade, quit, back up the entire data directory and preserve both app versions. To downgrade, save the current data separately and restore the matching v1.7.0 backup.
