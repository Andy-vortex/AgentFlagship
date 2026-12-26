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

interface IpcHandleRegistry<Event> {
  handle(channel: string, listener: (event: Event, ...args: unknown[]) => unknown): void;
}

/**
 * 登记一个渲染进程能调用的通道：先核对发送方，不是主窗口就抛错，处理函数不会运行。
 * main.ts 的每个通道都经它登记，不直接调用 ipcMain.handle（ipc-sender.test.mjs 守着）。
 */
export function mainWindowIpc<Event extends IpcSenderEvent>(
  ipc: IpcHandleRegistry<Event>,
  isMainWindow: (event: Event) => boolean,
): (channel: string, action: string, run: (...args: unknown[]) => unknown) => void {
  return (channel, action, run) => {
    ipc.handle(channel, async (event, ...args) => {
      if (!isMainWindow(event)) throw new Error(`仅允许主窗口${action}`);
      return run(...args);
    });
  };
}

/** 只有 http 和 https 的地址可以交给系统浏览器打开；其他协议会启动本机程序或打开本机文件。 */
export function isExternalWebUrl(url: unknown): url is string {
  return typeof url === 'string' && /^https?:\/\//i.test(url);
}
