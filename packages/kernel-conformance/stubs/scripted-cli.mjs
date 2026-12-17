// A scripted stand-in for the supervisor CLI (claude) and for worker CLIs, used by the flow tests.
// It never contacts a network or a model. What it does is read from a JSON script file: AF_SCRIPT,
// else script.json next to AF_STUB_LOG. The test rewrites that file between steps. Every call is
// appended to AF_STUB_LOG.
//
// Script shape (every part optional):
// {
//   "plan":   { "markdown": "...", "tasks": [ProposedTask...] } | { "fail": true } | { "hang": true },
//   "reply":  { "text": "..." },
//   "review": { "verdict": "PASS" | "NEEDS_REWORK" | "BLOCKED" },
//   "workers": [{ "match": "text in the prompt", "write": { "file": "content" }, "lines": ["..."],
//                 "exit": 0, "hang": false, "lineDelayMs": 30 }]
// }
// The supervisor speaks Claude's stream-json format (system, stream_event text deltas, assistant,
// result), as the kernel reads it. Workers print plain text lines in their terminal.
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const name = path.basename(process.argv[1] ?? 'stub', path.extname(process.argv[1] ?? ''));
const role = process.env.AGENT_OFFICE_ROLE ?? '';
const flag = (f) => args.includes(f);
const value = (f) => { const i = args.indexOf(f); return i >= 0 ? args[i + 1] : undefined; };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function log(entry) {
  if (!process.env.AF_STUB_LOG) return;
  try { appendFileSync(process.env.AF_STUB_LOG, JSON.stringify({ name, role, pid: process.pid, cwd: process.cwd(), ...entry }) + '\n'); } catch { /* best effort */ }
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
    process.stdin.on('end', () => resolve(text));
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

async function hang() {
  log({ event: 'hang' });
  // Kept alive until the kernel stops it. Whatever reaches stdin (the worker's terminal) is echoed
  // back with a marker, so a test can see that its input arrived.
  if (role === 'worker') {
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => { process.stdout.write(`stub-echo:${chunk.trim()}\n`); });
    process.stdin.on('error', () => {});
  }
  setInterval(() => {}, 60_000);
  await new Promise(() => {});
}

/** The batch review: answer every acceptance criterion with the diff and every required check. */
function reviewAnswer(input, script) {
  const verdict = script.review?.verdict ?? 'PASS';
  const evidence = ['diff', ...(Array.isArray(input.requiredEvidenceIds) ? input.requiredEvidenceIds : [])];
  const criteria = Array.isArray(input.acceptanceCriteria) ? input.acceptanceCriteria : [];
  const reasons = criteria.map((c) => ({
    message: verdict === 'PASS' ? '差异与检查结果满足该验收项' : '该验收项未满足',
    evidenceIds: [...new Set(evidence)], taskIds: c.taskIds, criterionIds: [c.id],
  }));
  return JSON.stringify({ verdict, candidateSha: input.candidateSha, reasons: reasons.slice(0, verdict === 'PASS' ? reasons.length : 1) });
}

async function supervisor(script) {
  const toolFree = flag('--tools');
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

async function worker(script) {
  const prompt = args.join(' ');
  const rule = (script.workers ?? []).find((w) => !w.match || prompt.includes(w.match)) ?? {};
  log({ event: 'worker', match: rule.match ?? null });
  // The log's worker and exit lines let the test stop a worker that the kernel left running.
  process.on('exit', (code) => log({ event: 'exit', code }));
  for (const [file, content] of Object.entries(rule.write ?? {})) {
    const target = path.join(process.cwd(), file);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, content);
  }
  for (const line of rule.lines ?? ['开始处理任务', '已写入目标文件', '任务完成，结果已写入工作区。']) {
    await out(line);
    await sleep(rule.lineDelayMs ?? 30);
  }
  if (rule.hang) return hang();
  process.exitCode = rule.exit ?? 0;
}

if (flag('--version') || flag('-v')) {
  process.stdout.write('stub-cli 1.0.0\n');
} else {
  const script = readScript();
  log({ event: 'call', args: args.map((a) => (a.length > 80 ? a.slice(0, 80) + '…' : a)), model: value('--model') });
  if (role === 'supervisor' && name === 'claude') await supervisor(script);
  else if (role === 'worker') await worker(script);
  else process.stdout.write('stub-cli: no model here\n');
}
