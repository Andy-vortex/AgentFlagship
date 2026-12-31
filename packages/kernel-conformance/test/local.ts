import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { TestContext } from 'node:test';
import { TEST_SCRIPT, approveNextPlan, policyFor, startFlowKernel, task, until, waitForDelivery, type FlowKernel, type Script } from '../src/flow.js';
import { startKernel, type EventSocket, type Kernel } from '../src/kernel.js';

// What the test files on local folder projects share.

export interface World { kernel: Kernel; events: EventSocket<any>; folder: string }

export const textHash = createHash('sha256').update('the text the user saw').digest('hex');
export const id = (project: { id: string }) => ({ params: { id: project.id } });

export async function open(t: TestContext, files: Record<string, string>, env: Record<string, string> = {}): Promise<World> {
  const kernel = await startKernel(t, { env });
  const folder = path.join(kernel.root, '我的 资料');
  for (const [rel, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(folder, rel)), { recursive: true });
    writeFileSync(path.join(folder, rel), text);
  }
  return { kernel, events: await kernel.ws<any>(), folder };
}

/** Every entry of the folder with its size, modification time and content. */
export function snapshot(folder: string): string[] {
  return (readdirSync(folder, { recursive: true }) as string[]).sort().map(rel => {
    const file = path.join(folder, rel);
    const stat = lstatSync(file);
    return [rel, stat.mtimeMs, stat.isFile() ? readFileSync(file, 'base64') : 'dir'].join('|');
  });
}

/** The next event that shows the project idle; call `w.events.clear()` before the request that starts the work. */
export async function settled(w: World, projectId: string): Promise<any> {
  return (await w.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.id === projectId && e.project?.progress === null, 60_000)).project;
}

export async function importFolder(w: World): Promise<any> {
  w.events.clear();
  const created = await w.kernel.api<any>('POST /api/local-projects', { body: { path: w.folder, consent: { accepted: true, textHash } } });
  assert.equal(created.status, 202, JSON.stringify(created.body));
  return settled(w, created.body.project.id);
}

export const copyOf = (w: World, project: { id: string }) => path.join(w.kernel.home, '.agenthub', 'local', project.id);

export interface Work extends World { kernel: FlowKernel; sessionId: string; mirror: string }

/** Every file of the folder with its text. */
export const contents = (folder: string): Record<string, string> => Object.fromEntries((readdirSync(folder, { recursive: true }) as string[])
  .filter(rel => lstatSync(path.join(folder, rel)).isFile()).map(rel => [rel.replaceAll('\\', '/'), readFileSync(path.join(folder, rel), 'utf8')]));

export const recoveryOf = async (p: Work, run: string): Promise<any> => until(async () =>
  ((await p.kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: p.sessionId } })).body as any[]).find(r => r.runId === run), 'recovery of ' + run);

/** An imported folder with a session, checks and reviews allowed, and its `test` command agreed to. */
export async function openForWork(t: TestContext, files: Record<string, string>, env: Record<string, string> = {}): Promise<Work> {
  const kernel = await startFlowKernel(t, { env });
  const made = path.join(kernel.root, '我的 资料');
  mkdirSync(made);
  const folder = realpathSync.native(made);
  writeFileSync(path.join(folder, 'package.json'), JSON.stringify({ name: 'local', private: true, scripts: { test: TEST_SCRIPT } }));
  for (const [rel, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(folder, rel)), { recursive: true });
    writeFileSync(path.join(folder, rel), text);
  }
  const w: World = { kernel, events: await kernel.ws<any>(), folder };
  const project = await importFolder(w);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(folder) })).status, 200);
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '写回', workspacePath: folder } });
  const p: Work = { ...w, kernel, sessionId: created.body.session.session.id, mirror: path.join(copyOf(w, project), 'mirror') };
  // The first run stops before the unknown command.
  const before = contents(folder);
  const first = await deliver(p, { 'first.txt': '第一次\n' });
  await waitForDelivery(kernel, p.sessionId, first, ['CHECK_PERMISSION']);
  const asked = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: folder } })).body.requests.find((r: any) => r.status === 'pending');
  assert.ok(asked, 'the command was not asked about');
  assert.equal((await kernel.api('POST /api/workspace-commands/{id}/decision', { params: { id: asked.id }, body: { decision: 'approve', contentHash: asked.contentHash } })).status, 200);
  // It has no review, so there is nothing to continue or to write back and it keeps the copy from nobody.
  const waiting = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: p.sessionId } });
  assert.deepEqual([waiting.status, waiting.body], [200, []]);
  assert.deepEqual(contents(folder), before, 'a run that did not pass reached the folder');
  return p;
}

/** One approved plan whose member writes `files`; `meanwhile` runs while the member works, with its files written. Returns the run id. */
export async function deliver(p: Work, files: Record<string, string>, meanwhile?: () => Promise<void>): Promise<string> {
  const [first] = Object.keys(files);
  const scope = [...new Set(Object.keys(files).map(f => f.includes('/') ? f.slice(0, f.indexOf('/')) : f))];
  const script: Script = {
    plan: { tasks: [task('one', first, { writeScope: scope })] }, review: { verdict: 'PASS' },
    workers: [{ match: '任务标题: 写入 ' + first, write: files, lines: ['已写入'], ...(meanwhile ? { waitForFile: 'go' } : {}) }],
  };
  p.kernel.setScript(script);
  // The stub logs `worker` as it starts, before it writes a file, and `waiting-file` once it has written them all.
  const waiting = () => p.kernel.calls().filter(c => c.event === 'waiting-file').length;
  const earlier = waiting();
  const run = await approveNextPlan(p.kernel, p.events, p.sessionId);
  if (meanwhile) {
    await until(() => waiting() > earlier, 'the member to have written its files');
    await meanwhile();
    writeFileSync(path.join(p.kernel.root, 'go'), '');
  }
  return run;
}
