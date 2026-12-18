import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import type { ProviderConfig } from '@agent-office/shared';
import { ProviderRouter } from '../src/providers/provider-router.js';
import type { UploadManager } from '../src/uploads/upload-manager.js';
import {
  CodexLiveStreamParser,
  GenericStreamJsonParser,
  OpenCodeJsonStreamParser,
} from '../src/supervisor/cli-output-cleaner.js';
import { startFakeProvider } from '../../kernel-conformance/src/fake-provider.js';

// The conformance suite's stand-ins (packages/kernel-conformance) may not import this kernel, so the
// proof that they speak the formats this kernel reads lives here: the scripted supervisor CLI's
// codex, opencode and grok output goes through this kernel's own parsers, and the fake provider's
// chat answers through this kernel's ProviderRouter.

const repoRoot = path.resolve(import.meta.dirname, '..', '..', '..');
const scriptedStub = path.join(repoRoot, 'packages', 'kernel-conformance', 'stubs', 'scripted-cli.mjs');
const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-stub-formats-')));
after(() => rmSync(root, { recursive: true, force: true }));

/** Runs the scripted stub under a CLI name, as the supervisor, and returns its stdout chunks. */
async function runStub(cli: string, args: string[], script: unknown): Promise<{ chunks: string[]; code: number | null }> {
  const dir = mkdtempSync(path.join(root, cli + '-'));
  const wrapper = path.join(dir, cli + '.mjs');
  writeFileSync(wrapper, `await import(${JSON.stringify(pathToFileURL(scriptedStub).href)});\n`);
  const scriptFile = path.join(dir, 'script.json');
  writeFileSync(scriptFile, JSON.stringify(script));
  const env = { ...process.env, AGENT_OFFICE_ROLE: 'supervisor', AF_SCRIPT: scriptFile };
  delete env.AF_STUB_LOG;
  const child = spawn(process.execPath, [wrapper, ...args], { cwd: dir, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  const chunks: string[] = [];
  child.stdout.on('data', (b: Buffer) => chunks.push(b.toString('utf8')));
  const code = await new Promise<number | null>(resolve => child.once('exit', c => resolve(c)));
  return { chunks, code };
}

const ANSWER = '你好，这是一句闲聊的回答。\n第二行也在。';

describe('scripted supervisor CLI formats, read by this kernel\'s parsers', () => {
  it('codex: CodexLiveStreamParser keeps only the answer; the token line and the model line are where the kernel reads them', async () => {
    const { chunks, code } = await runStub('codex', ['exec', '-c', 'model_reasoning_effort=low', '--skip-git-repo-check', '--cd', '.', '你好'],
      { supervisorCli: { text: ANSWER, model: 'stub-codex-9', inputTokens: 100, outputTokens: 23 } });
    assert.equal(code, 0);
    const parser = new CodexLiveStreamParser();
    let streamed = '';
    for (const chunk of chunks) streamed += parser.feed(chunk).assistantDelta ?? '';
    streamed += parser.flush().assistantDelta ?? '';
    assert.equal(parser.getFinalAssistantText(), ANSWER);
    assert.equal(streamed, ANSWER);
    const raw = chunks.join('');
    // The same expression as ops-planning.ts reads the total with.
    const tokMatch = raw.match(/(?:tokens?\s*used|total[_\s]*tokens?)\s*[:=]?\s*[\r\n]*([\d,.]+)/i);
    assert.equal(Number(tokMatch?.[1]?.replace(/,/g, '')), 123);
    assert.match(raw, /^model: stub-codex-9$/m);
    assert.doesNotMatch(parser.getFinalAssistantText(), /先想一想/);
  });

  it('opencode: OpenCodeJsonStreamParser keeps only the answer and sums the step tokens', async () => {
    const { chunks, code } = await runStub('opencode', ['run', '--format', 'json', '你好'],
      { supervisorCli: { text: ANSWER, inputTokens: 40, outputTokens: 7 } });
    assert.equal(code, 0);
    const parser = new OpenCodeJsonStreamParser();
    for (const chunk of chunks) parser.feed(chunk);
    parser.flush();
    assert.equal(parser.hasStructuredEvents(), true);
    assert.equal(parser.getFinalAssistantText(), ANSWER);
    assert.deepEqual(parser.getAggregatedTokens(), { inputTokens: 40, outputTokens: 7, totalTokens: 47 });
  });

  it('grok: GenericStreamJsonParser joins the text pieces and reads the usage event', async () => {
    const { chunks, code } = await runStub('grok', ['-p', '你好', '--output-format', 'streaming-json'],
      { supervisorCli: { text: ANSWER, inputTokens: 30, outputTokens: 9 } });
    assert.equal(code, 0);
    const parser = new GenericStreamJsonParser();
    for (const chunk of chunks) parser.feed(chunk);
    parser.flush();
    assert.equal(parser.getFinalAssistantText(), ANSWER);
    assert.deepEqual(parser.getAggregatedTokens(), { inputTokens: 30, outputTokens: 9, totalTokens: 39 });
  });

  it('the answer defaults to reply.text, the exit code follows the script, and "" prints no thought', async () => {
    const { chunks, code } = await runStub('grok', ['-p', 'x', '--output-format', 'streaming-json'],
      { reply: { text: '来自 reply 的回答' }, supervisorCli: { exit: 3, thought: '' } });
    assert.equal(code, 3);
    assert.doesNotMatch(chunks.join(''), /"thought"/);
    const parser = new GenericStreamJsonParser();
    for (const chunk of chunks) parser.feed(chunk);
    parser.flush();
    assert.equal(parser.getFinalAssistantText(), '来自 reply 的回答');
  });

  it('without supervisorCli in the script these CLIs keep their old output', async () => {
    for (const cli of ['codex', 'opencode', 'grok']) {
      const { chunks, code } = await runStub(cli, ['-p', 'x'], { reply: { text: 'unused' } });
      assert.equal(code, 0);
      assert.equal(chunks.join(''), 'stub-cli: no model here\n', cli);
    }
  });
});

describe('fake provider chat completions, read by this kernel\'s ProviderRouter', () => {
  const cleanups: Array<() => unknown> = [];
  after(() => Promise.all(cleanups.map(fn => fn())));
  const uploads = { formatAttachmentsForApi: async () => ({ textContext: '', images: [] }) } as unknown as UploadManager;
  const providerFor = (baseUrl: string): ProviderConfig => ({
    id: 'stub', name: 'stub', type: 'openai-compatible', baseUrl, apiKey: 'sk-stub', models: ['stub-model'], isVerified: true, updatedAt: 0,
  });
  type Telemetry = { measurement?: string; promptTokens?: number; completionTokens?: number; totalTokens?: number; cachedPromptTokens?: number };

  it('JSON answer: text and usage (prompt, completion, cached) arrive as the kernel reads them', async () => {
    const fake = await startFakeProvider({ after: fn => cleanups.push(fn) }, { chat: { text: 'json answer', promptTokens: 31, completionTokens: 4, cachedTokens: 8 } });
    const router = new ProviderRouter(uploads);
    let telemetry: Telemetry | undefined;
    const text = await router.generateResponse({
      provider: providerFor(fake.baseUrl), modelId: 'stub-model', lockModelId: true, systemPrompt: 'sys', userPrompt: 'hi',
      onTelemetry: t => { telemetry = t; },
    });
    assert.equal(text, 'json answer');
    assert.equal(fake.chatRequests.length, 1);
    assert.equal(fake.chatRequests[0].stream, false);
    assert.equal(fake.chatRequests[0].authorization, 'Bearer sk-stub');
    assert.equal(fake.chatRequests[0].body.model, 'stub-model');
    assert.equal(telemetry?.measurement, 'api');
    assert.equal(telemetry?.promptTokens, 31);
    assert.equal(telemetry?.completionTokens, 4);
    assert.equal(telemetry?.totalTokens, 35);
    assert.equal(telemetry?.cachedPromptTokens, 8);
  });

  it('SSE answer: the pieces stream in order and the last chunk carries the usage', async () => {
    const fake = await startFakeProvider({ after: fn => cleanups.push(fn) }, { chat: { text: 'streamed answer text', promptTokens: 12, completionTokens: 6, pieces: 3 } });
    const router = new ProviderRouter(uploads);
    const pieces: string[] = [];
    let telemetry: Telemetry | undefined;
    const text = await router.generateResponse({
      provider: providerFor(fake.baseUrl), modelId: 'stub-model', lockModelId: true, systemPrompt: 'sys', userPrompt: 'hi',
      onChunk: c => pieces.push(c), onTelemetry: t => { telemetry = t; },
    });
    assert.equal(text, 'streamed answer text');
    assert.ok(pieces.length >= 3, 'streamed in pieces: ' + JSON.stringify(pieces));
    assert.equal(pieces.join(''), 'streamed answer text');
    assert.equal(fake.chatRequests[0].stream, true);
    assert.equal(telemetry?.measurement, 'api');
    assert.equal(telemetry?.promptTokens, 12);
    assert.equal(telemetry?.completionTokens, 6);
    assert.equal(telemetry?.totalTokens, 18);
  });

  it('an error status fails the call; without chat the route stays a 404', async () => {
    const failing = await startFakeProvider({ after: fn => cleanups.push(fn) }, { chat: { status: 401 } });
    await assert.rejects(new ProviderRouter(uploads).generateResponse({
      provider: providerFor(failing.baseUrl), modelId: 'stub-model', lockModelId: true, systemPrompt: 'sys', userPrompt: 'hi',
    }));
    const plain = await startFakeProvider({ after: fn => cleanups.push(fn) });
    const res = await fetch(plain.baseUrl + '/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{"messages":[]}' });
    assert.equal(res.status, 404);
    assert.deepEqual(plain.chatRequests, []);
    plain.setChat({ text: 'now on' });
    const on = await fetch(plain.baseUrl + '/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{"model":"m","messages":[{"role":"user","content":"x"}]}' });
    const body = await on.json() as { choices: Array<{ message: { content: string } }>; usage: { prompt_tokens: number } };
    assert.equal(body.choices[0].message.content, 'now on');
    assert.equal(body.usage.prompt_tokens, 17);
  });
});
