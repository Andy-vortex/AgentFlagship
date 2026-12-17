/**
 * Policy for documents that show model-generated HTML. Inline script and style only; no network,
 * frames, forms or base changes. Kept identical to the kernel's PREVIEW_DOCUMENT_CSP (checked by
 * scripts/verify-app-shell.mjs) and to the meta tag in public/preview-frame.html.
 */
export const PREVIEW_CSP = [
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

/** Same-origin page that hosts a preview inside a sandboxed iframe; it gets its own policy, not the app's. */
export const PREVIEW_FRAME_PATH = '/preview-frame.html';
