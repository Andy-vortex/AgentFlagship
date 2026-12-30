import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { isExternalWebUrl, isMainWindowSender, mainWindowIpc } from '../src/ipc-sender.ts';

const KERNEL = 'http://127.0.0.1:3001';

function mainWindow({ destroyed = false, url = KERNEL + '/' } = {}) {
  const mainFrame = { url };
  return { isDestroyed: () => destroyed, mainFrame };
}

test('只接受主窗口主框架、地址正好是内核根页面的调用', () => {
  const main = mainWindow();
  assert.equal(isMainWindowSender({ sender: main, senderFrame: main.mainFrame }, main, KERNEL), true);
});

test('其他窗口、子框架、跳转后的页面、错误页、已销毁或不存在的窗口都拒绝', () => {
  const main = mainWindow();
  const other = mainWindow();
  assert.equal(isMainWindowSender({ sender: other, senderFrame: other.mainFrame }, main, KERNEL), false, 'another webContents');
  assert.equal(isMainWindowSender({ sender: main, senderFrame: { url: KERNEL + '/' } }, main, KERNEL), false, 'a sub-frame on the same URL');
  assert.equal(isMainWindowSender({ sender: main, senderFrame: null }, main, KERNEL), false, 'frame already gone');

  const navigated = mainWindow({ url: 'https://example.com/' });
  assert.equal(isMainWindowSender({ sender: navigated, senderFrame: navigated.mainFrame }, navigated, KERNEL), false, 'navigated away');
  const errorPage = mainWindow({ url: 'chrome-error://chromewebdata/' });
  assert.equal(isMainWindowSender({ sender: errorPage, senderFrame: errorPage.mainFrame }, errorPage, KERNEL), false, 'load error page');
  const oldPort = mainWindow({ url: 'http://127.0.0.1:3002/' });
  assert.equal(isMainWindowSender({ sender: oldPort, senderFrame: oldPort.mainFrame }, oldPort, KERNEL), false, 'page of a previous kernel');
  const subPath = mainWindow({ url: KERNEL + '/settings' });
  assert.equal(isMainWindowSender({ sender: subPath, senderFrame: subPath.mainFrame }, subPath, KERNEL), false, 'not the root page');

  const destroyed = mainWindow({ destroyed: true });
  assert.equal(isMainWindowSender({ sender: destroyed, senderFrame: destroyed.mainFrame }, destroyed, KERNEL), false, 'destroyed window');
  assert.equal(isMainWindowSender({ sender: main, senderFrame: main.mainFrame }, null, KERNEL), false, 'no main window');
  assert.equal(isMainWindowSender({ sender: main, senderFrame: main.mainFrame }, main, ''), false, 'kernel not started yet');
});

test('经 mainWindowIpc 登记的通道：主窗口的调用照常运行，其他发送方被拒绝且处理函数不运行', async () => {
  const main = mainWindow();
  const other = mainWindow();
  const channels = new Map();
  const handle = mainWindowIpc({ handle: (name, listener) => channels.set(name, listener) },
    (event) => isMainWindowSender(event, main, KERNEL));
  const opened = [];
  handle('desktop:open-external', '打开外部链接', async (url) => { opened.push(url); return 'done'; });
  const call = channels.get('desktop:open-external');

  assert.equal(await call({ sender: main, senderFrame: main.mainFrame }, 'https://example.com/a'), 'done');
  assert.deepEqual(opened, ['https://example.com/a']);
  for (const [who, event] of [
    ['another window', { sender: other, senderFrame: other.mainFrame }],
    ['a sub-frame', { sender: main, senderFrame: { url: KERNEL + '/' } }],
    ['a frame already gone', { sender: main, senderFrame: null }],
  ]) {
    await assert.rejects(async () => call(event, 'https://example.com/b'), /仅允许主窗口打开外部链接/, who);
  }
  assert.deepEqual(opened, ['https://example.com/a'], 'a refused call never reaches the handler');
});

test('只有 http 和 https 的地址会交给系统浏览器', () => {
  for (const url of ['http://example.com', 'https://example.com/a?b#c', 'HTTPS://EXAMPLE.COM/']) assert.equal(isExternalWebUrl(url), true, url);
  for (const url of ['file:///C:/Windows/system32/calc.exe', 'javascript:alert(1)', 'ms-settings:privacy', 'smb://host/share',
    ' https://example.com', 'x https://example.com', 'https:example.com', '', undefined, null, 7, ['https://example.com'],
    { toString: () => 'https://example.com' }]) {
    assert.equal(isExternalWebUrl(url), false, String(url));
  }
});

// main.ts 要有 Electron 才能运行，所以它的接线按源码核对。
test('main.ts 的每个 IPC 通道都经 mainWindowIpc 登记，preload 调用的通道一个不少', () => {
  const read = (name) => readFileSync(new URL(`../src/${name}`, import.meta.url), 'utf8');
  const main = read('main.ts');
  assert.deepEqual(main.match(/\bipcMain\b.*/g), ['ipcMain,', 'ipcMain, (event) => isMainWindowSender(event, mainWindow?.webContents, targetUrl));'],
    'ipcMain is only imported and handed to mainWindowIpc');
  const registered = [...main.matchAll(/^ {2}handle\('(desktop:[a-z-]+)'/gm)].map((m) => m[1]).sort();
  const invoked = [...read('preload.ts').matchAll(/ipcRenderer\.invoke\('(desktop:[a-z-]+)'/g)].map((m) => m[1]).sort();
  assert.equal(registered.length, 6);
  assert.deepEqual(registered, invoked);
  // Every address handed to the system browser passes the http(s) rule first.
  assert.equal(main.match(/shell\.openExternal\(/g).length, 2);
  assert.equal(main.match(/if \(isExternalWebUrl\((?:rawUrl|url)\)\) \{\s+(?:await|void) shell\.openExternal\(/g).length, 2);
});
