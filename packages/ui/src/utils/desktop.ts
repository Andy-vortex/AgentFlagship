/**
 * Electron / 桌面外壳桥接检测与窗口安全区工具（第一阶段预留标准契约，兼容纯 Web 浏览器预览）
 */
export type DesktopPlatform = 'macos' | 'windows' | 'linux' | 'web';

export type DesktopMenuAction =
  | 'new-session'
  | 'open-workspace'
  | 'open-settings'
  | 'toggle-sidebar'
  | 'toggle-inspector'
  | 'command-palette';

export interface KernelNotice {
  state: 'restarting' | 'restarted' | 'gave-up';
  message: string;
}

export interface AgentOfficeDesktopBridge {
  platform: 'macos' | 'windows' | 'linux';
  arch?: string;
  getKernelSession?: () => Promise<string>;
  appVersion?: string;
  selectWorkspaceDirectory?: () => Promise<string | null>;
  openExternal?: (url: string) => Promise<void>;
  onMenuAction?: (cb: (action: DesktopMenuAction) => void) => () => void;
  getAppVersion?: () => Promise<string | null>;
  takeKernelNotice?: () => Promise<KernelNotice | null>;
  retryKernel?: () => Promise<boolean>;
  onKernelStatus?: (cb: (notice: KernelNotice) => void) => () => void;
}

declare global {
  interface Window {
    agentOfficeDesktop?: AgentOfficeDesktopBridge;
  }
}

/** 获取当前桌面外壳平台；浏览器下支持通过 `?desktop=macos` 预览 macOS 交通灯留白布局 */
export function getDesktopPlatform(): DesktopPlatform {
  if (typeof window === 'undefined') return 'web';
  const bridged = window.agentOfficeDesktop?.platform;
  if (bridged === 'macos' || bridged === 'windows' || bridged === 'linux') {
    return bridged;
  }
  try {
    const param = new URLSearchParams(window.location.search).get('desktop');
    if (param === 'macos' || param === 'windows' || param === 'linux') {
      return param;
    }
  } catch {
    // 忽略异常查询参数
  }
  return 'web';
}

export function isElectronDesktop(): boolean {
  if (typeof window === 'undefined') return false;
  return Boolean(window.agentOfficeDesktop);
}

export function isMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  return getDesktopPlatform() === 'macos' || /Mac|iPhone|iPad|iPod/i.test(navigator.platform);
}

/** 获取 Electron 主进程暴露的应用版本；浏览器预览返回 null。 */
export async function getAppVersion(): Promise<string | null> {
  if (typeof window === 'undefined') return null;
  const getVersion = window.agentOfficeDesktop?.getAppVersion;
  if (typeof getVersion !== 'function') return null;
  try {
    const value = await getVersion();
    return typeof value === 'string' && value.trim() ? value.trim() : null;
  } catch {
    return null;
  }
}

/** 在系统默认浏览器打开外链；纯 Web 预览降级为新标签页。 */
export async function openExternalUrl(url: string): Promise<void> {
  if (!/^https?:\/\//i.test(url)) return;
  if (typeof window === 'undefined') return;
  try {
    if (window.agentOfficeDesktop?.openExternal) {
      await window.agentOfficeDesktop.openExternal(url);
      return;
    }
  } catch {
    // 降级为浏览器新标签页
  }
  window.open(url, '_blank', 'noopener,noreferrer');
}

/** 调用 Electron 原生文件夹选择框；Web 端返回 null */
export async function pickWorkspaceDirectory(): Promise<string | null> {
  if (typeof window === 'undefined') return null;
  const picker = window.agentOfficeDesktop?.selectWorkspaceDirectory;
  if (!picker) return null;
  return picker();
}

/** 初始化根节点 `data-desktop` 属性，使交通灯安全区与桌面窗口样式立即生效 */
export function initDesktopEnvironment(): DesktopPlatform {
  const platform = getDesktopPlatform();
  if (typeof document !== 'undefined') {
    document.documentElement.dataset.desktop = platform;
  }
  return platform;
}
