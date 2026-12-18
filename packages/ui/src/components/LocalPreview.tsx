import { useEffect, useState, type MouseEvent } from 'react';
import { kernelFetch } from '../api/session';

const TOKEN_ASSET_BASE = 'http://kernel.invalid';

/**
 * Kernel addresses that chat content may make the UI fetch with the session token: workspace files
 * (/api/workspace/asset?…) and uploaded attachments (/api/uploads/…). Image and file addresses in
 * chat come from model output, and some other kernel GET routes have side effects, so anything else
 * under /api/ is not fetched. Dot segments (also %2e), backslashes, fragments and anything that does
 * not stay on the same origin are refused, so the check cannot be walked around by path tricks.
 */
export function isTokenAssetPath(path: string): boolean {
  if (!path.startsWith('/api/') || path.includes('\\') || path.includes('#')) return false;
  const rawPath = path.split('?')[0];
  if (/(^|\/)(\.|%2e){1,2}(\/|$)/i.test(rawPath) || /%5c/i.test(rawPath)) return false;
  let url: URL;
  try {
    url = new URL(path, TOKEN_ASSET_BASE);
  } catch {
    return false;
  }
  if (url.origin !== TOKEN_ASSET_BASE || url.pathname !== rawPath) return false;
  if (url.pathname === '/api/workspace/asset') return url.search.length > 1;
  return /^\/api\/uploads\/[^/]+\/[^/]+$/.test(url.pathname);
}

/** Image tags cannot send bearer headers. Revoke the in-memory URL on change and unmount. */
export function usePreviewImage(src?: string | null) {
  const [image, setImage] = useState<{ path: string; url: string }>();
  useEffect(() => {
    setImage(undefined);
    if (!src?.startsWith('/api/') || !isTokenAssetPath(src)) return;
    const abort = new AbortController();
    let url: string | undefined;
    void kernelFetch(src, { signal: abort.signal }).then(async response => {
      if (!response.ok) return;
      const blob = await response.blob();
      if (!abort.signal.aborted && blob.type.startsWith('image/')) {
        url = URL.createObjectURL(blob);
        setImage({ path: src, url });
      }
    }).catch(() => {});
    return () => { abort.abort(); if (url) URL.revokeObjectURL(url); };
  }, [src]);
  return src?.startsWith('/api/') ? (image?.path === src ? image.url : undefined) : src;
}

/** Local HTML and SVG are untrusted documents, not new application windows. */
export async function previewAsset(event: MouseEvent<HTMLAnchorElement>) {
  const path = event.currentTarget.getAttribute('href');
  if (!path?.startsWith('/api/')) return;
  event.preventDefault();
  if (!isTokenAssetPath(path)) return;
  const dialog = document.createElement('dialog');
  dialog.style.cssText = 'margin:auto;width:85vw;height:85vh;padding:12px;border-radius:12px';
  const close = document.createElement('button');
  close.textContent = '关闭预览';
  close.onclick = () => dialog.close();
  const body = document.createElement('div');
  body.style.height = '95%';
  body.textContent = '读取中…';
  dialog.append(close, body);
  document.body.append(dialog);
  const abort = new AbortController();
  let url: string | undefined;
  dialog.onclose = () => {
    abort.abort();
    if (url) URL.revokeObjectURL(url);
    dialog.remove();
  };
  dialog.showModal();
  try {
    const response = await kernelFetch(path, { signal: abort.signal });
    if (!response.ok) throw new Error();
    const blob = await response.blob();
    if (!dialog.open) return;
    url = URL.createObjectURL(blob);
    const frame = document.createElement('iframe');
    frame.title = '工作区产物';
    frame.setAttribute('sandbox', '');
    frame.referrerPolicy = 'no-referrer';
    frame.style.cssText = 'width:100%;height:100%';
    frame.src = url;
    body.replaceChildren(frame);
    if (blob.type === 'application/pdf') {
      const download = document.createElement('a');
      download.href = url;
      download.download = 'preview.pdf';
      download.textContent = ' · 下载 PDF';
      close.after(download);
    }
  } catch {
    body.textContent = '无法读取预览文件';
  }
}
