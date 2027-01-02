// What the kernel says in a terminal about a member started without full containment is no part of a report.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createUiVite } from './fixtures/domHarness.ts';

const { load } = await createUiVite();
const { sanitizeSupervisorReport } = await load('/src/components/ChatFormatting.tsx');

test('the lines about a degraded start are not shown as the text of a report', () => {
  const log =
    '\r\n\x1b[33m[降级启动]\x1b[0m 系统没能给它完整的进程收容，这次先这样运行。\r\n登录页写好了。\r\n' +
    '\r\n\x1b[90m[进程退出 code=0]\x1b[0m\r\n\r\n\x1b[33m[降级启动]\x1b[0m 主进程已结束；这次是降级启动的，没能确认它启动的其他进程都退出了。\r\n';
  assert.equal(sanitizeSupervisorReport(log), '登录页写好了。');
});
