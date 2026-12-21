// 改编自 Orca（https://github.com/stablyai/orca）提交 3381ac9 的 src/renderer/src/components/native-chat/tools/diffs/NativeChatDiffCardBody.tsx
// Copyright (c) 2026 Lovecast Inc. MIT 许可，全文见 THIRD-PARTY-NOTICES.md 第 7 节
// 本项目的改动：适配 React 18、改用纯 JS 的 shiki-js 与 jsdiff 引擎、接入本项目配色变量和错误边界退回纯文本

import React, { Component, useEffect, useMemo, useState, type ReactNode } from 'react';
import { processFile, type PostRenderPhase } from '@pierre/diffs';
import { FileDiff, type FileDiffOptions } from '@pierre/diffs/react';
import {
  DIFF_RENDER_OPTIONS,
  useDiffHighlighterState,
  warmDiffHighlighter,
} from './diffHighlighter';
import { shouldFallBack, type DiffHighlightPlan } from './diffHighlightPlan';

const BASE_DIFF_OPTIONS = {
  ...DIFF_RENDER_OPTIONS,
  diffStyle: 'unified',
  overflow: 'wrap',
  disableFileHeader: true,
  hunkSeparators: 'simple',
  diffIndicators: 'classic',
  parseDiffOptions: { preferredDiffLib: 'jsdiff' },
  unsafeCSS:
    '[data-line],[data-no-newline],[data-gutter-buffer],[data-column-number]{--mix-light:0%;--mix-dark:0%}',
} as const satisfies FileDiffOptions<undefined, undefined>;

const DIFF_STYLE: React.CSSProperties & Record<`--${string}`, string> = {
  colorScheme: 'inherit',
  '--diffs-font-family':
    'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace',
  '--diffs-header-font-family': 'inherit',
  '--diffs-font-size': 'var(--ao-fs-caption)',
  '--diffs-line-height': 'calc(var(--ao-fs-caption) * 1.6)',
  '--diffs-tab-size': '4',
  '--diffs-gap-block': '0px',
  '--diffs-light-bg': 'transparent',
  '--diffs-dark-bg': 'transparent',
  '--diffs-bg-context-override': 'transparent',
  '--diffs-bg-context-gutter-override': 'transparent',
  '--diffs-bg-buffer-override': 'transparent',
  '--diffs-bg-separator-override': 'var(--ao-diff-separator)',
  '--diffs-light': 'var(--ao-text-primary)',
  '--diffs-dark': 'var(--ao-text-primary)',
  '--diffs-fg-number-override': 'var(--ao-text-muted)',
  '--diffs-addition-color-override': 'var(--ao-diff-added)',
  '--diffs-deletion-color-override': 'var(--ao-diff-removed)',
  '--diffs-bg-addition-override': 'var(--ao-diff-added-bg)',
  '--diffs-bg-deletion-override': 'var(--ao-diff-removed-bg)',
  '--diffs-bg-addition-number-override': 'var(--ao-diff-added-gutter)',
  '--diffs-bg-deletion-number-override': 'var(--ao-diff-removed-gutter)',
  '--diffs-bg-addition-emphasis-override': 'var(--ao-diff-added-emphasis)',
  '--diffs-bg-deletion-emphasis-override': 'var(--ao-diff-removed-emphasis)',
};

const GAP_LABEL = '未显示的行';

function labelRenderedDiff(host: HTMLElement, phase: PostRenderPhase): void {
  const root = host.shadowRoot;
  if (phase === 'unmount' || !root) {
    return;
  }
  for (const gutter of root.querySelectorAll('[data-gutter]')) {
    gutter.setAttribute('aria-hidden', 'true');
  }
  for (const separator of root.querySelectorAll('[data-content] [data-separator]')) {
    separator.setAttribute('role', 'separator');
    separator.setAttribute('aria-label', GAP_LABEL);
  }
}

function readDocumentTheme(): 'light' | 'dark' {
  if (typeof document === 'undefined') {
    return 'light';
  }
  const root = document.documentElement;
  return root.classList.contains('dark') || root.dataset.theme === 'dark' ? 'dark' : 'light';
}

function useDocumentTheme(): 'light' | 'dark' {
  const [theme, setTheme] = useState<'light' | 'dark'>(readDocumentTheme);
  useEffect(() => {
    if (typeof document === 'undefined' || typeof MutationObserver === 'undefined') {
      return;
    }
    const root = document.documentElement;
    const sync = () => setTheme(readDocumentTheme());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ['class', 'data-theme'] });
    return () => observer.disconnect();
  }, []);
  return theme;
}

class DiffErrorBoundary extends Component<
  { fallback: ReactNode; children: ReactNode },
  { failed: boolean }
> {
  state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  render() {
    if (this.state.failed) {
      return this.props.fallback;
    }
    return this.props.children;
  }
}

export interface HighlightedDiffProps {
  path: string;
  plan: DiffHighlightPlan;
  fallback: ReactNode;
}

export default function HighlightedDiff({
  path,
  plan,
  fallback,
}: HighlightedDiffProps): React.JSX.Element {
  const highlighterState = useDiffHighlighterState();
  const themeType = useDocumentTheme();

  useEffect(() => {
    warmDiffHighlighter(path);
  }, [path]);

  const fileDiff = useMemo(() => {
    if (plan.mode !== 'highlight' || !plan.patch) {
      return undefined;
    }
    try {
      return processFile(plan.patch);
    } catch {
      return undefined;
    }
  }, [plan.mode, plan.patch]);

  const options = useMemo<FileDiffOptions<undefined, undefined>>(
    () => ({
      ...BASE_DIFF_OPTIONS,
      themeType,
      onPostRender: (host: HTMLElement, _diff: unknown, phase: PostRenderPhase) =>
        labelRenderedDiff(host, phase),
    }),
    [themeType],
  );

  if (shouldFallBack(highlighterState, plan) || !fileDiff) {
    return <>{fallback}</>;
  }

  return (
    <DiffErrorBoundary fallback={fallback}>
      <div
        ref={(el) => {
          if (el) el.tabIndex = 0;
        }}
        role="region"
        aria-label="文件差异内容"
        data-ao-highlighted-diff=""
        className="focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--ao-focus-ring)]"
      >
        <FileDiff fileDiff={fileDiff} options={options} style={DIFF_STYLE} />
      </div>
    </DiffErrorBoundary>
  );
}
