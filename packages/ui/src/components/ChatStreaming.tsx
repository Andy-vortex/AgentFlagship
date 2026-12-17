import React, { useEffect, useRef, useState } from 'react';
import { type Attachment } from '@agent-office/shared';

/** 流式期间若末尾存在未闭合的长代码块，则拆出前置说明正文与代码流折叠信息 */
export function splitStreamingCodeFence(
  text: string,
  isStreaming: boolean,
): { prose: string; openFence?: { lang: string; code: string; lines: number } } {
  if (!isStreaming || !text) return { prose: text };
  const matches = Array.from(text.matchAll(/```([\w-]*)\n/g));
  if (matches.length % 2 === 0 || matches.length === 0) {
    return { prose: text };
  }
  const lastOpen = matches[matches.length - 1];
  const openIdx = lastOpen.index ?? -1;
  if (openIdx < 0) return { prose: text };
  const codeBody = text.slice(openIdx + lastOpen[0].length);
  const lineCount = codeBody.split('\n').length;
  if (lineCount <= 4) {
    return { prose: text };
  }
  return {
    prose: text.slice(0, openIdx).trimEnd(),
    openFence: {
      lang: (lastOpen[1] || 'code').toLowerCase(),
      code: codeBody,
      lines: lineCount,
    },
  };
}

export interface PendingAttachmentItem {
  localId: string;
  fileName: string;
  size: number;
  uploading: boolean;
  previewObjectUrl?: string;
  attachment?: Attachment;
  error?: string;
}

/** 高亮正文中的 @Agent 与 /skill:xxx 标记 */
export function renderFormattedText(content: string): React.ReactNode {
  const tokens = content.split(/(@[\w.-]+|\/skill:[^\s]+)/g);
  return tokens.map((part, idx) => {
    if (part.startsWith('@')) {
      return (
        <span
          key={idx}
          className="inline-block px-1.5 py-0.2 mx-0.5 rounded bg-ao-active text-ao-primary font-mono-tabular text-ao-body"
        >
          {part}
        </span>
      );
    }
    if (part.startsWith('/skill:')) {
      return (
        <span
          key={idx}
          className="inline-block px-1.5 py-0.2 mx-0.5 rounded bg-amber-500/15 border border-amber-500/30 text-amber-700 dark:text-amber-300 font-mono-tabular text-ao-body"
        >
          {part}
        </span>
      );
    }
    return <React.Fragment key={idx}>{part}</React.Fragment>;
  });
}

/**
 * 自适应平滑流式逐字展开 Hook：
 * - 非流式历史消息直接零开销全量返回
 * - 流式消息通过 rAF 自适应追赶展开，收到小 token 实时显现，收到整段时丝滑逐字展开
 */
export function useSmoothStreamText(targetText: string, isStreaming: boolean): string {
  const [shownLen, setShownLen] = useState<number>(() => (isStreaming ? 0 : targetText.length));
  const targetRef = useRef(targetText);
  targetRef.current = targetText;

  useEffect(() => {
    if (!isStreaming) {
      setShownLen(targetText.length);
      return;
    }
    if (shownLen > targetText.length) {
      setShownLen(targetText.length);
      return;
    }
    if (shownLen === targetText.length) return;

    let rafId: number | null = null;
    const step = () => {
      rafId = null;
      const latest = targetRef.current;
      setShownLen((prev) => {
        if (prev >= latest.length) return latest.length;
        const remaining = latest.length - prev;
        let next =
          remaining <= 6 ? latest.length : prev + Math.max(2, Math.ceil(remaining / 7));
        if (next < latest.length) {
          const code = latest.charCodeAt(next - 1);
          if (code >= 0xd800 && code <= 0xdbff) {
            next += 1;
          }
        }
        return Math.min(latest.length, next);
      });
    };
    rafId = requestAnimationFrame(step);
    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  }, [targetText, isStreaming, shownLen]);

  if (!isStreaming) return targetText;
  return targetText.slice(0, shownLen);
}
