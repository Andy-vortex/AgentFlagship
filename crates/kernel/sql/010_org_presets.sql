-- The five preset positions of version 10, assigned to nobody. ?1 is the time of the upgrade.
-- packages/ui/test/org-migration.test.ts keeps them equal to packages/ui/src/org/fixture.ts.
INSERT INTO org_positions (id, name, rank, badge, sort_order, grants_json, duties_json, is_preset, created_at, updated_at) VALUES
('pos.chairman', '董事长', 1, 'gold', 0,
 '{"canSupervise":true,"canReview":true,"canWrite":true,"roles":["design","implement","verify","docs"],"autoDispatch":true,"advisable":true,"mentionable":true,"mcpDispatchable":true,"recoveryPickable":true,"writeScope":[],"timeLimitSecs":null,"maxTasksPerRun":null,"maxAttempts":null}',
 '{"summary":"公司的最终决定人（默认就是你）","items":["批准方案、授权命令和插件只能由你本人操作"],"focusRoles":[],"tags":["决策"]}', 1, ?1, ?1),
('pos.gm', '总经理', 2, 'purple', 1,
 '{"canSupervise":true,"canReview":true,"canWrite":false,"roles":["design","implement","verify","docs"],"autoDispatch":true,"advisable":true,"mentionable":true,"mcpDispatchable":true,"recoveryPickable":true,"writeScope":[],"timeLimitSecs":null,"maxTasksPerRun":null,"maxAttempts":null}',
 '{"summary":"统筹全局，出方案并复核交付","items":["把需求拆成任务并派给合适的成员","复核每一轮交付，不通过就要求返工"],"focusRoles":["design","verify"],"tags":["统筹","复核"]}', 1, ?1, ?1),
('pos.director', '总监', 3, 'blue', 2,
 '{"canSupervise":true,"canReview":true,"canWrite":true,"roles":["design","verify"],"autoDispatch":true,"advisable":true,"mentionable":true,"mcpDispatchable":true,"recoveryPickable":true,"writeScope":[],"timeLimitSecs":null,"maxTasksPerRun":null,"maxAttempts":null}',
 '{"summary":"把关某一方向的设计与验证","items":["负责方案设计和验收把关","可以替总经理当主控"],"focusRoles":["design","verify"],"tags":["设计","把关"]}', 1, ?1, ?1),
('pos.manager', '部门经理', 4, 'teal', 3,
 '{"canSupervise":false,"canReview":false,"canWrite":true,"roles":["design","implement","verify","docs"],"autoDispatch":true,"advisable":true,"mentionable":true,"mcpDispatchable":true,"recoveryPickable":true,"writeScope":[],"timeLimitSecs":null,"maxTasksPerRun":4,"maxAttempts":null}',
 '{"summary":"带领本部门完成具体任务","items":["接手本部门的设计、实现、验证和文档任务"],"focusRoles":["implement","verify"],"tags":["带队"]}', 1, ?1, ?1),
('pos.staff', '员工', 5, 'gray', 4,
 '{"canSupervise":false,"canReview":false,"canWrite":true,"roles":["implement","docs"],"autoDispatch":true,"advisable":true,"mentionable":true,"mcpDispatchable":true,"recoveryPickable":true,"writeScope":[],"timeLimitSecs":null,"maxTasksPerRun":null,"maxAttempts":4}',
 '{"summary":"按任务要求完成实现和文档","items":["只改任务写明的文件","完成后说明改了什么"],"focusRoles":["implement","docs"],"tags":["实现","文档"]}', 1, ?1, ?1);
