import assert from 'node:assert/strict';
import test from 'node:test';
import { isMainWindowSender } from '../src/ipc-sender.ts';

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
