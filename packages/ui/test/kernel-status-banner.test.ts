// KernelStatusBanner: each state renders its own icon (not colour alone), the right ARIA role,
// verbatim message text, and reduced-motion spin suppression on restarting.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  writable: true,
  value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
Object.assign(window, { innerWidth: 1200, setInterval, clearInterval });
class Observer {
  observe() {}
  unobserve() {}
  disconnect() {}
}
Object.assign(globalThis, { MutationObserver: Observer, ResizeObserver: Observer });
Object.defineProperty(Element.prototype, 'parentElement', {
  configurable: true,
  get(this: Element) {
    return this.parentNode instanceof Element ? this.parentNode : null;
  },
});

const { createRoot } = await import('react-dom/client');
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => {
  app.unmount();
  await settle();
  await vite.close();
});

test('KernelStatusBanner renders distinct icons, roles, reduced-motion spin, and verbatim text for all 3 states', async () => {
  type NoticePayload = { state: 'restarting' | 'restarted' | 'gave-up'; message: string };
  const holder: { push: ((notice: NoticePayload) => void) | null } = { push: null };
  (window as unknown as Record<string, unknown>).agentOfficeDesktop = {
    takeKernelNotice: async () => null,
    onKernelStatus: (cb: (notice: NoticePayload) => void) => {
      holder.push = cb;
      return () => {
        holder.push = null;
      };
    },
    retryKernel: async () => true,
  };

  const { KernelStatusBanner } = await vite.ssrLoadModule('/src/components/KernelStatusBanner.tsx');
  app.render(React.createElement(KernelStatusBanner as React.FC));
  await settle();
  assert.ok(holder.push, 'onKernelStatus listener registered');

  const cases: Array<{
    state: 'restarting' | 'restarted' | 'gave-up';
    role: 'status' | 'alert';
    iconClass: RegExp;
    expectReducedMotion: boolean;
    message: string;
  }> = [
    {
      state: 'restarting',
      role: 'status',
      iconClass: /\blucide-refresh-cw\b/,
      expectReducedMotion: true,
      message: '正在重新启动后台服务，请稍候，暂时无法操作。',
    },
    {
      state: 'restarted',
      role: 'status',
      iconClass: /\blucide-circle-check\b/,
      expectReducedMotion: false,
      message: '后台服务已重新启动，界面已重新连接。',
    },
    {
      state: 'gave-up',
      role: 'alert',
      iconClass: /\blucide-triangle-alert\b/,
      expectReducedMotion: false,
      message: '上一次的后台服务还没有完全退出，所以这次没有启动。请稍等片刻后点“重试”。',
    },
  ];

  const seenIconClasses = new Set<string>();
  for (const c of cases) {
    holder.push!({ state: c.state, message: c.message });
    await settle();

    const banner = container.querySelector('[data-testid="kernel-status-banner"]');
    assert.ok(banner, `${c.state}: banner rendered`);
    assert.equal(banner.getAttribute('role'), c.role, `${c.state}: role`);
    assert.equal(banner.getAttribute('data-kernel-notice-state'), c.state);

    const paragraph = banner.querySelector('p');
    assert.ok(paragraph, `${c.state}: message paragraph rendered`);
    assert.equal(paragraph.textContent, c.message, `${c.state}: message text shown verbatim`);

    const svg = banner.querySelector('svg');
    assert.ok(svg, `${c.state}: icon svg rendered`);
    const cls = svg.getAttribute('class') ?? '';
    assert.match(cls, c.iconClass, `${c.state}: expected icon class ${c.iconClass}, got "${cls}"`);
    assert.equal(svg.getAttribute('aria-hidden'), 'true');
    if (c.expectReducedMotion) {
      assert.match(cls, /\banimate-spin\b/);
      assert.match(cls, /\bmotion-reduce:animate-none\b/);
    } else {
      assert.doesNotMatch(cls, /\banimate-spin\b/);
    }
    const lucideIcon = cls.split(/\s+/).find((name) => name.startsWith('lucide-')) ?? '';
    assert.ok(lucideIcon, `${c.state}: has lucide icon class`);
    assert.equal(seenIconClasses.has(lucideIcon), false, `${c.state}: icon must be distinct from other states`);
    seenIconClasses.add(lucideIcon);
  }
});
