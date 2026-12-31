// A stand-in for the kernel, used by kernel-launch.test.mjs. It speaks the launch protocol of either
// kernel without doing anything else:
//   - Rust: `--ready-file <file>` gets {"type":"kernel-ready",port,token} (temp file + rename), and with
//     `--exit-when-stdin-closes` it exits 0 when stdin closes;
//   - TS: when started with an IPC channel it sends the same message over IPC instead.
// It listens on 127.0.0.1:$PORT and answers GET /api/health with {ok:true} for the right Bearer token.
//
// Behaviour switches (environment):
//   FAKE_EVENTS_FILE      append one JSON line per event (start, ready, stdin-closed, sigterm, exit)
//   FAKE_MODE             ok (default) | no-ready | exit-early | bad-ready
//   FAKE_EXIT_CODE        exit code for exit-early (default 1); FAKE_STDERR is printed before exiting
//   FAKE_BIND_FAIL_PORT   when PORT equals it, fail the way the Rust kernel does on a taken port
//   FAKE_HEALTH_FAIL=1    write the ready message but never pass /api/health
//   FAKE_IGNORE_STDIN=1   keep running after stdin closes
//   FAKE_STDIN_CLOSE_DELAY_MS  wait this many ms after stdin closes before exiting 0
//   FAKE_IGNORE_SIGTERM=1 keep running after SIGTERM (POSIX only; on Windows SIGTERM is a hard kill)
// Test control endpoint (requires Authorization: Bearer <token>):
//   POST /__test/crash    reply 200, then log 'exit' (code=3) and exit(3) on demand
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

const env = process.env;
const port = Number(env.PORT);
const argv = process.argv.slice(2);
const readyIndex = argv.indexOf('--ready-file');
const readyFile = readyIndex >= 0 ? argv[readyIndex + 1] : undefined;
const exitWhenStdinCloses = argv.includes('--exit-when-stdin-closes');
const mode = env.FAKE_MODE || 'ok';

function event(name, extra = {}) {
  if (!env.FAKE_EVENTS_FILE) return;
  fs.appendFileSync(env.FAKE_EVENTS_FILE, JSON.stringify({ event: name, pid: process.pid, at: Date.now(), ...extra }) + '\n');
}

event('start', { argv, port, hasIpc: typeof process.send === 'function', workspace: env.AGENT_OFFICE_WORKSPACE ?? null, uiDist: env.AGENT_OFFICE_UI_DIST ?? null, host: env.HOST ?? null, readyDirMode: readyFile ? fs.statSync(path.dirname(readyFile)).mode & 0o777 : null, switchVars: ['AF_DESKTOP_KERNEL', 'AF_KERNEL_BIN', 'ELECTRON_RUN_AS_NODE'].filter(k => k in env) });

if (env.FAKE_BIND_FAIL_PORT && Number(env.FAKE_BIND_FAIL_PORT) === port) {
  process.stderr.write(`[AgentFlagship Kernel] 启动失败: 无法监听 127.0.0.1:${port}: address in use\n`);
  process.exit(1);
}
if (mode === 'exit-early') {
  if (env.FAKE_STDERR) process.stderr.write(env.FAKE_STDERR + '\n');
  process.exit(Number(env.FAKE_EXIT_CODE ?? 1));
}

process.on('SIGTERM', () => {
  event('sigterm');
  if (env.FAKE_IGNORE_SIGTERM !== '1') process.exit(0);
});

const token = randomBytes(32).toString('base64url');
const server = http.createServer((req, res) => {
  if (req.url === '/api/health' && req.headers.authorization === 'Bearer ' + token && env.FAKE_HEALTH_FAIL !== '1') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: true }));
    return;
  }
  if (req.method === 'POST' && req.url === '/__test/crash' && req.headers.authorization === 'Bearer ' + token) {
    res.writeHead(200, { 'content-type': 'application/json', connection: 'close' });
    res.end(JSON.stringify({ ok: true }), () => {
      setImmediate(() => {
        event('exit', { code: 3 });
        process.stderr.write('fake kernel crashing\n');
        process.exit(3);
      });
    });
    return;
  }
  res.writeHead(401);
  res.end();
});

server.listen(port, '127.0.0.1', () => {
  process.stdout.write(`fake kernel listening on ${port}\n`);
  if (mode === 'no-ready') return;
  const message = { type: 'kernel-ready', port: mode === 'bad-ready' ? port + 1 : port, token };
  if (typeof process.send === 'function') {
    process.send(message);
  } else if (readyFile) {
    fs.writeFileSync(readyFile + '.tmp', JSON.stringify(message));
    fs.renameSync(readyFile + '.tmp', readyFile);
  }
  event('ready', { token });
});

if (exitWhenStdinCloses) {
  process.stdin.on('data', () => {});
  process.stdin.on('end', () => {
    event('stdin-closed');
    if (env.FAKE_IGNORE_STDIN === '1') return;
    const delayMs = Number(env.FAKE_STDIN_CLOSE_DELAY_MS ?? 0);
    const finish = () => {
      server.close();
      event('exit', { code: 0 });
      process.exit(0);
    };
    if (Number.isFinite(delayMs) && delayMs > 0) {
      setTimeout(finish, delayMs);
      return;
    }
    finish();
  });
  process.stdin.resume();
}
// TS kernel: the parent going away closes the IPC channel.
process.on('disconnect', () => process.exit(0));
