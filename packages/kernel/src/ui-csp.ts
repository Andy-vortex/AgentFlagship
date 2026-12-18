import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

/**
 * Policy for the page that hosts model-generated HTML previews (packages/ui/public/preview-frame.html).
 * Inline script and style only; no network, frames, forms or base changes. Must stay identical to
 * PREVIEW_CSP in packages/ui/src/utils/previewCsp.ts (checked by scripts/verify-app-shell.mjs).
 */
export const PREVIEW_DOCUMENT_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  'img-src data: blob:',
  'media-src data: blob:',
  'font-src data:',
  "connect-src 'none'",
  "frame-src 'none'",
  "worker-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
].join('; ');

/**
 * Header for the preview host page. frame-ancestors only works as a header; when present, browsers
 * ignore the blanket X-Frame-Options: DENY so the app (and nothing else) can embed this one page.
 */
export const PREVIEW_FRAME_HEADER_CSP = `${PREVIEW_DOCUMENT_CSP}; frame-ancestors 'self'`;

/** Hashes of inline <script> blocks without src, so the shipped index.html keeps working under script-src. */
export function inlineScriptHashes(html: string): string[] {
  const hashes: string[] = [];
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)) {
    if (/\bsrc\s*=/i.test(match[1])) continue;
    hashes.push(`'sha256-${createHash('sha256').update(match[2], 'utf8').digest('base64')}'`);
  }
  return hashes;
}

/**
 * Policy for the bundled UI served by the kernel (desktop window and browser mode); the Vite dev
 * server does not send it. Remote images stay blocked because chat content is model output.
 * connect-src allows https for the release check and user-entered 3D model addresses.
 */
export function buildUiContentSecurityPolicy(indexHtml: string): string {
  return [
    "default-src 'self'",
    ["script-src 'self'", ...inlineScriptHashes(indexHtml)].join(' '),
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob:",
    "font-src 'self' data:",
    "media-src 'self' data: blob:",
    "connect-src 'self' blob: data: https:",
    "frame-src 'self' blob:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-ancestors 'none'",
  ].join('; ');
}

/** Returns the policy header for a file served from the UI build directory. */
export function uiContentSecurityPolicies(uiRootDir: string): (file: string) => string {
  const app = buildUiContentSecurityPolicy(fs.readFileSync(path.join(uiRootDir, 'index.html'), 'utf8'));
  const previewFrame = path.join(uiRootDir, 'preview-frame.html');
  return (file) => (file === previewFrame ? PREVIEW_FRAME_HEADER_CSP : app);
}
