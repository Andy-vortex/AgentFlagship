// The organization page's draft and wording (block R12): components/org/{orgDraft,orgText}.ts.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { ORG_GRANT_INFO, ORG_LIMITS, ORG_MCP_TOOLS, ORG_NEW_POSITION_GRANTS, ORG_POSITION_ID_PATTERN, ORG_TASK_ROLES } from '@agent-office/shared/org';
import {
  addPosition, applyPreset, assignPosition, canAddPosition, canEnforce, draftAfterSave, draftOf, findingsToAcknowledge, holdersOf, isDirty, isLost, limitsChanged,
  movePosition, needsYes, newPositionId, patchDuties, patchGrants, patchPosition, placeOf, presetLosses, problemsOf, removePosition, requestOf, restrictionCount,
  scopeProblem, toggleRole,
} from '../src/components/org/orgDraft.ts';
import { allowState, allowWords, choices, skillOptions, skillText, toggled } from '../src/components/org/allowList.ts';
import { PAY_TEXT } from '../src/components/org/orgPay.ts';
import { GRANT_TEXT, MCP_TOOL_TEXT, ORG_TEXT, findingText, orgText, ROLE_TEXT, presetWarning } from '../src/components/org/orgText.ts';
import { createHttpOrgAdapter, createUnservedOrgAdapter, setOrgAdapter } from '../src/org/api.ts';
import { FAKE_REFUSAL, createFakeOrg } from '../src/org/fakeServer.ts';
import { useOrgStore } from '../src/org/store.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS, createFixtureOrgSnapshot } from '../src/org/fixture.ts';

const demo = FIXTURE_ORG_DEMO;

test('draft: untouched is clean, spaces at the ends are no change, and the saved data is never touched', () => {
  const before = JSON.stringify(demo);
  const draft = draftOf(demo);
  assert.equal(isDirty(draft, demo), false);
  assert.equal(isDirty(patchPosition(draft, 'pos.gm', { name: ' 总经理 ' }), demo), false);
  assert.equal(isDirty(patchPosition(draft, 'pos.gm', { name: '厂长' }), demo), true);
  draft.positions[0].grants.roles.push('design');
  assert.equal(JSON.stringify(demo), before);
});

test('draft: an ordinary save carries the revision and the enforcement it was given, cleaned text and the order', () => {
  let draft = movePosition(draftOf(demo), 'pos.gm', -1);
  draft = patchDuties(draft, 'pos.gm', { items: ['  看总账 ', '   '] });
  draft = patchGrants(draft, 'pos.gm', { writeScope: ['src/ ', ''] });
  const request = requestOf(draft, false);
  assert.equal(request.revision, demo.revision);
  assert.equal(request.enforced, false);
  assert.equal('acknowledge' in request, false);
  assert.deepEqual(request.positions.slice(0, 2).map((p) => [p.id, p.sortOrder]), [['pos.gm', 0], ['pos.chairman', 1]]);
  assert.deepEqual(request.positions[0].duties.items, ['看总账']);
  assert.deepEqual(request.positions[0].grants.writeScope, ['src/']);
  assert.deepEqual(requestOf(draft, true, [{ code: 'NO_REVIEWER_PATH', digest: 'd1' }]).acknowledge, [{ code: 'NO_REVIEWER_PATH', digest: 'd1' }]);
  assert.equal(movePosition(draft, 'pos.gm', -1), draft, 'the first cannot go up');
});

test('draft: a new position starts as staff, with its own id and name; the limit holds', () => {
  const id = newPositionId();
  assert.match(id, ORG_POSITION_ID_PATTERN);
  let draft = addPosition(draftOf(demo), id);
  assert.deepEqual(draft.positions.at(-1)!.grants, ORG_NEW_POSITION_GRANTS);
  draft = addPosition(draft, newPositionId());
  assert.deepEqual(draft.positions.slice(-2).map((p) => p.name), ['新职位', '新职位 2']);
  assert.deepEqual(problemsOf(draft), []);
  while (canAddPosition(draft)) draft = addPosition(draft, newPositionId());
  assert.equal(draft.positions.length, ORG_LIMITS.positions.max);
  assert.equal(addPosition(draft, newPositionId()), draft);
});

test('draft: deleting a position leaves its holders without one, and the last position stays', () => {
  let draft = draftOf(demo);
  assert.deepEqual(holdersOf(draft, 'pos.manager'), ['codex', 'opencode']);
  draft = removePosition(draft, 'pos.manager');
  assert.equal(draft.members.find((m) => m.agentId === 'codex')!.positionId, null);
  assert.equal(draft.members.length, demo.members.length);
  for (const p of [...draft.positions]) draft = removePosition(draft, p.id);
  assert.equal(draft.positions.length, 1);
});

test('draft: a template replaces positions and rules; people keep a position only if it still exists', () => {
  const small = FIXTURE_ORG_PRESETS.presets.find((p) => p.key === 'small')!;
  const draft = applyPreset(draftOf(demo), small);
  assert.deepEqual(draft.positions.map((p) => p.id), ['pos.chairman', 'pos.gm', 'pos.staff']);
  const held = Object.fromEntries(draft.members.map((m) => [m.agentId, m.positionId]));
  assert.deepEqual([held.claude, held.codex, held.gemini], ['pos.gm', null, 'pos.staff']);
  assert.ok(draft.members.every((m) => m.departmentId === null));
  draft.positions[0].name = 'x';
  assert.notEqual(small.document.positions[0].name, 'x', 'the template itself is copied');
});

test('draft: the question about enforcing follows changes of limits, not of words', () => {
  const draft = draftOf(demo);
  assert.equal(limitsChanged(patchDuties(draft, 'pos.gm', { summary: '换个说法' }), demo), false);
  assert.equal(limitsChanged(patchPosition(draft, 'pos.gm', { name: '厂长', badge: 'red' }), demo), false);
  assert.equal(limitsChanged(patchGrants(draft, 'pos.gm', { canReview: false }), demo), true);
  assert.equal(limitsChanged(assignPosition(draft, 'claude', null), demo), true);
  assert.equal(limitsChanged({ ...draft, rules: { ...draft.rules, reviewerOutranks: true } }, demo), true);
});

test('draft: assigning someone new adds a row, and an empty row is not sent', () => {
  const fresh = createFixtureOrgSnapshot();
  const draft = assignPosition(draftOf(fresh), 'claude', 'pos.gm');
  assert.deepEqual(requestOf(draft, false).members.map((m) => [m.agentId, m.positionId]), [['claude', 'pos.gm']]);
  assert.equal(isDirty(assignPosition(draft, 'claude', null), fresh), false);
});

test('draft: what the service would refuse is named by field', () => {
  const with_ = (patch: Parameters<typeof patchPosition>[2]) => problemsOf(patchPosition(draftOf(demo), 'pos.gm', patch)).map((p) => p.field);
  assert.deepEqual(problemsOf(draftOf(demo)), []);
  assert.deepEqual(with_({ name: ' ' }), ['name']);
  assert.deepEqual(with_({ name: '一二三四五六七八九十一二三' }), ['name']);
  assert.deepEqual(problemsOf(patchPosition(draftOf(demo), 'pos.gm', { name: '员工' })).map((p) => [p.positionId, p.field]), [['pos.gm', 'name'], ['pos.staff', 'name']]);
  const gm = draftOf(demo).positions.find((p) => p.id === 'pos.gm')!;
  assert.deepEqual(with_({ duties: { ...gm.duties, summary: '两\n行', items: ['好', 'x'.repeat(61)] } }), ['summary', 'items.1']);
  assert.deepEqual(with_({ grants: { ...gm.grants, writeScope: ['src/', '../x/'], timeLimitSecs: 29, maxTasksPerRun: 13, maxAttempts: 7 } }),
    ['writeScope', 'timeLimitSecs', 'maxTasksPerRun', 'maxAttempts']);
  const { min, max } = ORG_LIMITS.payMultiplierPct;
  const paying = (pct: number) => { const d = draftOf(demo); return problemsOf({ ...d, positions: d.positions.map((p) => (p.id === 'pos.gm' ? { ...p, payMultiplierPct: pct } : p)) }).map((p) => p.field); };
  for (const bad of [min - 1, max + 1, 0, NaN, 100.5]) assert.deepEqual(paying(bad), ['payMultiplierPct'], `${bad}`);
  for (const good of [min, 100, 101, max]) assert.deepEqual(paying(good), [], `${good}`);
  for (const bad of ['/src/', 'C:/x/', 'src', 'a\\b/', 'a/../b/']) assert.ok(scopeProblem(bad), bad);
  assert.equal(scopeProblem('packages/ui/src/'), null);
});

test('draft: a folder the kernel refuses is refused here (is_write_scope in crates/kernel/src/org/model.rs)', () => {
  for (const bad of ['src//ui/', './src/', 'src/./ui/', 'src/ ui/', 'src/ui /', 'src/a:b/', '//', 'src/../x/']) assert.ok(scopeProblem(bad), bad);
  for (const good of ['src/', ' src/ui/ ', '.github/', 'my docs/a.b/', '文档/']) assert.equal(scopeProblem(good), null, good);
});

test('draft: the kernel\'s path finds the input it is about, or none', () => {
  let draft = draftOf(demo);
  const [, second] = draft.positions;
  draft = patchDuties(draft, second.id, { items: ['', '写周报', ' ', '看总账'] });
  const place = (path: string) => placeOf(draft, path);
  assert.deepEqual(place('positions[1].grants.writeScope[0]'), { positionId: second.id, field: 'writeScope' });
  assert.deepEqual(place('positions[0].name'), { positionId: draft.positions[0].id, field: 'name' });
  assert.deepEqual(place('positions[1].duties.summary'), { positionId: second.id, field: 'summary' });
  assert.deepEqual(place('positions[1].payMultiplierPct'), { positionId: second.id, field: 'payMultiplierPct' });
  assert.deepEqual(place('positions[1].grants.maxAttempts'), { positionId: second.id, field: 'maxAttempts' });
  assert.deepEqual(place('positions[1].duties.items[1]'), { positionId: second.id, field: 'items.3' }, 'blank lines were not sent');
  for (const none of ['positions', 'positions[99].name', 'positions[1].duties.items[2]', 'positions[1].duties.tags[0]', 'members[0].reportsTo', 'departments[0].name', '']) {
    assert.equal(place(none), null, none);
  }
});

test('draft: a refused save keeps the draft, a good one keeps only what was typed meanwhile', async () => {
  const store = () => useOrgStore.getState();
  const http = (status: number, body: unknown) => createHttpOrgAdapter(() => Promise.resolve(new Response(JSON.stringify(body), { status })), true);
  const mine = patchPosition(draftOf(demo), 'pos.gm', { name: '厂长' });
  for (const [adapter, reason, path] of [
    [http(500, { error: 'boom' }), 'failed', undefined],
    [createHttpOrgAdapter(() => Promise.reject(new TypeError('Failed to fetch')), true), 'failed', undefined],
    [createHttpOrgAdapter(createFakeOrg({ mode: 'demo', refusing: true }).fetch, true), 'failed', FAKE_REFUSAL.path],
    [http(409, { error: 'x', code: 'REVISION_CONFLICT' }), 'conflict', undefined],
    [http(409, { error: 'x', code: 'ORG_NOT_READY', diagnostics: [] }), 'notReady', undefined],
    [createUnservedOrgAdapter(), 'unavailable', undefined],
  ] as const) {
    store().reset();
    setOrgAdapter(adapter);
    const outcome = await store().save(requestOf(mine, false));
    assert.equal(!outcome.ok && outcome.reason, reason);
    assert.equal(!outcome.ok && outcome.reason === 'failed' ? outcome.path : undefined, path);
    assert.equal(draftAfterSave(outcome, mine, mine), mine, `${reason}: what was typed stays`);
  }
  store().reset();
  setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true));
  const saved = await store().save(requestOf(mine, false));
  assert.ok(saved.ok);
  assert.equal(draftAfterSave(saved, mine, mine), null);
  const later = patchPosition(mine, 'pos.gm', { name: '厂长二' });
  assert.deepEqual(draftAfterSave(saved, mine, later), { ...later, revision: saved.org.revision, saved: draftOf(saved.org).saved });
  assert.equal(draftOf(saved.org).saved.find((p) => p.id === 'pos.gm')!.name, '厂长');
  // Saving on the page touches the draft in one place only: through draftAfterSave (JSX does not load under node, so read it).
  const tab = readFileSync(new URL('../src/components/org/OrgSettingsTab.tsx', import.meta.url), 'utf8');
  const onSave = tab.slice(tab.indexOf('const onSave ='), tab.indexOf('const onTurn ='));
  assert.deepEqual(onSave.match(/(?:setDraft|useDraftStore\.setState|edit)\(.*/g), ['setDraft(draftAfterSave(outcome, draft, useDraftStore.getState().draft));']);
  setOrgAdapter(null);
  store().reset();
});

test('draft: a template names who loses the position and how many departments go, before it is taken', () => {
  const preset = (key: string) => FIXTURE_ORG_PRESETS.presets.find((p) => p.key === key)!;
  assert.deepEqual(presetLosses(draftOf(demo), preset('small')), { members: ['codex', 'opencode'], departments: demo.departments.length });
  assert.deepEqual(presetLosses(draftOf(createFixtureOrgSnapshot()), preset('small')), { members: [], departments: 0 });
  assert.equal(presetWarning('小团队', ['Codex CLI', 'OpenCode'], 2, false), '换成「小团队」后，Codex CLI、OpenCode 会变成没有职位，2 个部门会去掉。');
  assert.match(presetWarning('小团队', ['Codex CLI'], 0, true), /^换成「小团队」后，Codex CLI 会变成没有职位。没有职位的成员不受职位权限限制。$/);
  assert.doesNotMatch(presetWarning('小团队', [], 1, true), /不受/);
  assert.equal(presetWarning('小团队', [], 0, false), '换成「小团队」后，职位、职责、权限和全公司规则都按模板来，没有人失去职位。');
});

test('draft: roles keep the contract order; the list counts what is limited', () => {
  assert.deepEqual(toggleRole(['implement', 'docs'], 'design'), ['design', 'implement', 'docs']);
  assert.deepEqual(toggleRole([...ORG_TASK_ROLES], 'verify'), ['design', 'implement', 'docs']);
  const count = (id: string) => restrictionCount(demo.positions.find((p) => p.id === id)!.grants);
  assert.equal(count('pos.chairman'), 0);
  assert.equal(count('pos.staff'), 4); // no supervising, no reviewing, two roles, four attempts
});

test('draft: the skills and tools of a position are no limit, some, or none at all, and stay apart', () => {
  const draft = draftOf(demo);
  const grants = (patch: Parameters<typeof patchGrants>[2]) => patchGrants(draft, 'pos.chairman', patch);
  const sent = (d: typeof draft) => requestOf(d, false).positions.find((p) => p.id === 'pos.chairman')!.grants;
  assert.deepEqual([allowState(undefined), allowState(null), allowState([]), allowState(['a'])], ['any', 'any', 'none', 'some']);
  assert.deepEqual([allowWords(undefined), allowWords([]), allowWords(['a', 'b'])], ['不限', '一个都不能用', '只能用勾选的 2 个']);
  for (const key of ['skills', 'mcpTools'] as const) {
    assert.equal(JSON.stringify(sent(grants({ [key]: undefined }))), JSON.stringify(sent(draft)), 'no limit leaves nothing behind');
    assert.equal(isDirty(grants({ [key]: undefined }), demo), false);
    assert.equal(isDirty(grants({ [key]: [] }), demo), true);
    assert.equal(limitsChanged(grants({ [key]: [] }), demo), true);
    assert.deepEqual(sent(grants({ [key]: [] }))[key], [], 'none at all is sent as that');
    assert.equal(restrictionCount(grants({ [key]: [] }).positions.find((p) => p.id === 'pos.chairman')!.grants), 1);
    assert.equal(restrictionCount(grants({ [key]: null }).positions.find((p) => p.id === 'pos.chairman')!.grants), 0);
    const over = Array.from({ length: ORG_LIMITS[key].maxCount + 1 }, (_, i) => `x${i}`);
    assert.deepEqual(problemsOf(grants({ [key]: over })).map((p) => p.field), [key]);
    assert.deepEqual(problemsOf(grants({ [key]: over.slice(1) })), []);
    assert.deepEqual(placeOf(draft, `positions[0].grants.${key}[3]`), { positionId: draft.positions[0].id, field: key });
  }
  // Off and on again is no change, whatever order it leaves.
  const saved = { ...demo, positions: demo.positions.map((p) => (p.id === 'pos.chairman' ? { ...p, grants: { ...p.grants, skills: ['b', 'a'] } } : p)) };
  const again = toggled(toggled(['b', 'a'], 'b'), 'b');
  assert.deepEqual(again, ['a', 'b']);
  assert.equal(isDirty(patchGrants(draftOf(saved), 'pos.chairman', { skills: again }), saved), false);
  assert.equal(isDirty(patchGrants(draftOf(saved), 'pos.chairman', { skills: ['a'] }), saved), true);
});

test('draft: what a list holds is always there to be unticked, also a skill or tool that is not here', () => {
  const library = [{ key: 'skill:global:a', name: '审查' }];
  const options = skillOptions(library, [{ key: 'skill:global:a', name: '审查' }, { key: 'skill:workspace:b', name: '发布' }]);
  assert.deepEqual(options.map((o) => o.name), ['审查', '发布（当前项目的）']);
  const nameOf = skillText(options);
  assert.deepEqual(choices(options, ['skill:global:gone', 'skill:global:a'], nameOf).map((o) => [o.key, o.name]),
    [['skill:global:a', '审查'], ['skill:workspace:b', '发布（当前项目的）'], ['skill:global:gone', 'skill:global:gone（这里找不到这个技能）']]);
  assert.deepEqual(Object.keys(MCP_TOOL_TEXT), [...ORG_MCP_TOOLS], 'every tool has a name for people');
  // The state is said in words beside an icon of its own, and only a click on 「只能用勾选的」 makes a list.
  const list = readFileSync(new URL('../src/components/org/GrantList.tsx', import.meta.url), 'utf8');
  assert.match(list, /<Icon [^>]*\/>现在：\{allowWords\(list\)\}/);
  assert.match(list, /ICON = \{ any: NoLimit, some: ListChecks, none: Ban \}/);
  assert.match(list, /onChange\(limited \? \[\] : undefined\)/);
});

test('enforcing: every serious finding needs its own tick, warnings do not', () => {
  const findings = [
    { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'a', digest: 'd1' }, { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'b', digest: 'd1' },
    { code: 'NO_SUPERVISOR_ELIGIBLE', severity: 'error', message: 'c', digest: 'd2' }, { code: 'SUBTREE_EMPTY', severity: 'warn', message: 'd' },
  ] as const;
  assert.deepEqual(findingsToAcknowledge(findings).map((d) => d.code), ['NO_REVIEWER_PATH', 'NO_SUPERVISOR_ELIGIBLE']);
  assert.equal(canEnforce(findings, []), false);
  assert.equal(canEnforce(findings, [{ code: 'NO_REVIEWER_PATH', digest: 'd1' }]), false);
  assert.equal(canEnforce(findings, [{ code: 'NO_REVIEWER_PATH', digest: 'wrong' }, { code: 'NO_SUPERVISOR_ELIGIBLE', digest: 'd2' }]), false);
  assert.equal(canEnforce(findings, [{ code: 'NO_REVIEWER_PATH', digest: 'd1' }, { code: 'NO_SUPERVISOR_ELIGIBLE', digest: 'd2' }]), true);
  assert.equal(canEnforce([findings[3]], []), true);
});

test('enforcing: needsYes requires matching code and digest', () => {
  const d2 = { code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', severity: 'error', message: 'a', digest: 'd2' } as never;
  assert.equal(needsYes([d2], ['CURRENT_SUPERVISOR_NOT_ELIGIBLE' as never]), true, 'code only without digest still needs yes');
  assert.equal(needsYes([d2], [{ code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', digest: 'd1' } as never]), true, 'same code with different digest still needs yes');
  assert.equal(needsYes([d2], [{ code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', digest: 'd2' } as never]), false, 'same code and same digest is accepted');
});

test('enforcing: an error finding without a digest cannot be confirmed', () => {
  const missing = { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'x' } as const;
  const blank = { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'x', digest: '' } as const;
  for (const finding of [missing, blank]) {
    assert.equal(canEnforce([finding], [{ code: 'NO_REVIEWER_PATH', digest: '' }]), false, 'canEnforce refuses missing digest');
    assert.equal(needsYes([finding], [{ code: 'NO_REVIEWER_PATH', digest: '' }]), true, 'needsYes refuses missing digest');
  }
});

test('wording: honest about what is not in effect, who approves and who splits work', () => {
  assert.match(ORG_TEXT.inactive, /未生效/);
  assert.match(ORG_TEXT.unavailableBody, /不能新建或保存/);
  assert.match(ORG_TEXT.onlyYou, /任何职位都不能替你点头.*董事长.*方案.*命令和插件的授权.*只认你自己的操作/);
  // Merging and starting without asking are the user's own settings, not a promise the page can make.
  assert.doesNotMatch(ORG_TEXT.onlyYou, /合并|花钱|写回|始终只有你/);
  assert.match(ORG_TEXT.yourSwitches, /「先给我看方案」.*关着就会直接分派.*自动合并.*「设置 → 模型调度」.*一项检查都没勾，就不会自动合并.*不再问你.*哪个职位都改不了/);
  assert.match(ORG_TEXT.oneLeader, /只有主控一位.*部门经理.*不会自己再往下拆活/);
  for (const { key } of ORG_GRANT_INFO) assert.ok(GRANT_TEXT[key].label, key);
  assert.deepEqual(Object.keys(ROLE_TEXT), [...ORG_TASK_ROLES]);
  // Nothing on the page offers a position the user's own decisions.
  const labels = Object.values(GRANT_TEXT).map((g) => g.label).join('|');
  assert.doesNotMatch(labels, /批准|授权|合并|花钱|写回|拆/);
  // The templates do not say a manager leads or splits work either.
  for (const p of FIXTURE_ORG_PRESETS.presets) {
    const words = [p.summary, ...p.document.positions.flatMap((x) => (x.id === 'pos.manager' ? [x.duties.summary, ...x.duties.items, ...x.duties.tags] : []))].join('|');
    assert.doesNotMatch(words, /带队|带领|拆/, p.key);
  }
});

test('wording: what the limits and the duties do is said for the state they are in, not for the other one', () => {
  const off = orgText(false);
  const on = orgText(true);
  const claims = /由程序强制执行|不受职位限制|不受限制|(?<!不)会拦|请用下面的权限|做不到就拒绝|写给成员看|作为提示/;
  // Two sentences may say it, of who has no position; whatever else they say is held to the same.
  const allowed: Record<string, string> = { noPosition: '还没有职位，也就不受职位限制，', withoutPosition: '没有职位的成员不受职位限制。' };
  for (const [key, text] of Object.entries(off)) {
    const said = allowed[key] ?? '';
    assert.ok(text.startsWith(said), `off: ${key}`);
    assert.doesNotMatch(text.slice(said.length), claims, `off: ${key}`);
  }
  // Who has no position is not limited by one, and it is said at once that nobody else is yet either.
  assert.match(off.noPosition, /^还没有职位，也就不受职位限制，照常干活。有没有职位，干活都一样；没有职位时，小世界里的工资按 100% 算。$/);
  assert.match(off.withoutPosition, /^没有职位的成员不受职位限制。现在有职位的也一样还没有受限制：有没有职位，干活都一样。只有小世界里的工资会按职位的工资系数算，没有职位就按 100% 算。$/);
  assert.match(off.body, /还不会拦住任何事.*不会影响成员怎么干活.*只有小世界里的工资会按职位的工资系数算/);
  // Losing or having no position changes the salary, and nothing said for now denies it.
  for (const text of [off.noPosition, off.withoutPosition, off.afterRemoval]) assert.match(text, /小世界里的工资.*按 100% 算/);
  assert.match(off.roster, /派工照旧，只有小世界里的工资会按职位的工资系数算/);
  assert.match(off.softBody, /还不会告诉成员/);
  assert.match(off.hardTitle, /还不生效/);
  for (const [key, text] of Object.entries(on)) assert.doesNotMatch(text, /只是头衔|未生效|还不会|不生效|有没有职位，/, `on: ${key}`);
  assert.match(on.body, /由程序强制执行.*没有职位的成员不受职位权限限制/);
  // Not "no limit at all": a member's own limits and the two rules of the company hold without a position too
  // (crates/kernel/src/org/effective.rs).
  for (const text of [on.noPosition, on.withoutPosition]) assert.match(text, /不受职位权限限制；单独给他们?设的上限和(下面的)?全公司规则照样有效/);
  assert.match(on.hardTitle, /由程序强制执行/);
  assert.match(on.softTitle, /仅作为提示/);
  assert.match(on.softBody, /要拦住的事请用下面的权限/);
  assert.deepEqual([off.state, on.state], [ORG_TEXT.inactive, ORG_TEXT.active]);
  // Every page takes them from the state it was given, and a section is named by the heading people see.
  const read = (p: string) => readFileSync(new URL(`../src/components/${p}`, import.meta.url), 'utf8');
  for (const [file, state] of [['org/PositionEditor.tsx', 'enforced'], ['org/OrgSettingsTab.tsx', 'org.enforced'], ['world/MemberPositionTab.tsx', 'enforced']]) {
    assert.ok(read(file).includes(`const words = orgText(${state});`), file);
  }
  const page = read('world/MemberPositionTab.tsx');
  assert.match(page, /aria-labelledby=\{`\$\{uid\}-grants`\}/);
  assert.match(page, /id=\{`\$\{uid\}-grants`\}>\{words\.hardTitle\}/);
  assert.match(page, /id=\{`\$\{uid\}-duties`\}[^>]*>\{words\.softTitle\}/);
});

test('wording: the page always shows the state and the two standing facts, also when unavailable', () => {
  const dir = new URL('../src/components/org/', import.meta.url);
  const tab = readFileSync(new URL('OrgSettingsTab.tsx', dir), 'utf8');
  assert.match(tab, /org\.enforced \? ORG_TEXT\.active : ORG_TEXT\.inactive\b/);
  assert.equal(tab.match(/<AlwaysTrue \/>/g)?.length, 2);
  // Saving never switches enforcement on by itself.
  assert.match(tab, /await send\(org\.enforced, acknowledge\)/);
  assert.equal(tab.match(/\bsend\(/g)?.length, 2, 'an ordinary save and the switch, no other');
});

test('wording: a salary factor is typed in one place and ticked in three, and no page calls a position a mere title', () => {
  // Salaries follow the position whether or not restrictions are in effect, so the ways to change the factor are counted, in
  // every file of the interface: the field of the position editor, and the ticks of an import, a template and a conflict
  // (PaySection.tsx for all three). One more anywhere, also in a file that has one, needs a yes of its own and a line here.
  const src = new URL('../src/', import.meta.url);
  const files = readdirSync(src, { recursive: true, encoding: 'utf8' }).filter((f) => /\.(tsx?|jsx?|mjs)$/.test(f)).map((f) => f.replaceAll('\\', '/'));
  assert.ok(files.length > 200, `${files.length} files`);
  const ways: Record<string, RegExp> = {
    // Written as a field or assigned; what only reads it has no ':' or '=' behind it.
    written: /payMultiplierPct['"`\]]*\??\s*(?::|=(?!=))/g,
    // Said yes to: typed, ticked, or put in the draft directly.
    typed: /\btypePay\(/g,
    ticked: /\bwithPay\(|\bonTick\(row|<PaySection\b/g,
    yes: /\byes(?:\[[^\]]*\])? = \{|\byes: \{/g,
  };
  const found = Object.fromEntries(Object.entries(ways).map(([way, what]) => [way, Object.fromEntries(files.flatMap((f): [string, number][] => {
    const n = readFileSync(new URL(f, src), 'utf8').match(what)?.length ?? 0;
    return n ? [[f, n]] : [];
  }).sort())]));
  assert.deepEqual(found, {
    // orgDraft.ts: settled, addPosition and the copies it makes. orgPay.ts: settlePay, and the type it reads. orgImport.ts: a label. fixture.ts: made-up companies.
    written: { 'components/org/orgDraft.ts': 2, 'components/org/orgImport.ts': 1, 'components/org/orgPay.ts': 2, 'org/fixture.ts': 5 },
    typed: { 'components/org/PositionEditor.tsx': 1, 'components/org/orgDraft.ts': 1 },
    ticked: {
      'components/org/OrgSettingsTab.tsx': 2, 'components/org/OrgTransfer.tsx': 2, 'components/org/PaySection.tsx': 1, 'components/org/PresetConfirm.tsx': 2,
      'components/org/orgPay.ts': 1,
    },
    yes: { 'components/org/orgDraft.ts': 8 },
  });
  // What is told to the kernel as agreed has one source, the yeses of the draft: worked out from the differences, or from
  // those of a refusal, it would agree in the user's place.
  const told = files.flatMap((f) => [...readFileSync(new URL(f, src), 'utf8').matchAll(/^.*\bpayChanges\b.*$/gm)].map(([line]) => `${f}: ${line.trim()}`))
    .filter((line) => !line.startsWith('org/fakeServer.ts'));
  assert.deepEqual(told, [
    'components/org/orgDraft.ts: const payChanges = payChangesOf(from);',
    'components/org/orgDraft.ts: ...(payChanges.length ? { payChanges } : {}),',
    'components/org/orgDraft.ts: const sent = (d: OrgDraft) => JSON.stringify({ ...requestOf(d, false), revision: 0, payChanges: [] });',
  ]);
  const dir = new URL('../src/components/org/', import.meta.url);
  const pages = readdirSync(dir).map((name) => ({ name, text: readFileSync(new URL(name, dir), 'utf8') }));
  const having = (what: RegExp) => pages.filter((p) => what.test(p.text)).map((p) => p.name).sort();
  // The value. OrgSettingsTab.tsx only hands the saved one to the editor, PresetConfirm.tsx asks whether one is wrong.
  assert.deepEqual(having(/payMultiplierPct/), ['OrgSettingsTab.tsx', 'PositionEditor.tsx', 'PresetConfirm.tsx', 'orgDraft.ts', 'orgImport.ts', 'orgPay.ts']);
  assert.deepEqual(having(/\{ payMultiplierPct:/), [], 'no page writes it: a field says yes with typePay');
  assert.deepEqual(having(/from '\.\/orgPay(\.ts)?'/), ['OrgSettingsTab.tsx', 'OrgTransfer.tsx', 'PaySection.tsx', 'PositionEditor.tsx', 'PresetConfirm.tsx', 'orgDraft.ts', 'orgImport.ts']);
  assert.match(PAY_TEXT.effect, /保存后从下一次发薪起生效，已发的不改。$/);
  // The import and the template only tick rows; the numbers are theirs.
  const inputs = ['OrgTransfer.tsx', 'PaySection.tsx', 'PresetConfirm.tsx'].flatMap((file) => {
    const { text } = pages.find((p) => p.name === file)!;
    const typed = [...text.matchAll(/<input\b[^>]*?type="(\w+)"/g)].map((m) => m[1]);
    assert.equal(typed.length, text.match(/<(input|select|textarea)\b/g)?.length ?? 0, file);
    return typed;
  });
  assert.deepEqual([...new Set(inputs)].sort(), ['checkbox', 'file']);
  for (const { name, text } of pages) {
    assert.doesNotMatch(text, /只是头衔|只是记录和展示，|先当头衔/, name);
    if (name !== 'orgPay.ts') assert.doesNotMatch(text.replace(/小世界里的工资[会仍]按职位的工资系数算/g, ''), /工资系数/, name);
  }
});

test('wording: a position\'s payMultiplierPct is called 工资系数 wherever it is named, never anything else', () => {
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const files = ['packages/ui/src', 'packages/shared/src', 'docs', 'crates/kernel/src'].flatMap((dir) =>
    readdirSync(join(root, dir), { recursive: true, encoding: 'utf8' }).filter((f) => /\.(tsx?|md|ya?ml|json|rs|css)$/.test(f)).map((f) => join(root, dir, f)));
  assert.ok(files.length > 400, `${files.length} files`);
  const other = files.filter((f) => /职位系数|发薪(比例|系数)|工资比例|薪资系数/.test(readFileSync(f, 'utf8'))).map((f) => f.slice(root.length));
  assert.deepEqual(other, []);
});

test('a position that is gone: it is no "no position", the finding says who, and the limits have a way off without a save', () => {
  const saved = draftOf(createFixtureOrgSnapshot());
  const draft = assignPosition(saved, 'codex', saved.positions[0].id);
  const holder = draft.members.find((m) => m.positionId)!;
  assert.equal(isLost(draft, holder.positionId), false);
  assert.equal(isLost(draft, null), false, 'nobody lost what he never had');
  assert.equal(isLost({ positions: draft.positions.filter((p) => p.id !== holder.positionId) }, holder.positionId), true);

  const names: Record<string, string> = { a: '小码', b: '小双' };
  const finding = { message: '有人的职位在组织架构里找不到了。', agentIds: ['a', 'b'] };
  assert.equal(findingText({ ...finding, code: 'POSITION_LOST' }, (id) => names[id]), '有人的职位在组织架构里找不到了。找不到职位的是：小码、小双。');
  assert.equal(findingText({ code: 'MEMBER_ID_CLASH', message: '分不清。', agentIds: ['a', 'b'] }, (id) => names[id]), '分不清。“a”是 小码，“b”是 小双。');
  assert.equal(findingText({ ...finding, code: 'UNKNOWN_MEMBER' }, (id) => names[id]), finding.message);
  assert.equal(findingText({ message: '甲', code: 'POSITION_LOST' }, (id) => id), '甲', 'an answer without the ids');

  const source = (name: string) => readFileSync(new URL(`../src/components/org/${name}`, import.meta.url), 'utf8');
  const page = source('OrgSettingsTab.tsx');
  assert.match(page, /\{lost && <option value=\{heldId \?\? ''\}>\{ORG_TEXT\.positionLost\}<\/option>\}\s+<option value="">没有职位<\/option>/);
  assert.match(page, /\{lost && \(\s+<p id=\{`org-member-lost-\$\{id\}`\}[^>]*>\s+<AlertTriangle [^>]*\/>\{ORG_TEXT\.positionLostNote\}/, 'an icon and words, not a colour');
  assert.match(page, /if \(!on && org\.members\.some\(\(m\) => isLost\(org, m\.positionId\)\)\) \{\s+const problem = await turnOffUnsaved\(\);/);
  for (const text of [page, source('EnforceDialog.tsx')]) {
    assert.ok(text.includes('findingText(d, nameOf)'));
    assert.equal(text.includes('{d.message}'), false, 'no finding is shown without who it is about');
  }
});
