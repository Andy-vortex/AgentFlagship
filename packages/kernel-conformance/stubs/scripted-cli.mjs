// A scripted stand-in for the supervisor CLI (claude) and for worker CLIs, used by the flow tests.
// It never contacts a network or a model. What it does is read from a JSON script file: AF_SCRIPT,
// else script.json next to AF_STUB_LOG. The test rewrites that file between steps. Every call is
// appended to AF_STUB_LOG.
//
// Script shape (every part optional):
// {
//   "plan":   { "markdown": "...", "tasks": [ProposedTask...] } | { "fail": true } | { "hang": true },
//   "reply":  { "text": "..." },
//   "review": { "verdict": "PASS" | "NEEDS_REWORK" | "BLOCKED", "blame": "the only task that is not passed" },
//   "workers": [{ "match": "text in the prompt", "write": { "file": "content" }, "lines": ["..."],
//                 "exit": 0, "hang": false, "leaveAt": "words that end a hang", "lineDelayMs": 30, "env": ["NAME"] }]
// }
// The supervisor speaks Claude's stream-json format (system, stream_event text deltas, assistant,
// result), as the kernel reads it. Workers print plain text lines in their terminal.
import { spawn as spawnChild } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { readCompleteLines } from '../src/json-lines.mjs';

const args = process.argv.slice(2);
const name = path.basename(process.argv[1] ?? 'stub', path.extname(process.argv[1] ?? ''));
const role = process.env.AGENT_OFFICE_ROLE ?? '';
// Names this call in both logs. The pid does not: Windows gives the pid of an ended process to a later one.
const callId = randomUUID();
const flag = (f) => args.includes(f);
const value = (f) => { const i = args.indexOf(f); return i >= 0 ? args[i + 1] : undefined; };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function log(entry) {
  if (!process.env.AF_STUB_LOG) return;
  try { appendFileSync(process.env.AF_STUB_LOG, JSON.stringify({ name, role, pid: process.pid, callId, cwd: process.cwd(), ...entry }) + '\n'); } catch { /* best effort */ }
}

function readScript() {
  const file = process.env.AF_SCRIPT || (process.env.AF_STUB_LOG && path.join(path.dirname(process.env.AF_STUB_LOG), 'script.json'));
  if (!file || !existsSync(file)) return {};
  try { return JSON.parse(readFileSync(file, 'utf8')); } catch { return {}; }
}

function readStdin() {
  return new Promise((resolve) => {
    if (process.stdin.isTTY) return resolve('');
    let text = '';
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => { text += chunk; });
    process.stdin.on('end', () => { recordPrompt({ stdin: text }); resolve(text); });
    process.stdin.on('error', () => resolve(text));
  });
}

const out = (line) => new Promise((resolve) => { process.stdout.write(line + '\n', () => resolve()); });

/** Prints `text` as Claude's stream-json: an init line, text deltas in a few pieces, the assistant message, the result. */
async function streamClaude(text, { pieces = 6, delayMs = 15, exitCode = 0 } = {}) {
  await out(JSON.stringify({ type: 'system', subtype: 'init', model: 'stub-model', session_id: 'stub' }));
  await out(JSON.stringify({ type: 'stream_event', event: { type: 'message_start', message: { usage: { input_tokens: 12, output_tokens: 1 } } } }));
  await out(JSON.stringify({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } } }));
  const size = Math.max(1, Math.ceil(text.length / pieces));
  for (let i = 0; i < text.length; i += size) {
    await out(JSON.stringify({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: text.slice(i, i + size) } } }));
    await sleep(delayMs);
  }
  await out(JSON.stringify({ type: 'stream_event', event: { type: 'content_block_stop', index: 0 } }));
  await out(JSON.stringify({ type: 'stream_event', event: { type: 'message_delta', usage: { output_tokens: Math.ceil(text.length / 4) } } }));
  await out(JSON.stringify({ type: 'assistant', message: { content: [{ type: 'text', text }], usage: { input_tokens: 12, output_tokens: Math.ceil(text.length / 4) } } }));
  await out(JSON.stringify({ type: 'result', subtype: 'success', is_error: false, result: text, usage: { input_tokens: 12, output_tokens: Math.ceil(text.length / 4) } }));
  process.exitCode = exitCode;
}

/** `leaveAt`: words at which a worker is done and exits 0. */
async function hang(leaveAt) {
  log({ event: 'hang' });
  // Kept alive until the kernel stops it. Whatever reaches stdin (the worker's terminal) is echoed
  // back with a marker, so a test can see that its input arrived.
  if (role === 'worker') {
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => {
      process.stdout.write(`stub-echo:${chunk.trim()}\n`, () => { if (leaveAt && chunk.includes(leaveAt)) process.exit(0); });
    });
    process.stdin.on('error', () => {});
  }
  setInterval(() => {}, 60_000);
  await new Promise(() => {});
}

/** The batch review: answer every acceptance criterion with the diff and every required check. */
function reviewAnswer(input, script) {
  const verdict = script.review?.verdict ?? 'PASS';
  const blame = script.review?.blame;
  const evidence = ['diff', ...(Array.isArray(input.requiredEvidenceIds) ? input.requiredEvidenceIds : [])];
  const criteria = Array.isArray(input.acceptanceCriteria) ? input.acceptanceCriteria : [];
  const omitByCriterion = script.review?.omitEvidenceByCriterion ?? {};
  const reasons = criteria.map((c) => {
    const omit = Array.isArray(omitByCriterion[c.id]) ? omitByCriterion[c.id] : [];
    const filtered = evidence.filter((id) => !omit.includes(id));
    return {
      message: script.review?.message ?? (verdict === 'PASS' ? '差异与检查结果满足该验收项' : '该验收项未满足'),
      evidenceIds: [...new Set(filtered)],
      taskIds: c.taskIds,
      criterionIds: [c.id],
    };
  });
  return JSON.stringify({ verdict, candidateSha: input.candidateSha, reasons: verdict === 'PASS' ? reasons : (blame ? reasons.filter((r) => r.taskIds.includes(blame)) : reasons).slice(0, 1) });
}

async function supervisor(script) {
  // `--tools Read,Grep,Glob` is an answer that may only read (orchestrator/unattended.rs), no planning.
  const toolFree = args.includes('--tools') && !args[args.indexOf('--tools') + 1];
  if (toolFree && flag('--system-prompt')) {
    // Batch review: the prompt is JSON on stdin.
    const input = await readStdin();
    let parsed = {};
    try { parsed = JSON.parse(input); } catch { /* answered as invalid below */ }
    log({ event: 'review', candidateSha: parsed.candidateSha });
    return streamClaude(reviewAnswer(parsed, script), { pieces: 2, delayMs: 5 });
  }
  if (toolFree) {
    const prompt = args[args.indexOf('-p') + 1]?.startsWith('--') ? await readStdin() : args[args.indexOf('-p') + 1] ?? '';
    const plan = script.plan ?? {};
    log({ event: 'plan', promptBytes: Buffer.byteLength(prompt) });
    if (plan.hang) return hang();
    if (plan.fail) {
      await out(JSON.stringify({ type: 'result', subtype: 'error_during_execution', is_error: true, result: '' }));
      process.exitCode = 1;
      return;
    }
    const body = JSON.stringify({ planMarkdown: plan.markdown ?? '## 方案\n\n按任务逐项交付。', proposedTasks: plan.tasks ?? [] });
    return streamClaude(body, { pieces: 8, delayMs: plan.delayMs ?? 20 });
  }
  // Direct answer to a light question.
  log({ event: 'reply' });
  return streamClaude(script.reply?.text ?? '这是主控的直接回答。', { pieces: 4 });
}

const probeChildScript = path.join(path.dirname(fileURLToPath(import.meta.url)), 'probe-child.mjs');

async function spawnDescendants(specs) {
  const stubLog = process.env.AF_STUB_LOG;
  const root = stubLog ? path.dirname(stubLog) : process.cwd();
  const probesDir = path.join(root, 'probes');
  mkdirSync(probesDir, { recursive: true });
  for (const spec of specs) {
    const targetName = String(spec.name || 'descendant');
    const kind = String(spec.kind || 'same-group');
    const probeFile = path.join(probesDir, `${targetName}.log`);
    const cfgFile = path.join(probesDir, `${targetName}.cfg.json`);
    const childCwd = spec.cwd === 'root' ? root : process.cwd();
    const cfg = {
      name: targetName,
      kind,
      probeFile,
      stubLog,
      root,
      ignore: Array.isArray(spec.ignore) ? spec.ignore : [],
      writeEveryMs: spec.writeEveryMs ?? 100,
      workerPid: process.pid,
      workerPpid: process.ppid,
      role,
      cliName: name,
      ...(kind === 'double-fork' ? { doubleForkStep: 'intermediate' } : {}),
    };
    writeFileSync(cfgFile, JSON.stringify(cfg));
    const before = loggedCalls((l) => l.event === 'spawned' && l.name === targetName);
    let child;
    if (kind === 'same-group') {
      child = spawnChild(process.execPath, [probeChildScript, cfgFile], {
        cwd: childCwd, detached: false, stdio: 'ignore', windowsHide: true,
      });
      child.unref();
    } else if (kind === 'setsid' || kind === 'double-fork' || kind === 'detached-win') {
      child = spawnChild(process.execPath, [probeChildScript, cfgFile], {
        cwd: childCwd, detached: true, stdio: 'ignore', windowsHide: true,
      });
      child.unref();
    } else if (kind === 'cmd-start-b-win' || kind === 'new-console-win') {
      const comspec = process.env.COMSPEC || 'cmd.exe';
      // Always use /b + windowsHide: true so no visible console window is created on desktop runs.
      child = spawnChild(comspec, ['/c', 'start', '/b', '""', process.execPath, probeChildScript, cfgFile], {
        cwd: childCwd, detached: kind === 'new-console-win', stdio: 'ignore', windowsHide: true,
      });
      child.unref();
    } else if (kind === 'sudo') {
      // On macOS sudo stays in the worker's process group and session. A descendant that calls
      // setsid() and then becomes root leaves macOS (no subreaper, root's environment and folder
      // unreadable) with no link back to the worker: that is the platform's documented limit, not
      // what this case is about. On Linux the shim's subtree finds it either way, so Linux keeps
      // the harder form (own session and root).
      child = spawnChild('sudo', ['-n', process.execPath, probeChildScript, cfgFile], {
        cwd: childCwd, detached: process.platform !== 'darwin', stdio: 'ignore',
      });
      child.unref();
    } else {
      throw new Error(`unknown spawn kind: ${kind}`);
    }
    child.on('error', (err) => log({ event: 'spawn-error', name: targetName, kind, error: String(err) }));
    const deadline = Date.now() + 15_000;
    while (loggedCalls((l) => l.event === 'spawned' && l.name === targetName) <= before && Date.now() < deadline) {
      await sleep(30);
    }
  }
}

async function worker(script) {
  const prompt = args.join(' ');
  const rule = (script.workers ?? []).find((w) => !w.match || prompt.includes(w.match)) ?? {};
  log({ event: 'worker', match: rule.match ?? null, model: value('-m') ?? value('--model') ?? null, ppid: process.ppid, promptChars: prompt.length, execPath: process.execPath, script: process.argv[1] });
  if (Array.isArray(rule.env) && rule.env.length) {
    log({ event: 'env', match: rule.match ?? null, env: Object.fromEntries(rule.env.map((k) => [String(k), process.env[String(k)] ?? null])) });
  }
  // The log's worker and exit lines let the test stop a worker that the kernel left running.
  process.on('exit', (code) => log({ event: 'exit', code }));
  for (const [file, content] of Object.entries(rule.write ?? {})) {
    const target = path.join(process.cwd(), file);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, content);
  }
  if (Array.isArray(rule.spawn) && rule.spawn.length) {
    await spawnDescendants(rule.spawn);
  }
  for (const line of rule.lines ?? ['开始处理任务', '已写入目标文件', '任务完成，结果已写入工作区。']) {
    await out(line);
    await sleep(rule.lineDelayMs ?? 30);
  }
  if (typeof rule.waitForFile === 'string' && rule.waitForFile) {
    const root = process.env.AF_STUB_LOG ? path.dirname(process.env.AF_STUB_LOG) : process.cwd();
    const flagPath = path.isAbsolute(rule.waitForFile) ? rule.waitForFile : path.join(root, rule.waitForFile);
    log({ event: 'waiting-file', file: flagPath });
    while (!existsSync(flagPath)) {
      await sleep(50);
    }
  }
  if (rule.hang) return hang(rule.leaveAt);
  process.exitCode = rule.exit ?? 0;
}

// Supervisor CLIs other than claude, opt-in. Only when the script has a `supervisorCli` object does a
// supervisor call to codex, opencode or grok answer, in that CLI's own output format as the
// TypeScript kernel parses it (packages/kernel/src/supervisor/cli-output-cleaner.ts). Without it they
// print "stub-cli: no model here" as before.
//   "supervisorCli": { "text": "...", "model": "stub-codex-9", "inputTokens": 21, "outputTokens": 9,
//                      "thought": "...", "exit": 0, "delayMs": 10 }
// `text` defaults to reply.text, then to the claude stub's default answer. `thought` is reasoning the
// CLI prints besides the answer (a cleaner must leave it out); "" prints none.
const SUPERVISOR_FORMATS = {
  /** `codex exec`: plain text in sections (header, user, thinking, codex, tokens used). CodexLiveStreamParser. */
  async codex(text, o) {
    const prompt = (args[args.length - 1] ?? '').split('\n')[0].slice(0, 80);
    const effort = args.find((a) => a.startsWith('model_reasoning_effort='))?.split('=')[1] ?? 'medium';
    for (const line of ['OpenAI Codex v0.0.0-stub (research preview)', '--------', `workdir: ${process.cwd()}`, `model: ${o.model}`,
      'provider: stub', 'approval: never', 'sandbox: read-only', `reasoning effort: ${effort}`, '--------', 'user', prompt, '']) await out(line);
    if (o.thought) for (const line of ['thinking', o.thought, '']) await out(line);
    await out('codex');
    for (const line of text.split('\n')) { await out(line); await sleep(o.delayMs); }
    await out('tokens used');
    await out(String(o.inputTokens + o.outputTokens));
  },
  /** `opencode run --format json`: NDJSON step_start, text, step_finish with tokens. OpenCodeJsonStreamParser. */
  async opencode(text, o) {
    const base = { timestamp: Date.now(), sessionID: 'ses_stub' };
    const part = (type, extra) => ({ id: 'prt_stub_' + type, sessionID: 'ses_stub', messageID: 'msg_stub', type, ...extra });
    await out(JSON.stringify({ type: 'step_start', ...base, part: part('step-start', {}) }));
    if (o.thought) await out(JSON.stringify({ type: 'reasoning', ...base, part: part('reasoning', { text: o.thought }) }));
    await sleep(o.delayMs);
    await out(JSON.stringify({ type: 'text', ...base, part: part('text', { text }) }));
    await out(JSON.stringify({ type: 'step_finish', ...base, part: part('step-finish', { reason: 'stop', cost: 0,
      tokens: { input: o.inputTokens, output: o.outputTokens, reasoning: 0, cache: { read: 0, write: 0 } } }) }));
  },
  /** `grok -p … --output-format streaming-json`: NDJSON text pieces in `data`, then usage and end. GenericStreamJsonParser. */
  async grok(text, o) {
    await out(JSON.stringify({ type: 'available_commands', data: [] }));
    if (o.thought) await out(JSON.stringify({ type: 'thought', data: o.thought }));
    const size = Math.max(1, Math.ceil(text.length / 4));
    for (let i = 0; i < text.length; i += size) {
      await out(JSON.stringify({ type: 'text', data: text.slice(i, i + size) }));
      await sleep(o.delayMs);
    }
    await out(JSON.stringify({ type: 'usage', usage: { input_tokens: o.inputTokens, output_tokens: o.outputTokens, total_tokens: o.inputTokens + o.outputTokens } }));
    await out(JSON.stringify({ type: 'end' }));
  },
};

function wantsSupervisorCli(script) {
  return role === 'supervisor' && Object.hasOwn(SUPERVISOR_FORMATS, name) && !!script.supervisorCli && typeof script.supervisorCli === 'object';
}

async function supervisorCli(script) {
  const given = script.supervisorCli;
  const text = given.text ?? script.reply?.text ?? '这是主控的直接回答。';
  const o = {
    model: given.model ?? value('-m') ?? `stub-${name}-model`,
    inputTokens: given.inputTokens ?? 12,
    outputTokens: given.outputTokens ?? Math.ceil(text.length / 4),
    thought: given.thought ?? '先想一想该怎么回答。',
    delayMs: given.delayMs ?? 10,
  };
  log({ event: 'reply', format: name });
  await SUPERVISOR_FORMATS[name](text, o);
  process.exitCode = given.exit ?? 0;
}

// Environment snapshot, opt-in (off when omitted): when a worker rule lists variable names in
// `env: ["NAME"]`, the stub logs one extra `{ event: "env", match, env }` line containing only
// those names mapped to their process.env values (or null when unset).

// Answers in sequence, opt-in (added by block W10 for the salary tests; without these fields the
// script is used exactly as before). The stub is a new process on every call, so it counts its own
// earlier calls in AF_STUB_LOG:
//   "review":  { "verdicts": ["NEEDS_REWORK", "PASS"] }  The n-th batch review of the kernel answers
//              verdicts[n] (n counts the review lines already logged); past the end the last verdict
//              repeats. Takes the place of review.verdict. Logs { event: "verdict", index, verdict }.
//   worker rule { "match": "...", ..., "attempts": [{ "write": {} }, {}] }  The n-th call this rule
//              answers runs the rule with attempts[n] laid over it (match stays); past the end the rule
//              as written. Calls are counted per rule `match` (a rule without match counts as one rule), so a
//              later script reuses a match only for the same task. Logs { event: "attempt", match, index }.
function loggedCalls(test) {
  if (!process.env.AF_STUB_LOG) return 0;
  return readCompleteLines(process.env.AF_STUB_LOG)
    .map((line) => { try { return JSON.parse(line); } catch { return {}; } }).filter(test).length;
}

function applySequences(script) {
  const verdicts = script.review?.verdicts;
  if (role === 'supervisor' && name === 'claude' && flag('--tools') && flag('--system-prompt') && Array.isArray(verdicts) && verdicts.length) {
    const index = loggedCalls((l) => l.event === 'review');
    const verdict = verdicts[Math.min(index, verdicts.length - 1)];
    script.review = { ...script.review, verdict };
    log({ event: 'verdict', index, verdict });
  }
  if (role === 'worker' && Array.isArray(script.workers)) {
    const prompt = args.join(' ');
    const at = script.workers.findIndex((w) => !w.match || prompt.includes(w.match));
    const rule = script.workers[at];
    if (rule && Array.isArray(rule.attempts) && rule.attempts.length) {
      const match = rule.match ?? null;
      const index = loggedCalls((l) => l.event === 'attempt' && l.match === match);
      if (index < rule.attempts.length) script.workers[at] = { ...rule, ...rule.attempts[index], match: rule.match };
      log({ event: 'attempt', match, index });
    }
  }
}

// Full prompts, opt-in: with AF_STUB_PROMPT_LOG set to a file, every call appends one line with its
// whole argv, and a call that reads stdin (a plan or review prompt) one more line with that text;
// lines of one call share its callId, here and in AF_STUB_LOG. AF_STUB_LOG keeps only the first 80 characters of each argument.
function recordPrompt(entry) {
  if (!process.env.AF_STUB_PROMPT_LOG) return;
  try { appendFileSync(process.env.AF_STUB_PROMPT_LOG, JSON.stringify({ name, role, pid: process.pid, callId, ...entry }) + '\n'); } catch { /* best effort */ }
}
if (!flag('--version') && !flag('-v')) recordPrompt({ args });

if (flag('--version') || flag('-v')) {
  process.stdout.write('stub-cli 1.0.0\n');
} else {
  const script = readScript();
  applySequences(script);
  log({ event: 'call', args: args.map((a) => (a.length > 80 ? a.slice(0, 80) + '…' : a)), model: value('--model') });
  if (role === 'supervisor' && name === 'claude') await supervisor(script);
  else if (role === 'worker') await worker(script);
  else if (wantsSupervisorCli(script)) await supervisorCli(script);
  else process.stdout.write('stub-cli: no model here\n');
}
