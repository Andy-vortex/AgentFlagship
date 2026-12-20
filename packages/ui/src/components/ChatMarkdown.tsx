import { previewAsset, usePreviewImage } from './LocalPreview';
import React, { useMemo, useRef, useState } from 'react';
import { PREVIEW_CSP, PREVIEW_FRAME_PATH } from '../utils/previewCsp';
import {
  Check,
  Code2,
  Copy,
  Download,
  ExternalLink,
  Eye,
  Image as ImageIcon,
  Maximize2,
  Minimize2,
} from 'lucide-react';

const PREVIEW_CSP_META = `<meta http-equiv="Content-Security-Policy" content="${PREVIEW_CSP}" />`;

/** 把策略放在文档最前面（doctype 之后），保证先于任何脚本、样式和资源生效 */
function withPreviewCsp(doc: string): string {
  const doctype = /^\s*<!doctype[^>]*>/i.exec(doc);
  if (!doctype) return PREVIEW_CSP_META + doc;
  return doctype[0] + PREVIEW_CSP_META + doc.slice(doctype[0].length);
}

/** 构造安全的独立预览 HTML 文档 */
export function buildPreviewSrcDoc(code: string, lang: string): string {
  const trimmed = code.trim();
  const lower = trimmed.toLowerCase();
  if (lower.includes('<!doctype') || lower.includes('<html')) {
    return withPreviewCsp(trimmed);
  }
  const isPureSvg = lang === 'svg' || (lower.startsWith('<svg') && !lower.includes('<body'));
  if (isPureSvg) {
    return `<!doctype html>
<html lang="zh-CN">
<head>
  ${PREVIEW_CSP_META}
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body { width: 100%; height: 100%; background: #f8fafc; display: flex; align-items: center; justify-content: center; overflow: auto; }
    svg { max-width: 96%; max-height: 96%; height: auto; display: block; }
  </style>
</head>
<body>${trimmed}</body>
</html>`;
  }
  return `<!doctype html>
<html lang="zh-CN">
<head>
  ${PREVIEW_CSP_META}
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
</head>
<body>${trimmed}</body>
</html>`;
}

/** 运行前的说明：如实写清能防住什么、防不住什么 */
export const PREVIEW_RUN_HINT =
  '内容来自模型输出，点击后才会运行其中的脚本。脚本不能直接联网，但网页自行跳转到其他网址这件事无法完全阻止；不认识的内容请先看源码。';
/** 预览页离开了预览宿主页（自行跳转、刷新）后显示的说明 */
export const PREVIEW_LEFT_NOTICE = '预览内容试图跳转到其他网页，已停止显示。请先查看源码再决定是否重新运行。';

/**
 * Handles one load event of the sandboxed preview frame and delivers the document at most once.
 *
 * The frame has an opaque origin (sandbox without allow-same-origin), so postMessage cannot name a
 * target origin and has to use '*'. That is only safe for the first load, which is our own
 * /preview-frame.html. The host page then shows the document with document.open/write/close, and
 * closing the document fires the frame's load event a second time ('rendered'). Any load after
 * that means the content moved the frame (location change, meta refresh, reload, its own
 * document.open) and whatever page is there now must not receive the document again: 'left'.
 */
export function handlePreviewFrameLoad(
  state: { loads: number },
  target: Pick<Window, 'postMessage'> | null | undefined,
  html: string,
): 'delivered' | 'rendered' | 'left' | 'no-window' {
  if (state.loads === 0) {
    if (!target) return 'no-window';
    state.loads = 1;
    target.postMessage({ type: 'af-preview', html }, '*');
    return 'delivered';
  }
  state.loads += 1;
  return state.loads === 2 ? 'rendered' : 'left';
}

/** The preview runs only for the exact document the user agreed to run; a changed block is not run again. */
export function isPreviewApproved(approvedDoc: string | null, currentDoc: string): boolean {
  return approvedDoc !== null && approvedDoc === currentDoc;
}

/** One sandboxed preview frame. Remounted (key) for each approved document. */
const PreviewFrame: React.FC<{ srcDoc: string; tall: boolean; onLeft: () => void }> = ({ srcDoc, tall, onLeft }) => {
  const delivery = useRef({ loads: 0 });
  return (
    <iframe
      title="HTML/SVG 实时预览"
      sandbox="allow-scripts"
      src={PREVIEW_FRAME_PATH}
      referrerPolicy="no-referrer"
      onLoad={(event) => {
        if (handlePreviewFrameLoad(delivery.current, event.currentTarget.contentWindow, srcDoc) === 'left') onLeft();
      }}
      style={{ height: tall ? '560px' : '380px' }}
      className="w-full bg-white border-0 block"
    />
  );
};

/** HTML / SVG 成品可视化预览组件（默认展示源码，用户点击「运行预览」后才执行，支持放大/下载） */
const HtmlSvgPreviewBlock: React.FC<{ code: string; lang: string }> = ({ code, lang }) => {
  const [viewMode, setViewMode] = useState<'preview' | 'code'>('code');
  // The document the user clicked 「运行预览」 for. Streaming or any other change gives a new
  // document, which goes back to 「运行预览」 instead of running content nobody has looked at.
  const [approvedDoc, setApprovedDoc] = useState<string | null>(null);
  const [left, setLeft] = useState(false);
  const [tall, setTall] = useState(false);
  const [copied, setCopied] = useState(false);

  const lineCount = useMemo(() => code.split('\n').length, [code]);
  const srcDoc = useMemo(() => buildPreviewSrcDoc(code, lang), [code, lang]);
  const isSvg = lang === 'svg' || (!code.toLowerCase().includes('<html') && code.toLowerCase().includes('<svg'));
  const [runId, setRunId] = useState(0);
  const approved = isPreviewApproved(approvedDoc, srcDoc);
  const mode = viewMode === 'preview' && approved ? (left ? 'left' : 'preview') : 'code';

  const handleCopy = () => {
    void navigator.clipboard?.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    });
  };

  const handleDownload = () => {
    const blob = new Blob([srcDoc], { type: 'text/html;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = isSvg ? 'svg-preview.html' : 'preview.html';
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  return (
    <div className="my-2 rounded-lg border border-ao-hairline bg-ao-canvas overflow-hidden">
      <div className="px-3 py-1 border-b border-ao-hairline bg-ao-rail flex flex-wrap items-center justify-between gap-2 text-ao-caption">
        <div className="flex items-center gap-2">
          <span className="inline-flex items-center gap-1 font-medium text-ao-primary">
            <Eye className="w-3 h-3 text-ao-muted" />
            <span>{isSvg ? 'SVG 预览' : 'HTML 预览'}</span>
          </span>
          <span className="text-ao-muted font-mono-tabular">{lineCount} 行</span>
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            data-testid="preview-run"
            title={approved && !left ? undefined : PREVIEW_RUN_HINT}
            onClick={() => {
              if (!approved || left) setRunId((n) => n + 1);
              setApprovedDoc(srcDoc);
              setLeft(false);
              setViewMode('preview');
            }}
            className={`h-6 px-2 rounded-md border text-ao-caption flex items-center gap-1 cursor-pointer ${
              mode !== 'code'
                ? 'bg-ao-active border-ao-hairline text-ao-primary font-medium'
                : 'bg-transparent border-transparent text-ao-muted hover:text-ao-primary'
            }`}
          >
            <Eye className="w-2.5 h-2.5" />
            <span>{approved && !left ? '预览' : '运行预览'}</span>
          </button>
          <button
            type="button"
            onClick={() => setViewMode('code')}
            className={`h-6 px-2 rounded-md border text-ao-caption flex items-center gap-1 cursor-pointer ${
              mode === 'code'
                ? 'bg-ao-active border-ao-hairline text-ao-primary font-medium'
                : 'bg-transparent border-transparent text-ao-muted hover:text-ao-primary'
            }`}
          >
            <Code2 className="w-2.5 h-2.5" />
            <span>源码</span>
          </button>
          {mode === 'preview' && (
            <button
              type="button"
              onClick={() => setTall((v) => !v)}
              className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
            >
              {tall ? <Minimize2 className="w-2.5 h-2.5" /> : <Maximize2 className="w-2.5 h-2.5" />}
              <span>{tall ? '还原' : '放大'}</span>
            </button>
          )}
          <button
            type="button"
            onClick={handleDownload}
            className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
          >
            <Download className="w-2.5 h-2.5" />
            <span>下载</span>
          </button>
          <button
            type="button"
            onClick={handleCopy}
            className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
          >
            {copied ? <Check className="w-2.5 h-2.5 text-emerald-500" /> : <Copy className="w-2.5 h-2.5" />}
            <span>{copied ? '已复制' : '复制'}</span>
          </button>
        </div>
      </div>

      {mode === 'preview' ? (
        <PreviewFrame key={runId} srcDoc={srcDoc} tall={tall} onLeft={() => setLeft(true)} />
      ) : mode === 'left' ? (
        <p data-testid="preview-left" role="status" className="m-0 p-3 text-ao-caption text-ao-secondary leading-relaxed">
          {PREVIEW_LEFT_NOTICE}
        </p>
      ) : (
        <pre className="p-3 text-ao-caption leading-relaxed font-mono-tabular text-ao-secondary overflow-x-auto max-h-[380px] overflow-y-auto m-0">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
};

/** 常规代码块卡片（带语言标签与一键复制） */
const CodeBlockCard: React.FC<{ code: string; lang: string }> = ({ code, lang }) => {
  const [copied, setCopied] = useState(false);
  const handleCopy = () => {
    void navigator.clipboard?.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    });
  };
  return (
    <div className="my-2 rounded-md border border-ao-hairline bg-ao-canvas overflow-hidden">
      <div className="px-2 py-1 border-b border-ao-hairline bg-ao-rail flex items-center justify-between text-ao-caption text-ao-muted font-mono-tabular">
        <span>{lang || 'code'}</span>
        <button
          type="button"
          onClick={handleCopy}
          className="flex items-center gap-1 text-ao-secondary hover:text-ao-primary cursor-pointer"
        >
          {copied ? <Check className="w-2.5 h-2.5 text-emerald-500" /> : <Copy className="w-2.5 h-2.5" />}
          <span>{copied ? '已复制' : '复制'}</span>
        </button>
      </div>
      <pre className="p-2 text-ao-caption leading-relaxed font-mono-tabular text-ao-primary overflow-x-auto m-0">
        <code>{code}</code>
      </pre>
    </div>
  );
};

function isSafeLinkHref(href?: string): boolean {
  if (!href) return false;
  const trimmed = href.trim();
  return /^(?:https?:\/\/|mailto:|\/api\/)/i.test(trimmed);
}

export function buildWorkspaceAssetUrl(
  rawPath: string,
  sessionId?: string,
  threadId?: string,
): string | null {
  const cleaned = rawPath.trim();
  if (!cleaned) return null;
  if (/^(?:https?:\/\/|\/api\/|data:image\/)/i.test(cleaned)) {
    return cleaned;
  }
  if (/^[a-z][a-z0-9+.-]*:/i.test(cleaned)) {
    return null;
  }
  const rel = cleaned.replace(/^\.\//, '').replace(/\\/g, '/');
  if (!rel || rel.startsWith('/') || rel.split('/').includes('..')) {
    return null;
  }
  const query = new URLSearchParams({ path: rel });
  if (sessionId) query.set('sessionId', sessionId);
  if (threadId) query.set('threadId', threadId);
  return `/api/workspace/asset?${query.toString()}`;
}

/** Markdown 内嵌图片预览卡片（自动解析工作区相对路径与断图降级） */
const MarkdownImageCard: React.FC<{
  src?: string;
  alt?: string;
  sessionId?: string;
  threadId?: string;
}> = ({ src, alt, sessionId, threadId }) => {
  const [failed, setFailed] = useState(false);
  const resolvedSrc = useMemo(
    () => (src ? buildWorkspaceAssetUrl(src, sessionId, threadId) : null),
    [src, sessionId, threadId],
  );

  // Remote images in model output would be fetched without any click; show the address instead.
  const isRemote = Boolean(resolvedSrc && /^https?:/i.test(resolvedSrc));
  const imageSrc = usePreviewImage(isRemote ? null : resolvedSrc);
  if (!resolvedSrc || !imageSrc || failed) {
    return (
      <span className="inline-flex items-center gap-1 my-1 px-2 py-1 rounded-md border border-ao-hairline bg-ao-canvas text-ao-caption text-ao-secondary">
        <ImageIcon className="w-3 h-3 text-ao-muted shrink-0" />
        <span>{alt || '图片产物'}</span>
        {src && (
          <code className="text-ao-caption text-ao-muted font-mono-tabular break-all">{src}</code>
        )}
      </span>
    );
  }

  return (
    <span className="block my-2 rounded-lg border border-ao-hairline bg-ao-canvas overflow-hidden max-w-full">
      <span className="px-2 py-1 border-b border-ao-hairline bg-ao-rail flex items-center justify-between gap-2 text-ao-caption text-ao-muted">
        <span className="flex items-center gap-1 truncate">
          <ImageIcon className="w-2.5 h-2.5 text-ao-muted shrink-0" />
          <span className="truncate">{alt || '图片预览'}</span>
        </span>
        {!resolvedSrc.startsWith('data:') && (
          <a
            href={resolvedSrc}
            onClick={previewAsset}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1 text-ao-secondary hover:text-ao-primary shrink-0"
          >
            <ExternalLink className="w-2.5 h-2.5" />
            <span>原图</span>
          </a>
        )}
      </span>
      <span className="block p-2  text-center">
        <img
          src={imageSrc}
          alt={alt || 'Agent 输出图片'}
          loading="lazy"
          onError={() => setFailed(true)}
          className="max-h-[360px] max-w-full w-auto mx-auto rounded object-contain"
        />
      </span>
    </span>
  );
};

export function createFeedbackMarkdownComponents(ctx: { sessionId?: string; threadId?: string }) {
  return {
    a: ({ href, children }: { href?: string; children?: React.ReactNode }) => {
      if (!isSafeLinkHref(href)) {
        return <span className="text-ao-secondary underline decoration-dotted">{children}</span>;
      }
      return (
        <a
          href={href}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex items-center gap-0.5 text-sky-600 dark:text-sky-400 hover:underline break-all"
        >
          <span>{children}</span>
          <ExternalLink className="w-2.5 h-2.5 inline shrink-0 opacity-75" />
        </a>
      );
    },
    img: ({ src, alt }: { src?: string; alt?: string }) => (
      <MarkdownImageCard
        src={src}
        alt={alt}
        sessionId={ctx.sessionId}
        threadId={ctx.threadId}
      />
    ),
    pre: ({ children }: { children?: React.ReactNode }) => {
      const child = React.Children.toArray(children)[0];
      if (React.isValidElement<{ className?: string; children?: React.ReactNode }>(child)) {
        const className = child.props?.className || '';
        const langMatch = /language-([\w-]+)/i.exec(className);
        const lang = (langMatch?.[1] || '').toLowerCase();
        const rawCode = String(child.props?.children ?? '').replace(/\n$/, '');
        const lower = rawCode.trim().toLowerCase();
        const isHtmlOrSvg =
          ((lang === 'html' || lang === 'htm') &&
            (lower.includes('<html') ||
              lower.includes('<!doctype') ||
              lower.includes('<svg') ||
              lower.includes('<body'))) ||
          ((lang === 'svg' || lang === 'xml') && lower.includes('<svg')) ||
          (!lang &&
            (lower.startsWith('<!doctype html') ||
              lower.startsWith('<html') ||
              (lower.startsWith('<svg') && lower.includes('</svg>'))));
        if (isHtmlOrSvg && rawCode.length > 0) {
          const resolvedLang =
            lang || (lower.includes('<svg') && !lower.includes('<html') ? 'svg' : 'html');
          return <HtmlSvgPreviewBlock code={rawCode} lang={resolvedLang} />;
        }
        if (rawCode.length > 0) {
          return <CodeBlockCard code={rawCode} lang={lang} />;
        }
      }
      return <pre>{children}</pre>;
    },
  };
}
