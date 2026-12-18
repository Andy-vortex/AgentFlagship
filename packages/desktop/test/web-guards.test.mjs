import assert from 'node:assert/strict';
import test from 'node:test';
import {
  APP_PERMISSIONS,
  guardNavigation,
  guardPermissions,
  isAllowedFrameNavigation,
  isAllowedMainFrameNavigation,
  isAllowedPermission,
  isAllowedSubframeNavigation,
} from '../src/web-guards.ts';

const base = 'http://127.0.0.1:3001';

test('main frame: only the app start page', () => {
  assert.equal(isAllowedMainFrameNavigation(base + '/', base), true);
  for (const url of [base, base + '/?x=1', base + '/#a', base + '/preview-frame.html', 'http://127.0.0.1:3002/',
    'http://localhost:3001/', 'https://example.com/', 'about:blank', 'data:text/html,x', 'blob:' + base + '/1']) {
    assert.equal(isAllowedMainFrameNavigation(url, base), false, url);
  }
  // Before the kernel has started there is no app address: nothing is allowed.
  assert.equal(isAllowedMainFrameNavigation('/', ''), false);
});

test('subframes: the preview host page and blob documents the app made, nothing else', () => {
  const allowed = [
    base + '/preview-frame.html',
    'HTTP://127.0.0.1:3001/preview-frame.html', // scheme and host are case-insensitive; the browser normalises them
    'blob:' + base + '/0b9c6b9e-2f6c-4d7e-9a43-7d9a7d1b6a10',
  ];
  for (const url of allowed) assert.equal(isAllowedSubframeNavigation(url, base), true, url);
  const refused = [
    base + '/preview-frame.html?d=secret', // query string
    base + '/preview-frame.html#x',
    base + '/preview-frame.html?',
    base + '/Preview-Frame.html', // path is case-sensitive
    base + '/preview-frame.htm',
    base + '/', // same origin, other path
    base + '/index.html',
    base + '/api/workspace/asset?path=a.html',
    base + '/x/../preview-frame.html?x', // normalises to the page but carries a query
    'http://127.0.0.1:3002/preview-frame.html', // other port
    'http://localhost:3001/preview-frame.html', // other host name for the same machine
    'https://127.0.0.1:3001/preview-frame.html',
    'https://example.com/leak?d=secret',
    'about:blank',
    'about:srcdoc',
    'data:text/html,<p>x</p>',
    'javascript:alert(1)',
    'file:///C:/Windows/win.ini',
    'blob:null/0b9c6b9e-2f6c-4d7e-9a43-7d9a7d1b6a10', // made by the sandboxed (opaque-origin) preview
    'blob:https://example.com/1',
    'blob:http://127.0.0.1:3002/1',
    'not a url',
    '',
  ];
  for (const url of refused) assert.equal(isAllowedSubframeNavigation(url, base), false, url);
  assert.equal(isAllowedSubframeNavigation(base + '/preview-frame.html', ''), false);
  assert.equal(isAllowedSubframeNavigation(base + '/preview-frame.html', 'file:///app'), false);
});

test('will-frame-navigate decision picks the rule by frame', () => {
  assert.equal(isAllowedFrameNavigation({ url: base + '/', isMainFrame: true }, base), true);
  assert.equal(isAllowedFrameNavigation({ url: base + '/', isMainFrame: false }, base), false);
  assert.equal(isAllowedFrameNavigation({ url: base + '/preview-frame.html', isMainFrame: true }, base), false);
  assert.equal(isAllowedFrameNavigation({ url: base + '/preview-frame.html', isMainFrame: false }, base), true);
});

test('guardNavigation cancels refused navigations on every event and all redirects', () => {
  const listeners = {};
  const contents = { on: (name, fn) => { listeners[name] = fn; } };
  let appBase = base;
  guardNavigation(contents, () => appBase);
  assert.deepEqual(Object.keys(listeners).sort(), ['will-frame-navigate', 'will-navigate', 'will-redirect']);
  const fire = (name, url, isMainFrame) => {
    let prevented = false;
    listeners[name]({ url, isMainFrame, preventDefault: () => { prevented = true; } });
    return prevented;
  };
  assert.equal(fire('will-navigate', base + '/', true), false);
  assert.equal(fire('will-navigate', 'https://example.com/', true), true);
  assert.equal(fire('will-frame-navigate', base + '/preview-frame.html', false), false);
  assert.equal(fire('will-frame-navigate', 'https://example.com/leak?d=1', false), true);
  assert.equal(fire('will-frame-navigate', 'http://127.0.0.1:9/leak', false), true);
  assert.equal(fire('will-frame-navigate', 'https://example.com/', true), true);
  assert.equal(fire('will-redirect', base + '/', true), true);
  assert.equal(fire('will-redirect', base + '/preview-frame.html', false), true);
  // The kernel can restart on another port; the rules follow the current address.
  appBase = 'http://127.0.0.1:4000';
  assert.equal(fire('will-frame-navigate', base + '/preview-frame.html', false), true);
  assert.equal(fire('will-frame-navigate', appBase + '/preview-frame.html', false), false);
});

test('permissions: default deny; clipboard writing only for the app top-level document', () => {
  assert.deepEqual([...APP_PERMISSIONS], ['clipboard-sanitized-write']);
  const ask = (permission, requestingUrl, isMainFrame = true) => isAllowedPermission({ permission, requestingUrl, isMainFrame }, base);
  assert.equal(ask('clipboard-sanitized-write', base + '/'), true);
  assert.equal(ask('clipboard-sanitized-write', base), true); // check handler passes an origin
  assert.equal(ask('clipboard-sanitized-write', base + '/', false), false); // any subframe, the preview included
  assert.equal(ask('clipboard-sanitized-write', base + '/preview-frame.html', false), false);
  assert.equal(ask('clipboard-sanitized-write', 'null', false), false);
  assert.equal(ask('clipboard-sanitized-write', 'https://example.com/'), false);
  assert.equal(ask('clipboard-sanitized-write', 'http://127.0.0.1:3002/'), false);
  assert.equal(ask('clipboard-sanitized-write', 'blob:' + base + '/1'), false);
  assert.equal(ask('clipboard-sanitized-write', ''), false);
  for (const permission of ['media', 'display-capture', 'notifications', 'geolocation', 'clipboard-read', 'midi', 'midiSysex',
    'hid', 'serial', 'usb', 'fullscreen', 'pointerLock', 'openExternal', 'fileSystem', 'idle-detection', 'local-fonts',
    'window-management', 'storage-access', 'unknown', 'CLIPBOARD-SANITIZED-WRITE']) {
    assert.equal(ask(permission, base + '/'), false, permission);
  }
  assert.equal(isAllowedPermission({ permission: 'clipboard-sanitized-write', requestingUrl: base + '/', isMainFrame: true }, ''), false);
});

test('guardPermissions answers both the request and the check handler with the same rule', () => {
  let request, check;
  guardPermissions({ setPermissionRequestHandler: fn => { request = fn; }, setPermissionCheckHandler: fn => { check = fn; } }, () => base);
  const answers = [];
  request(null, 'media', granted => answers.push(granted), { isMainFrame: true, requestingUrl: base + '/' });
  request(null, 'notifications', granted => answers.push(granted), { isMainFrame: true, requestingUrl: base + '/' });
  request(null, 'clipboard-sanitized-write', granted => answers.push(granted), { isMainFrame: true, requestingUrl: base + '/' });
  request(null, 'clipboard-sanitized-write', granted => answers.push(granted), { isMainFrame: false, requestingUrl: base + '/preview-frame.html' });
  assert.deepEqual(answers, [false, false, true, false]);
  assert.equal(check(null, 'clipboard-sanitized-write', base, { isMainFrame: true }), true);
  assert.equal(check(null, 'clipboard-sanitized-write', base, { isMainFrame: true, requestingUrl: base + '/' }), true);
  assert.equal(check(null, 'geolocation', base, { isMainFrame: true }), false);
  assert.equal(check(null, 'clipboard-sanitized-write', 'null', { isMainFrame: false }), false);
});
