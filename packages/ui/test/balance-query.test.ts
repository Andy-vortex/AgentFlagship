// BAL1: the balance query sends the user's key to OpenRouter. Where a key is typed that is said, and one switch ends it.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { BalanceQuerySwitch, INITIAL_BALANCE_QUERY, asksBalance, keyNotice, type BalanceQueryState } from '../src/utils/balanceQuery.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { BalanceQuerySetting } = await vite.ssrLoadModule('/src/components/BalanceQuerySetting.tsx');

test('the providers told about are the ones the kernel asks', () => {
  // The same addresses as only_a_provider_on_openrouter_is_asked in crates/kernel/src/providers/balance.rs.
  for (const yes of ['https://openrouter.ai/api/v1', ' https://OpenRouter.ai/api/v1 ', 'https://eu.openrouter.ai/v1']) assert.equal(asksBalance(yes), true, yes);
  for (const no of ['https://api.deepseek.com/v1', 'https://openrouter.ai.example.net/v1', 'https://notopenrouter.ai/v1',
    'https://example.com/openrouter.ai', 'http://127.0.0.1:9/v1', 'openrouter.ai', '']) assert.equal(asksBalance(no), false, no);
});

test('where the key is typed: said for OpenRouter, also before the switch is read, and right when it is off', () => {
  for (const enabled of [true, null]) assert.match(keyNotice('https://openrouter.ai/api/v1', enabled)!, /会用这个 Key 向该服务商（openrouter\.ai）查询余额.*不定时查/);
  assert.equal(keyNotice('https://openrouter.ai/api/v1', false), '余额查询已关掉，不会用这个 Key 查询余额。');
  assert.equal(keyNotice('https://api.deepseek.com', true), null);
  // The form shows it beside the key, as its description.
  const form = readFileSync(path.join(root, 'src/components/SettingsModal.tsx'), 'utf8');
  assert.match(form, /keyNotice\(provBaseUrl, balanceQuery\.state\.enabled\)/);
  assert.match(form, /value=\{provApiKey\}[\s\S]{0,200}aria-describedby=\{balanceNotice \? 'provider-key-balance' : undefined\}/);
  assert.match(form, /id="provider-key-balance"[^>]*>\s*\{balanceNotice\}/);
});

const render = (state: BalanceQueryState) => renderToStaticMarkup(React.createElement(BalanceQuerySetting, { state, onChange: () => {}, onRetry: () => {} }));

test('the switch says on or off in words, and shows neither before it is known', () => {
  const on = render({ enabled: true, busy: false, error: null });
  assert.match(on, /<input[^>]*checked=""/);
  assert.match(on, />开着</);
  assert.match(on, /向 openrouter\.ai 查询/);
  const off = render({ enabled: false, busy: false, error: null });
  assert.doesNotMatch(off, /checked=""/);
  assert.match(off, />已关掉</);
  const loading = render(INITIAL_BALANCE_QUERY);
  assert.match(loading, /正在读取…/);
  assert.doesNotMatch(loading, /<input|开着<|已关掉</);
  const failed = render({ enabled: null, busy: false, error: '读不到' });
  assert.match(failed, /<button[^>]*>重新读取/);
  assert.match(failed, /role="alert"[^>]*>读不到/);
});

test('the switch shows what the kernel answers; after a failed save it is read again, not guessed', async () => {
  let kernel = true;
  let broken = '' as '' | 'save' | 'answer' | 'all';
  const saves: boolean[] = [];
  const api = {
    read: async () => { if (broken === 'all') throw new Error('连不上内核'); return { enabled: kernel }; },
    save: async (enabled: boolean) => {
      saves.push(enabled);
      if (broken === 'save' || broken === 'all') throw new Error('连不上内核');
      kernel = enabled;
      if (broken === 'answer') throw new Error('连接断了');
      return { enabled };
    },
  };
  const control = new BalanceQuerySwitch(api, () => {});
  await control.load();
  assert.deepEqual(control.state, { enabled: true, busy: false, error: null });
  const saving = control.save(false);
  assert.equal(control.state.enabled, true, 'not off before the kernel says so');
  await control.save(true);
  await saving;
  assert.deepEqual(saves, [false], 'one save at a time');
  assert.deepEqual(control.state, { enabled: false, busy: false, error: null });

  broken = 'save';
  await control.save(true);
  assert.deepEqual(control.state, { enabled: false, busy: false, error: '没有保存成功：连不上内核' });
  broken = 'all';
  await control.save(true);
  assert.deepEqual(control.state, { enabled: null, busy: false, error: '读不到这个开关现在是开还是关：连不上内核' });
  broken = 'answer';
  kernel = false;
  await control.load();
  await control.save(true);
  assert.deepEqual(control.state, { enabled: true, busy: false, error: null }, 'saved, only the answer was lost: no failure is claimed');
});
