// Exporting and importing the organization (block R2b): components/org/orgImport.ts, org/{api,store}.ts.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OrgCheckResponse, OrgImportChange, OrgImportField } from '@agent-office/shared';
import { ORG_GRANT_INFO, ORG_LIMITS, ORG_UNRESTRICTED_GRANTS } from '@agent-office/shared/org';
import { draftOf, patchPosition, problemsOf, requestOf } from '../src/components/org/orgDraft.ts';
import { enforcementText, exportText, fieldLabel, fitsImport, markText, markedOnly, mayImport, placeText, readImportFile, summaryOf, toConfirm, valueLines } from '../src/components/org/orgImport.ts';
import { NOTHING_ACCEPTED } from '../src/components/org/orgPay.ts';
import { GRANT_TEXT, ORG_TEXT } from '../src/components/org/orgText.ts';
import { createHttpOrgAdapter, setOrgAdapter } from '../src/org/api.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS } from '../src/org/fixture.ts';
import { useOrgStore } from '../src/org/store.ts';

const demo = FIXTURE_ORG_DEMO;
const nameOf = (id: string) => `<${id}>`;
const field = (name: string, before: OrgImportField['before'], after: OrgImportField['after'], wider = false): OrgImportField => ({ field: name, before, after, wider });
const change = (subject: OrgImportChange['subject'], kind: OrgImportChange['change'], ...fields: OrgImportField[]): OrgImportChange => ({ subject, change: kind, fields });

test('transfer: the exported text is the document, spread out unless only the short form fits', () => {
  const document = FIXTURE_ORG_PRESETS.presets[0].document;
  const text = exportText(document);
  assert.deepEqual(JSON.parse(text), document);
  assert.ok(text.includes('\n  "rules"'));
  const huge = { ...document, departments: Array.from({ length: 30_000 }, (_, i) => ({ id: `dept_${i}`, name: '部', sortOrder: i })) };
  assert.ok(JSON.stringify(huge).length < ORG_LIMITS.exportBytes && JSON.stringify(huge, null, 2).length > ORG_LIMITS.exportBytes);
  assert.equal(exportText(huge), JSON.stringify(huge));
});

test('transfer: a file is read as UTF-8 text of a bounded size, unchanged; anything else is refused here', async () => {
  const twice = '{"format":"x","format":"y"}';
  assert.deepEqual(await readImportFile(new Blob([twice])), { text: twice }, 'the kernel has to see a repeated field');
  assert.deepEqual(await readImportFile(new Blob(['\uFEFF{}'])), { text: '{}' }, 'an editor\'s byte order mark is no fault');
  assert.ok('text' in await readImportFile(new Blob([' '.repeat(ORG_LIMITS.exportBytes)])));
  assert.match(JSON.stringify(await readImportFile(new Blob([' '.repeat(ORG_LIMITS.exportBytes + 1)]))), /太大/);
  assert.match(JSON.stringify(await readImportFile(new Blob([new Uint8Array([0xd6, 0xd0])]))), /UTF-8/);
});

test('transfer: every permission and duty has a name, and every value is said in words', () => {
  for (const { key } of ORG_GRANT_INFO) {
    assert.equal(fieldLabel(`grants.${key}`), GRANT_TEXT[key].label);
    for (const line of valueLines(`grants.${key}`, ORG_UNRESTRICTED_GRANTS[key] ?? null, nameOf)) assert.match(line, /\p{Script=Han}/u, key);
  }
  const { id: _id, grants, duties, ...rest } = requestOf(draftOf(demo), false).positions[0];
  const names = [...Object.keys(rest), ...Object.keys(duties).map((k) => `duties.${k}`), ...Object.keys(grants).map((k) => `grants.${k}`),
    'rules.subtreeDispatch', 'rules.reviewerOutranks', 'positionId', 'departmentId', 'reportsTo', 'personalDuty', 'limits.writeScope', 'limits.timeLimitSecs', 'limits.maxTasksPerRun'];
  for (const name of names) assert.notEqual(fieldLabel(name), name, name);
  const say = (name: string, value: OrgImportField['before']) => valueLines(name, value, nameOf).join('|');
  assert.equal(say('duties.items', ['一', '二']), '一|二', 'each duty on a line of its own');
  assert.equal(say('grants.writeScope', ['src/', 'docs/']), 'src/|docs/');
  assert.equal(say('grants.writeScope', []), '不限');
  assert.equal(say('grants.roles', []), '一类都不接');
  assert.equal(say('grants.roles', ['implement', 'docs']), '实现、文档');
  assert.deepEqual([say('grants.skills', null), say('grants.skills', []), say('grants.mcpTools', null), say('grants.mcpTools', [])], ['不限', '一个都不能用', '不限', '一个都不能用']);
  assert.equal(say('grants.skills', ['skill:global:a', 'skill:workspace:b']), '<skill:global:a>|<skill:workspace:b>', 'named by the page, each on its own line');
  assert.equal(say('grants.mcpTools', ['find_symbol', 'constructor']), '查找代码符号（find_symbol）|constructor（这一版没有这个工具）');
  assert.equal(say('grants.canReview', true), '允许');
  assert.equal(say('rules.subtreeDispatch', false), '关');
  assert.equal(say('limits.timeLimitSecs', null), '跟职位走');
  assert.equal(say('grants.timeLimitSecs', null), '跟随通用设置', 'as the editor and the profile call it');
  assert.equal(say('positionId', null), '没有职位');
  assert.equal(say('reportsTo', '~user'), '你');
  assert.equal(say('reportsTo', 'codex'), '<codex>');
  assert.equal(say('duties.summary', '<b>**看**</b> [x](http://y)'), '<b>**看**</b> [x](http://y)', 'words stay as they are');
});

test('transfer: duties and permissions are confirmed apart, and only what is there is asked', () => {
  const none = { duties: false, permissions: false, wider: 0 };
  assert.deepEqual(toConfirm([]), none);
  assert.deepEqual(toConfirm([change('department', 'added', field('name', null, '一部'))]), none);
  assert.deepEqual(toConfirm([change('position', 'changed', field('duties.items', [], ['写周报']))]), { ...none, duties: true });
  assert.deepEqual(toConfirm([change('member', 'changed', field('personalDuty', '', '看管接口'))]), { ...none, duties: true });
  assert.deepEqual(toConfirm([change('member', 'added', field('personalDuty', null, ''), field('positionId', null, '员工'))]), { ...none, permissions: true });
  assert.deepEqual(toConfirm([change('rules', 'changed', field('rules.reviewerOutranks', true, false, true))]), { duties: false, permissions: true, wider: 1 });
  for (const { key } of ORG_GRANT_INFO) assert.equal(toConfirm([change('position', 'changed', field(`grants.${key}`, null, null))]).permissions, true, key);
  assert.equal(
    summaryOf([change('rules', 'changed'), change('position', 'added'), change('position', 'added'), change('position', 'removed'), change('member', 'changed')]),
    '修改全公司规则、新增 2 个职位、删除 1 个职位、修改 1 位成员的安排');
});

test('transfer: nothing is imported before each tick, and an unchanged file only to switch the limits off', () => {
  const duty = change('position', 'changed', field('duties.items', [], ['写周报']));
  const grant = change('position', 'changed', field('grants.canReview', false, true, true));
  const all = { duties: true, permissions: true };
  const may = (changes: OrgImportChange[], seen: typeof all, enforced: boolean) => mayImport({ changes, pay: [] }, seen, NOTHING_ACCEPTED, enforced);
  for (const enforced of [false, true]) {
    for (const seen of [{ duties: false, permissions: false }, { duties: true, permissions: false }, { duties: false, permissions: true }, all]) {
      assert.equal(may([duty, grant], seen, enforced), seen.duties && seen.permissions);
      assert.equal(may([duty], seen, enforced), seen.duties);
      assert.equal(may([grant], seen, enforced), seen.permissions);
      assert.equal(may([], seen, enforced), enforced);
    }
  }
});

test('transfer: the preview says that an import switches limits off that are on now', () => {
  assert.equal(enforcementText(true), ORG_TEXT.importTurnsOff);
  assert.equal(enforcementText(false), ORG_TEXT.importStaysOff);
  assert.match(ORG_TEXT.importTurnsOff, /现在是已生效；导入后会关掉/);
  assert.doesNotMatch(ORG_TEXT.importStaysOff, /关掉|已生效/);
});

test('transfer: the preview claims nothing that holds only while limits are in effect', () => {
  // Off after every import, so in both states: permissions, limits and duties are about later.
  for (const enforced of [false, true]) assert.match(enforcementText(enforced), /（未生效）.*权限、限制和放宽，都要等以后生效了才起作用。$/);
  assert.match(ORG_TEXT.importDuties, /导入后只作记录；以后限制生效了，会写进成员收到的说明里/);
  const shown = ['OrgTransfer.tsx', 'orgImport.ts', 'orgPay.ts'].map((file) => readFileSync(new URL(`../src/components/org/${file}`, import.meta.url), 'utf8')).join('');
  assert.match(shown, /tick\('duties', ORG_TEXT\.importDuties\)/);
  // The findings speak as if the limits held ("every task will be blocked"), so the condition stands above them.
  assert.match(ORG_TEXT.importFindings, /^假如以后让限制生效/);
  assert.match(shown, /导入后的体检<\/h3>\s*<p [^>]*>\{ORG_TEXT\.importFindings\}<\/p>/);
  assert.doesNotMatch(shown, /由程序强制执行|会写进成员|做不到就拒绝|总设置/);
});

test('transfer: an export an import would refuse is told, and the short list keeps every mark', () => {
  assert.equal(fitsImport('文'.repeat(ORG_LIMITS.exportBytes / 3)), true);
  assert.equal(fitsImport(' '.repeat(ORG_LIMITS.exportBytes)), true);
  assert.equal(fitsImport(' '.repeat(ORG_LIMITS.exportBytes - 1) + '文'), false, 'bytes count, not letters');
  assert.match(ORG_TEXT.exportTooLarge, /导不回来/);
  assert.match(ORG_TEXT.exportNote, /个人限制/);
  const grant = field('grants.canReview', false, true, true);
  const long = [change('department', 'added', field('name', null, '一部')), change('position', 'changed', field('name', '甲', '乙'), grant)];
  assert.deepEqual(markedOnly(long), [change('position', 'changed', grant)]);
  assert.equal(toConfirm(markedOnly(long)).wider, toConfirm(long).wider);
  assert.equal(long[1].fields.length, 2, 'what is confirmed stays the whole list');
});

test('transfer: a mark says who may do more where the new value itself does not', () => {
  const said = (row: OrgImportChange) => markText(row, row.fields[0]);
  assert.equal(said(change('position', 'added', field('grants.canReview', null, true, true))), '请留意');
  assert.equal(said(change('position', 'changed', field('rank', 5, 2, true))), '比现在放宽');
  assert.match(said(change('position', 'changed', field('rank', 5, 8, true))), /复核/);
  assert.match(said(change('member', 'changed', field('reportsTo', null, 'codex', true))), /派活/);
  assert.match(said(change('member', 'added', field('reportsTo', null, 'codex', true))), /派活/);
  assert.equal(said(change('member', 'changed', field('positionId', '员工', '总监', true))), '比现在放宽');
});

test('transfer: a refusal says where in the file', () => {
  assert.equal(placeText('positions[1].name'), '第 2 个职位的“名字”：');
  assert.equal(placeText('positions[0].duties.items[2]'), '第 1 个职位的“具体职责”第 3 条：');
  assert.equal(placeText('positions[0].grants'), '第 1 个职位：');
  assert.equal(placeText('members[4].limits.writeScope[0]'), '第 5 位成员的“个人限制：只收这些文件夹里的改动”第 1 条：');
  for (const whole of ['', 'format', 'members', 'rules']) assert.equal(placeText(whole), '', whole);
});

test('transfer: the check changes nothing here; the import sends the same text at that revision', async () => {
  const store = () => useOrgStore.getState();
  const sent: [string, unknown][] = [];
  const answer: OrgCheckResponse = { revision: demo.revision, changes: [], pay: [], diagnostics: [] };
  let status = 200;
  setOrgAdapter(createHttpOrgAdapter((path, init) => {
    sent.push([`${init?.method} ${path}`, init?.body === undefined ? null : JSON.parse(String(init.body))]);
    if (path === '/api/org/import' && status === 409) return Promise.resolve(new Response(JSON.stringify({ error: 'x', code: 'REVISION_CONFLICT' }), { status }));
    const body = path === '/api/org/check' ? answer : path === '/api/org/import' ? { ...demo, revision: demo.revision + 1, enforced: false } : { ...demo, enforced: true };
    return Promise.resolve(new Response(JSON.stringify(body), { status: 200 }));
  }, true));
  store().reset();
  await store().load();
  const before = store().org;
  const text = '{"format":"a","format":"b"}';
  assert.deepEqual(await store().check(text), { ok: true, value: answer });
  assert.equal(store().org, before);
  status = 409;
  assert.deepEqual(await store().importFile(answer.revision, text, []), { ok: false, reason: 'conflict' });
  status = 200;
  const row = { subject: 'position' as const, id: 'pos.staff' };
  assert.equal((await store().importFile(answer.revision, text, [row])).ok, true);
  assert.equal(store().org!.enforced, false);
  assert.deepEqual(sent, [
    ['GET /api/org', null], ['POST /api/org/check', { file: text }],
    ['POST /api/org/import', { revision: demo.revision, file: text, acceptPay: [] }], ['GET /api/org', null],
    ['POST /api/org/import', { revision: demo.revision, file: text, acceptPay: [row] }],
  ]);
  setOrgAdapter(null);
  store().reset();
});

test('transfer: importing hangs on the confirmation alone, and the page then says the limits are not in effect', () => {
  // JSX does not load under node: read it.
  const source = readFileSync(new URL('../src/components/org/OrgTransfer.tsx', import.meta.url), 'utf8');
  assert.equal(source.match(/await importFile\(/g)?.length, 1);
  assert.match(source, /const onConfirm = [^;]*?await importFile\(held\.check\.revision, held\.text, acceptPay\)/s);
  assert.equal(source.match(/onConfirm\(pending, acceptedRows\(pay, accepted\)\)/g)?.length, 1);
  assert.match(source, /data-testid="org-import-confirm"[\s\S]*?disabled=\{!ready \|\| busy\}[\s\S]*?agreesTo\([\s\S]*?void onConfirm\(pending, acceptedRows\(pay, accepted\)\)/);
  assert.doesNotMatch(source, /dangerouslySetInnerHTML|Markdown/);
  assert.match(source, /const text = exportText\(result\.value\);\s*download\(text\);\s*return fitsImport\(text\) \? undefined : setProblem\(ORG_TEXT\.exportTooLarge\)/);
  assert.match(source, /useEffect\(\(\) => \{ list\.current\?\.focus\(/);
  assert.match(source, /ref=\{list\} role="region"/);
  assert.match(source, /const ready = mayImport\(pending\.check, seen, accepted, enforced\);/);
  assert.match(source, /\{enforcementText\(enforced\)\}/);
  // Every comparison has a number of its own and the ticks belong to it (in a real page: scripts/verify-org-browser.py).
  assert.match(source, /<ImportBody key=\{pending\.preview\}/);
  assert.equal(source.match(/check: (result|again)\.value/g)?.length, 2);
  assert.equal(source.match(/preview: \+\+previews\.current, [^}]*?check: (result|again)\.value/g)?.length, 2);
  // Focus starts on the text, never on a button, and goes back to the button that opened it.
  assert.equal(source.match(/data-autofocus/g)?.length, 1);
  assert.match(source, /data-autofocus="" data-testid="org-import-changes"/);
  assert.doesNotMatch(source, /autoFocus|initialFocus/);
  assert.match(source, /returnFocus=\{\(\) => opener\.current\} reclaimFocus/);
  // Keys held down are judged once, for the whole page (components/heldKeys.ts; pressed for real in org-import-pay.test.ts).
  assert.doesNotMatch(source, /onKeyDown|\.repeat/);
  // Unsaved edits: both buttons wait, and an answer that comes after an edit imports nothing.
  assert.match(source, /data-testid="org-export" disabled=\{dirty \|\| busy\}/);
  assert.match(source, /data-testid="org-import" disabled=\{dirty \|\| busy\}/);
  assert.match(source, /if \(dirtyNow\.current\) return setProblem\(/);
  assert.match(source, /const outcome = dirtyNow\.current \? null : await importFile\(/);
  assert.match(ORG_TEXT.imported, /职位限制：未生效/);
  assert.match(ORG_TEXT.importTurnsOff, /会关掉/);
});

test('names: two that look the same are one name, and are sent as the kernel stores them', () => {
  const [first, second] = draftOf(demo).positions;
  const twins = patchPosition(patchPosition(draftOf(demo), first.id, { name: 'caf\u00e9' }), second.id, { name: ' cafe\u0301' });
  assert.deepEqual(problemsOf(twins).map((p) => [p.positionId, p.field]), [[first.id, 'name'], [second.id, 'name']]);
  assert.equal(requestOf(twins, false).positions[1].name, 'caf\u00e9');
  assert.deepEqual(problemsOf(patchPosition(draftOf(demo), first.id, { name: 'e\u0301'.repeat(12) })), [], 'the composed letters count');
});
