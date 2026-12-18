/**
 * Navigation and permission rules for the desktop window. Pure functions so they can be tested
 * without Electron; main.ts wires them to the window's events and the session.
 *
 * The window shows the bundled UI from the local kernel (appBase, e.g. http://127.0.0.1:3001).
 * Chat can show model-written HTML in a sandboxed iframe that loads PREVIEW_FRAME_PATH; that content
 * is untrusted and must not be able to move its frame to another address (to carry data out in the
 * URL or to show a look-alike page).
 */

/** Same path as PREVIEW_FRAME_PATH in packages/ui/src/utils/previewCsp.ts. */
export const PREVIEW_FRAME_PATH = '/preview-frame.html';

function parse(url: string): URL | null {
  try {
    return new URL(url);
  } catch {
    return null;
  }
}

function originOf(appBase: string): string | null {
  const base = parse(appBase);
  return base && /^https?:$/.test(base.protocol) ? base.origin : null;
}

/** The top-level document may only (re)load the app's own start page. */
export function isAllowedMainFrameNavigation(url: string, appBase: string): boolean {
  return Boolean(appBase) && url === appBase + '/';
}

/**
 * Subframes may load only the app's preview host page (exact path, no query or fragment) and
 * blob: documents the app itself created (workspace file previews). Everything else is refused:
 * other sites, other app paths, about:, data:, javascript:, file:, and blob: URLs made by an opaque
 * (sandboxed) origin, which show up as blob:null/…
 */
export function isAllowedSubframeNavigation(url: string, appBase: string): boolean {
  const origin = originOf(appBase);
  const target = parse(url);
  if (!origin || !target) return false;
  if (target.protocol === 'blob:') return target.origin === origin;
  if (target.protocol !== 'http:' && target.protocol !== 'https:') return false;
  return target.origin === origin && target.pathname === PREVIEW_FRAME_PATH && !target.search && !target.hash
    && !url.includes('?') && !url.includes('#');
}

export interface FrameNavigation {
  url: string;
  isMainFrame: boolean;
}

/** Decision for Electron's will-frame-navigate, which fires for the main frame and every subframe. */
export function isAllowedFrameNavigation(nav: FrameNavigation, appBase: string): boolean {
  return nav.isMainFrame ? isAllowedMainFrameNavigation(nav.url, appBase) : isAllowedSubframeNavigation(nav.url, appBase);
}

/**
 * Web permissions the UI actually uses. The copy buttons call navigator.clipboard.writeText, which
 * Chromium checks as clipboard-sanitized-write. Nothing in the UI asks for camera, microphone,
 * notifications, location, MIDI, HID, serial, USB, fullscreen or anything else, so all of those are
 * refused.
 */
export const APP_PERMISSIONS: ReadonlySet<string> = new Set(['clipboard-sanitized-write']);

export interface PermissionAsk {
  permission: string;
  /** URL (request handler: details.requestingUrl) or origin (check handler) of the asking frame. */
  requestingUrl: string;
  isMainFrame: boolean;
}

/** Allow only the listed permissions, only to the app's own top-level document. Default deny. */
export function isAllowedPermission(ask: PermissionAsk, appBase: string): boolean {
  const origin = originOf(appBase);
  const from = parse(ask.requestingUrl);
  return Boolean(origin && from) && ask.isMainFrame && APP_PERMISSIONS.has(ask.permission)
    && from!.protocol !== 'blob:' && from!.origin === origin;
}

// Minimal shapes of the Electron objects used below, so this file needs no Electron import.
interface NavigationEvent {
  url: string;
  isMainFrame: boolean;
  preventDefault(): void;
}
interface GuardedContents {
  on(event: 'will-frame-navigate', listener: (event: NavigationEvent) => void): unknown;
  on(event: 'will-navigate', listener: (event: NavigationEvent) => void): unknown;
  on(event: 'will-redirect', listener: (event: NavigationEvent) => void): unknown;
}
interface GuardedSession {
  setPermissionRequestHandler(
    handler: (contents: unknown, permission: string, callback: (granted: boolean) => void,
      details: { isMainFrame: boolean; requestingUrl: string }) => void,
  ): void;
  setPermissionCheckHandler(
    handler: (contents: unknown, permission: string, requestingOrigin: string,
      details: { isMainFrame: boolean; requestingUrl?: string }) => boolean,
  ): void;
}

/**
 * Cancels every navigation the rules above do not allow. will-navigate covers the main frame
 * (also checked by will-frame-navigate; both stay so either one alone is enough), and server
 * redirects are refused outright because the app never needs one.
 */
export function guardNavigation(contents: GuardedContents, getAppBase: () => string): void {
  contents.on('will-navigate', (event) => {
    if (!isAllowedMainFrameNavigation(event.url, getAppBase())) event.preventDefault();
  });
  contents.on('will-frame-navigate', (event) => {
    if (!isAllowedFrameNavigation(event, getAppBase())) event.preventDefault();
  });
  contents.on('will-redirect', (event) => event.preventDefault());
}

/** Default-deny permission handling for the window's session. */
export function guardPermissions(session: GuardedSession, getAppBase: () => string): void {
  session.setPermissionRequestHandler((_contents, permission, callback, details) => {
    callback(isAllowedPermission({ permission, requestingUrl: details.requestingUrl, isMainFrame: details.isMainFrame }, getAppBase()));
  });
  session.setPermissionCheckHandler((_contents, permission, requestingOrigin, details) =>
    isAllowedPermission({ permission, requestingUrl: details.requestingUrl || requestingOrigin, isMainFrame: details.isMainFrame }, getAppBase()));
}
