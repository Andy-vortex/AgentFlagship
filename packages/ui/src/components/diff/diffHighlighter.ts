// 改编自 Orca（https://github.com/stablyai/orca）提交 3381ac9 的 src/renderer/src/components/native-chat/tools/diffs/native-chat-diff-worker-pool.ts
// Copyright (c) 2026 Lovecast Inc. MIT 许可，全文见 THIRD-PARTY-NOTICES.md 第 7 节
// 本项目的改动：移除 WASM highlights 与 Worker 池，改为纯 JS 的 shiki-js 引擎、5 秒超时永久退回和只读一次的测试失败开关

import { useSyncExternalStore } from 'react';
import { getFiletypeFromFileName, preloadHighlighter, type HighlighterTypes } from '@pierre/diffs';
import type { DiffHighlighterState } from './diffHighlightPlan';

export const DIFF_LIGHT_THEME = 'light-plus';
export const DIFF_DARK_THEME = 'dark-plus';

export const DIFF_RENDER_OPTIONS = {
  theme: { light: DIFF_LIGHT_THEME, dark: DIFF_DARK_THEME },
  preferredHighlighter: 'shiki-js' as HighlighterTypes,
  maxLineDiffLength: 300,
} as const;

const HIGHLIGHTER_LOAD_TIMEOUT_MS = 5_000;

let state: DiffHighlighterState = 'loading';
const listeners = new Set<() => void>();
const warmedLangs = new Set<string>();
const inFlightLangs = new Set<string>();

let testFailFlagRead = false;
let testFailFlagValue = false;

/**
 * Test-only switch read once (`window.__AO_DIFF_HIGHLIGHT_FAIL__`).
 * When truthy, treats the syntax highlighter as permanently failed so fallback UI can be verified.
 */
function isTestForcedFailure(): boolean {
  if (!testFailFlagRead) {
    testFailFlagRead = true;
    const g =
      typeof window !== 'undefined'
        ? (window as { __AO_DIFF_HIGHLIGHT_FAIL__?: unknown })
        : undefined;
    testFailFlagValue = Boolean(g?.__AO_DIFF_HIGHLIGHT_FAIL__);
  }
  return testFailFlagValue;
}

function setState(next: DiffHighlighterState): void {
  if (state === 'failed' || state === next) {
    return;
  }
  state = next;
  listeners.forEach((listener) => listener());
}

export function useDiffHighlighterState(): DiffHighlighterState {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => state,
  );
}

export function warmDiffHighlighter(path: string): void {
  if (state === 'failed') {
    return;
  }
  if (isTestForcedFailure()) {
    setState('failed');
    return;
  }

  const language = getFiletypeFromFileName(path);
  if (warmedLangs.has(language) || inFlightLangs.has(language)) {
    return;
  }
  inFlightLangs.add(language);

  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeoutPromise = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      reject(new Error('Diff highlighter load timed out'));
    }, HIGHLIGHTER_LOAD_TIMEOUT_MS);
  });

  let loadPromise: Promise<void>;
  try {
    loadPromise = preloadHighlighter({
      themes: [DIFF_LIGHT_THEME, DIFF_DARK_THEME],
      langs: [language],
      preferredHighlighter: DIFF_RENDER_OPTIONS.preferredHighlighter,
    });
  } catch {
    if (timer !== undefined) clearTimeout(timer);
    inFlightLangs.delete(language);
    setState('failed');
    return;
  }

  void Promise.race([loadPromise, timeoutPromise]).then(
    () => {
      if (timer !== undefined) clearTimeout(timer);
      inFlightLangs.delete(language);
      warmedLangs.add(language);
      setState('ready');
    },
    () => {
      if (timer !== undefined) clearTimeout(timer);
      inFlightLangs.delete(language);
      setState('failed');
    },
  );
}
