import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { WebSocket } from 'ws';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { SOCKET_PROTOCOL } from '../src/local-access.js';

async function fixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'af-access-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const workspace = path.join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:' });
  t.after(async () => kernel.close());
  const base = 'http://127.0.0.1:' + kernel.port;
  const headers = { Authorization: 'Bearer ' + kernel.sessionToken, Origin: base };
  return { kernel, base, headers, workspace };
}

test('HTTP: private health and bootstrap, 401 without session, 403 outside the local origin and host allowlist', async t => {
  const { kernel, base, headers } = await fixture(t);
  for (const path of ['/api/health','/api/bootstrap','/api/workbench','/api/sessions/test/draft','/api/uploads/test/file','/api/workspace/asset']) {
    assert.equal((await fetch(base + path)).status, 401);
  }
  const health = base + '/api/health';
  const ok = await fetch(health, { headers });
  assert.equal(ok.status, 200);
  assert.equal((await ok.json()).ok, true);
  assert.equal(ok.headers.get('access-control-allow-origin'), base);
  assert.equal(ok.headers.get('cache-control'), 'no-store');
  const local = 'http://localhost:' + kernel.port;
  const preflight = await fetch(health, { method: 'OPTIONS', headers: { Origin: local, 'Access-Control-Request-Method': 'POST' } });
  assert.equal(preflight.status, 204);
  assert.equal(preflight.headers.get('access-control-allow-origin'), local);
  assert.match(preflight.headers.get('access-control-allow-headers')!, /Authorization/i);
  for (const Origin of ['null','https://example.invalid','http://localhost:5173']) {
    for (const method of ['GET', 'OPTIONS']) {
      const response = await fetch(health, { method, headers: { ...headers, Origin } });
      assert.equal(response.status, 403);
      assert.equal(response.headers.get('access-control-allow-origin'), null);
    }
  }
  const denied = await kernel.app.request(health, { headers: { ...headers, Host:'example.invalid' } });
  assert.equal(denied.status, 403);
  assert.equal((await fetch(health, { headers: { Authorization: 'Bearer wrong' } })).status, 401);
});

test('sessions are distinct per kernel and cannot be reused between instances', async t => {
  const first = await fixture(t);
  const second = await fixture(t);
  assert.ok(first.kernel.sessionToken !== second.kernel.sessionToken);
  assert.equal((await fetch(second.base + '/api/health', { headers: { Authorization: first.headers.Authorization } })).status, 401);
});

test('WS: origin and session required before upgrade; only public protocol returned', async t => {
  const { kernel, base } = await fixture(t);
  const url = base.replace('http:', 'ws:') + '/ws';
  const protocols = [SOCKET_PROTOCOL, 'auth.' + kernel.sessionToken];
  for (const [origin, offered, status] of [[undefined, protocols, 403], ['https://example.invalid', protocols, 403],
      [base, [SOCKET_PROTOCOL], 401], [base, [SOCKET_PROTOCOL,'auth.wrong'], 401]] as const) {
    const code = await new Promise<number>((resolve, reject) => {
      const socket = new WebSocket(url, [...offered], { origin, handshakeTimeout: 3000 });
      socket.once('unexpected-response', (_req, res) => { res.resume(); resolve(res.statusCode!); });
      socket.once('error', reject);
      socket.once('open', () => { socket.close(); reject(new Error('unexpected upgrade')); });
    });
    assert.equal(code, status);
  }
  const socket = new WebSocket(url, protocols, { origin: base, handshakeTimeout: 3000 });
  await once(socket, 'open');
  const selected = socket.protocol;
  socket.close();
  await once(socket, 'close');
  assert.equal(selected, SOCKET_PROTOCOL);
});

test('WS: a client that resets the connection during a refused or accepted handshake does not raise an uncaught error', async t => {
  const { kernel, base } = await fixture(t);
  const uncaught: unknown[] = [];
  const record = (error: unknown) => { uncaught.push(error); };
  process.on('uncaughtException', record);
  t.after(() => { process.off('uncaughtException', record); });
  const handshake = (origin: string, protocol: string) => `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${kernel.port}\r\nOrigin: ${origin}\r\n` +
    `Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n` +
    `Sec-WebSocket-Protocol: ${protocol}\r\n\r\n`;
  const cases = [handshake('http://refused.invalid', SOCKET_PROTOCOL), handshake(base, `${SOCKET_PROTOCOL}, auth.${kernel.sessionToken}`)];
  for (let round = 0; round < 100; round++) {
    for (const text of cases) {
      await new Promise<void>(resolve => {
        const socket = net.connect(kernel.port, '127.0.0.1', () => { socket.write(text); socket.resetAndDestroy(); resolve(); });
        socket.on('error', () => resolve());
      });
    }
  }
  await new Promise(resolve => setTimeout(resolve, 200));
  assert.deepEqual(uncaught, []);
  assert.equal((await fetch(base + '/api/health', { headers: { Authorization: 'Bearer ' + kernel.sessionToken } })).status, 200);
});

test('authenticated approval dispatches once through HTTP, SQLite, queue and isolated Git worktree', async t => {
  const { kernel, headers, base, workspace } = await fixture(t);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: workspace, stdio: 'pipe' });
  git('init', '-b', 'main');
  git('config', 'core.autocrlf', 'false');
  git('config', 'core.eol', 'lf');
  git('config', 'user.name', 'Fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  git('commit', '--allow-empty', '-m', 'start');
  const response = await fetch(base + '/api/bootstrap', { headers });
  assert.equal(response.status, 200);
  const { activeSession: { session } } = await response.json();
  const calls: string[] = [];
  const agents = ['worker',session.supervisorAgentId].map(id => ({ id, name:id, displayName:id, installed:true,
    executablePath:'/fixture/'+id, isSupervisor:id===session.supervisorAgentId, kind:'cli', status:'IDLE', progress:0, modelId:'fixture' }));
  Object.assign(kernel.orchestrator, {
    getAgents: () => agents, listPrerequisiteSkills: () => [], getBatchReviewModel: () => undefined,
    executeCliWorker:async (runtime:{assistantOutput:string}, agent:{id:string}, _thread:unknown, dir:string) => {
      assert.notEqual(dir, workspace);
      writeFileSync(path.join(dir,'output.txt'), 'dispatch');
      runtime.assistantOutput = '已生成 output.txt';
      calls.push(agent.id); return 0;
    },
  });
  const plan = await kernel.orchestrator.proposeExecutionPlan({ sessionId:session.id, planMarkdown:'写入 output.txt',
    proposedTasks:[{id:'local',title:'实现输出',agentId:'worker',role:'implement',executionSpec:'写入 output.txt',
      targetFiles:['output.txt'],writeScope:['output.txt'],acceptanceCriteria:['产物存在'],dependsOn:[]}] });
  const url = base + '/api/sessions/' + session.id + '/plan/approve';
  const init = { method:'POST', body:JSON.stringify({planId:plan.planId}) };
  assert.equal((await fetch(url, init)).status, 401);
  assert.equal((await fetch(url, {...init, headers:{...headers,Origin:'https://example.invalid'}})).status, 403);
  assert.equal(kernel.repo.listThreadsBySession(session.id).length, 0);
  assert.equal((await fetch(url, {...init, headers})).status, 200);
  for (let i=0; i<500 && !kernel.repo.getManagedRun('run_'+plan.planId)?.settled; i++) {
    await new Promise(resolve => setTimeout(resolve, 30));
  }
  assert.ok(kernel.repo.getManagedRun('run_'+plan.planId)?.settled);
  assert.deepEqual(calls,['worker']);
  assert.equal(kernel.repo.listThreadsBySession(session.id).length, 1);
});

test('workbench cannot silently relocate the active session; a failed edit preserves its draft', async t => {
  const { kernel, headers, base } = await fixture(t);
  const session = kernel.repo.listSessions()[0];
  const url = base + '/api/sessions/' + session.id;
  const put = await fetch(url + '/draft', { method:'PUT', headers,
    body:JSON.stringify({revision:0,text:'本项目',attachmentIds:[]}) });
  assert.equal(put.status,200);
  const move = await fetch(url,{method:'PATCH',headers,body:JSON.stringify({workspacePath:'/another-project'})});
  assert.equal(move.status,409);
  assert.equal(kernel.repo.getSessionById(session.id)?.workspacePath,session.workspacePath);
  const load = await fetch(url + '/draft',{headers});
  assert.equal((await load.json()).text,'本项目');
  const invalid = await fetch(base + '/api/workbench',{method:'PATCH',headers,body:JSON.stringify({type:'delete'})});
  assert.equal(invalid.status,400);
});

test('plugin HTTP: local approval and revocation propagate to command suggestions and explicit directives',async t=>{
  const {kernel,base,headers}=await fixture(t);
  const session=kernel.repo.listSessions()[0];const root=base+'/api/sessions/'+session.id;
  const url=root+'/plugins';const enabled=async()=> (await (await fetch(root+'/enabled-skills',{headers})).json()).skills;
  const read=async()=> (await (await fetch(url,{headers})).json()).items;
  const invoke=()=>fetch(root+'/messages',{headers,method:'POST',body:JSON.stringify({content:'/skill:superpowers example'})});
  assert.deepEqual(await enabled(),[]);assert.equal((await invoke()).status,409);
  const item=(await read()).find((s:{kind:string})=>s.kind==='skill');
  const patch=(enabled:boolean,confirmed:boolean)=>fetch(url,{headers,method:'PATCH',body:JSON.stringify({id:item.id,revision:item.revision,enabled,confirmed})});
  assert.equal((await patch(true,false)).status,409);assert.deepEqual(await enabled(),[]);
  assert.equal((await patch(true,true)).status,200);assert.equal((await enabled()).length,1);
  assert.equal((await enabled())[0].content,'');
  assert.equal((await patch(false,false)).status,200);assert.deepEqual(await enabled(),[]);
  assert.equal(kernel.repo.listMessagesBySession(session.id).length,0);
});
