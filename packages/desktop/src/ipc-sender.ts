/**
 * 渲染进程 → 主进程 IPC 的来源校验。只接受主窗口当前顶层文档（内核页面）发来的调用：
 * 同一个 webContents、主框架、地址正好是内核根页面。子框架、跳转后的页面、加载失败时的
 * 错误页都不算。不依赖 Electron，便于单独测试。
 */

export interface IpcSenderEvent {
  sender: unknown;
  senderFrame: { url: string } | null;
}

export interface MainWebContents {
  isDestroyed(): boolean;
  mainFrame: unknown;
}

export function isMainWindowSender(
  event: IpcSenderEvent,
  main: MainWebContents | null | undefined,
  kernelUrl: string,
): boolean {
  if (!main || main.isDestroyed() || !kernelUrl) return false;
  if (event.sender !== main) return false;
  const frame = event.senderFrame;
  return !!frame && frame === main.mainFrame && frame.url === kernelUrl + '/';
}
