import { contextBridge, ipcRenderer } from 'electron';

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

const platform: 'macos' | 'windows' | 'linux' =
  process.platform === 'darwin'
    ? 'macos'
    : process.platform === 'win32'
      ? 'windows'
      : 'linux';

contextBridge.exposeInMainWorld('agentOfficeDesktop', {
  platform,
  arch: process.arch,
  getKernelSession: (): Promise<string> => ipcRenderer.invoke('desktop:kernel-session'),
  selectWorkspaceDirectory: (): Promise<string | null> =>
    ipcRenderer.invoke('desktop:select-workspace'),
  openExternal: (url: string): Promise<void> =>
    ipcRenderer.invoke('desktop:open-external', url),
  getAppVersion: (): Promise<string> => ipcRenderer.invoke('desktop:get-app-version'),
  takeKernelNotice: (): Promise<KernelNotice | null> => ipcRenderer.invoke('desktop:kernel-notice'),
  // 已放弃自动重启时再试一次；返回是否真的开始了（内核在运行或正在重启时为 false）。
  retryKernel: (): Promise<boolean> => ipcRenderer.invoke('desktop:kernel-retry'),
  onKernelStatus: (callback: (notice: KernelNotice) => void): (() => void) => {
    const handler = (_event: Electron.IpcRendererEvent, notice: KernelNotice) => {
      callback(notice);
    };
    ipcRenderer.on('desktop:kernel-status', handler);
    return () => {
      ipcRenderer.removeListener('desktop:kernel-status', handler);
    };
  },
  onMenuAction: (callback: (action: DesktopMenuAction) => void): (() => void) => {
    const handler = (_event: Electron.IpcRendererEvent, action: DesktopMenuAction) => {
      callback(action);
    };
    ipcRenderer.on('desktop:menu-action', handler);
    return () => {
      ipcRenderer.removeListener('desktop:menu-action', handler);
    };
  },
});
