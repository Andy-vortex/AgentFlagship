"""Screenshots of the main screen, the 3D office and the small world's panels in real Chrome, against the isolated
fixture kernel (scripts/delivery-fixture.mts). No model calls; every request stays on 127.0.0.1.

Usage: python3 scripts/ui-screenshots.py <out-dir> [scene ...]
With scene names, only those scenes run (see SCENES at the bottom). Writes <scene>-....png, report.json (per scene:
its shots, what was checked, what went wrong) and console.log. Exits 1 when any scene failed; the other scenes still run.

Data, all reused:
  - the fixture kernel, scenario ADVICE (the main screen with a plan to approve and past deliveries) and STATES (one
    member in each state the 3D office draws; added for this script);
  - the small world: scripts/ui-screenshots-world.mts runs the page's own fake world kernel
    (packages/ui/src/world/fixture.ts) with the kernel's built-in catalog; this script answers the page's /api/world
    requests to the fixture kernel from it, so the page sees one kernel. World events (payroll, purchases) reach the
    page the way the kernel's do: as frames on its office WebSocket (see TAP);
  - the 3D view's page switches (packages/ui/src/office3d/README.md): __AO_OFFICE3D_TEAM__ (a stand-in team of 0-20)
    and __AO_OFFICE3D_CLOCK__ (fixed daylight).
Theme: the app follows the system theme by default; color_scheme emulation switches it and the script waits until
<html data-theme> says so.

Before each picture the scene checks its target is visible; after each scene: no console error and no page error
(besides the few named in the scene, such as the 404 for GET /api/world on a page without the world), and no write
request that the scene did not name (any other POST/PUT/PATCH/DELETE is blocked and fails the scene). Requests that
leave 127.0.0.1 are blocked and fail the scene too. With the stage docked beside the chat the conversation header is
also measured (as the earlier screenshot run did): every part inside the header, no overlaps, no clipped button, the
subtitle never cut mid-segment.
"""
import base64, json, os, re, shutil, socket, subprocess, sys, tempfile, threading, time, traceback
from pathlib import Path
from urllib.request import Request, urlopen
from browser_session import STOP_ON_STDIN, connect, press_agrees, press_agrees_key, stop_fixture
from held_form_checks import IN_SIGHT
from held_key_checks import Keyboard
from world_shop_checks import COUNTS, fixed_day
from playwright.sync_api import TimeoutError, expect, sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
only = set(sys.argv[2:])
out.mkdir(parents=True, exist_ok=True)

WIDTHS = [(1024, 768), (1280, 800), (1440, 900), (1920, 1080)]  # main screen and 3D: every width
PANEL_WIDTHS = [(1440, 900), (1024, 768)]                          # panels: the usual width and the narrowest
THEMES = ('light', 'dark')
CLOCK = 720  # noon: the same daylight in every picture
SHOP_DAY = COUNTS['today'][5:]  # the day the fake world's shop takes for today, so what is in season does not depend on the date of the run
AGENTS = 'claude,codex,gemini'  # installed in the ADVICE fixture; the world's members

report = {'scenes': [], 'shots': [], 'header': {}, 'browser_version': None}
log_lines = []
started = time.monotonic()


def note(text):
    line = f'[{time.monotonic() - started:7.2f}s] {text}'
    log_lines.append(line)
    print(line, flush=True)


# Office WebSocket tap: the kernel's events arrive as JSON frames on this socket; the world events of the fake world
# are handed to the page the same way (a message event on the live socket, read by the app's own onmessage).
TAP = """(() => {
  const Native = window.WebSocket, sockets = [];
  class Tapped extends Native { constructor(...args) { super(...args); sockets.push(this); } }
  window.WebSocket = Tapped;
  window.__AO_SHOT_WS__ = (event) => {
    const ws = sockets.filter((s) => s.readyState === Native.OPEN).at(-1);
    if (!ws) return false;
    ws.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(event) }));
    return true;
  };
})();"""

# No WebGL: what a computer without it sees (the 3D view's own check asks a canvas for webgl2 / webgl).
NO_WEBGL = """(() => {
  for (const C of [window.HTMLCanvasElement, window.OffscreenCanvas]) {
    if (!C) continue;
    const get = C.prototype.getContext;
    C.prototype.getContext = function (type, ...rest) { return /webgl/i.test(String(type)) ? null : get.call(this, type, ...rest); };
  }
})();"""

# Header parts, left to right: avatar group, title block, each view tab, the process button (the earlier run's check;
# screen-reader-only text is skipped, it is not drawn).
HEADER_GEOMETRY = """(() => {
  const h = document.querySelector('[data-testid=conversation-header]');
  if (!h) return {missing: true};
  const box = el => { const r = el.getBoundingClientRect(); return {left: r.left, right: r.right, width: r.width}; };
  const left = h.firstElementChild;
  const parts = [];
  for (const el of left.children) {
    if (el.classList.contains('sr-only') || el.getAttribute('role') === 'status') continue;
    parts.push([el.tagName === 'SPAN' ? 'avatars' : 'title', el]);
  }
  for (const el of h.querySelectorAll('[role=tab]')) parts.push(['tab:' + (el.getAttribute('aria-label') || '?'), el]);
  const toggle = h.querySelector('[data-testid=topbar-inspector-toggle]');
  if (toggle) parts.push(['process', toggle]);
  const H = box(h), problems = [], rects = parts.map(([name, el]) => [name, box(el), el]);
  for (const [name, r, el] of rects) {
    if (r.left < H.left - 0.5 || r.right > H.right + 0.5) problems.push(name + ' outside the header');
    if (el.tagName === 'BUTTON' && el.scrollWidth > el.clientWidth + 1) problems.push(name + ' clips its content');
    for (const span of el.tagName === 'BUTTON' ? el.querySelectorAll('span') : []) {
      const t = box(span);
      if (span.textContent && (t.left < r.left - 0.5 || t.right > r.right + 0.5)) problems.push(name + ' label clipped');
    }
  }
  const sub = h.querySelector('[data-testid=conversation-subtitle]');
  let subtitle = null;
  if (!sub) problems.push('subtitle missing');
  else {
    const S = sub.getBoundingClientRect(), shown = [], hidden = [];
    for (const el of sub.children) {
      const r = el.getBoundingClientRect();
      if (r.bottom <= S.bottom + 0.5) {
        shown.push(el.textContent);
        if (r.right > S.right + 0.5 || el.scrollWidth > el.clientWidth + 1) problems.push('subtitle cut: ' + el.textContent);
      } else {
        hidden.push(el.textContent);
        if (r.top < S.bottom - 0.5) problems.push('subtitle half shown: ' + el.textContent);
      }
    }
    if (!shown.length) problems.push('subtitle empty');
    subtitle = {shown: shown.join(''), hidden: hidden.join('')};
  }
  for (let i = 0; i < rects.length; i++) for (let j = i + 1; j < rects.length; j++) {
    const [a, ra] = rects[i], [b, rb] = rects[j];
    if (ra.width > 0 && rb.width > 0 && ra.right > rb.left + 0.5 && rb.right > ra.left + 0.5) problems.push(a + ' overlaps ' + b);
  }
  return {layout: h.dataset.layout, width: Math.round(H.width), subtitle, problems};
})()"""


# A question asked with POST because it carries a path; the kernel writes nothing (openapi.yaml). A plan card asks it.
READS = {('POST', '/api/local-projects/inspect')}


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def drain(stream):
    """Keeps reading a child's stdout after its ready line, so a chatty child never blocks on a full pipe."""
    threading.Thread(target=lambda: [None for _ in stream], daemon=True).start()


def node_env(home):
    env = dict(HOME=home, TMPDIR=home, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    return env


class Kernel:
    """One isolated fixture kernel (in-memory database, temporary home)."""

    def __init__(self, scenario):
        self.scenario = scenario
        self.tmp = tempfile.mkdtemp(prefix='af-browser-', dir='/tmp')
        self.port = free_port()
        self.url = f'http://127.0.0.1:{self.port}/'
        self.proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                                      'scripts/delivery-fixture.mts', str(self.port), scenario, STOP_ON_STDIN], cwd=root,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=node_env(self.tmp))
        assert any(line.startswith('AF_READY') for line in self.proc.stdout), 'fixture kernel ' + scenario + ' did not start'
        drain(self.proc.stdout)
        note(f'kernel {scenario} on {self.url}')

    def stop(self):
        stop_fixture(self.proc, self.tmp, timeout=15)  # hang guard only

    def close(self):
        self.stop()
        shutil.rmtree(self.tmp)


class World:
    """scripts/ui-screenshots-world.mts: the fake world kernel over HTTP (see there). sets: with sample sets and seasons (SW-G)."""

    def __init__(self, sets=False):
        self.tmp = tempfile.mkdtemp(prefix='af-world-', dir='/tmp')
        self.proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                                      'scripts/ui-screenshots-world.mts', AGENTS] + (['sets'] if sets else []), cwd=root, stdout=subprocess.PIPE, text=True,
                                     env={**node_env(self.tmp), 'AGENTHUB_WORLD_TEST_DAY': SHOP_DAY})
        line = self.proc.stdout.readline()
        assert line.startswith('AF_WORLD_READY '), 'world fixture did not start: ' + line
        self.base = 'http://127.0.0.1:' + line.split()[1].strip()
        drain(self.proc.stdout)
        self.delivered = 0
        note('world fixture on ' + self.base)

    def call(self, method, path, data=None):
        req = Request(self.base + path, method=method, data=None if data is None else json.dumps(data).encode(),
                      headers={'Content-Type': 'application/json'})
        with urlopen(req, timeout=10) as res:
            return json.loads(res.read().decode())

    def close(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            self.proc.wait(timeout=15)
        shutil.rmtree(self.tmp, ignore_errors=True)


class Shots:
    """One browser page on one kernel, with the request guard, the console record and the scene bookkeeping."""

    def __init__(self, browser, kernel, world=None, init='', name='page', org=None):
        self.kernel, self.world, self.name = kernel, world, name
        self.org = org  # what GET /api/org answers instead of the kernel's own
        self.context = browser.new_context(viewport={'width': 1440, 'height': 900}, locale='zh-CN', color_scheme='light')
        self.context.add_init_script(TAP + init)
        self.page = self.context.new_page()
        self.page.set_default_timeout(15000)
        self.console, self.errors, self.blocked, self.writes = [], [], [], []
        self.allow = []  # (method, path prefix) the current scene may send
        self.page.on('console', lambda m: self.console.append((m.type, m.text, (m.location or {}).get('url', ''))))
        self.page.on('pageerror', lambda e: self.errors.append(str(e)))
        self.page.route('**/*', self._route)
        self.page.goto(kernel.url, wait_until='domcontentloaded')
        connect(self.page, kernel.tmp)
        self.page.locator('[data-kernel-status=connected]').wait_for()
        self.theme = 'light'
        self.set_theme('light')

    def _route(self, route):
        req = route.request
        if not req.url.startswith(self.kernel.url):
            self.blocked.append('outside 127.0.0.1: ' + req.method + ' ' + req.url)
            return route.abort()
        path = req.url[len(self.kernel.url) - 1:]
        if req.method not in ('GET', 'HEAD', 'OPTIONS') and (req.method, path) not in READS:
            if any(req.method == m and path.split('?')[0].startswith(p) for m, p in self.allow):
                self.writes.append(req.method + ' ' + path)
            elif (req.method, path) == ('PUT', '/api/world/milestones/seen'):
                pass  # sent by any page on its first look at a world, whatever the scene
            else:
                self.blocked.append('write: ' + req.method + ' ' + path)
                return route.abort()
        if self.world == 'off' and (path == '/api/world' or path.startswith('/api/world/') or path.startswith('/api/world?')):
            # A kernel without the world: only then the looks of __AO_OFFICE3D_LOOKS__ are drawn.
            return route.fulfill(status=404, content_type='application/json', body='{"error":"not found"}')
        if self.world and (path == '/api/world' or path.startswith('/api/world/') or path.startswith('/api/world?')):
            return route.fulfill(response=route.fetch(url=self.world.base + path))
        if self.org and req.method == 'GET' and path == '/api/org':
            return route.fulfill(json=self.org)
        route.continue_()

    def set_theme(self, theme):
        self.page.emulate_media(color_scheme=theme)
        self.page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
        self.theme = theme
        self.page.wait_for_timeout(250)

    def size(self, width, height):
        self.page.set_viewport_size({'width': width, 'height': height})
        self.page.wait_for_timeout(400)

    def shot(self, scene, name):
        assert name not in {s['file'] for s in report['shots']}, 'two pictures named ' + name
        file = name + '.png'
        self.page.screenshot(path=str(out / file))
        vp = self.page.viewport_size
        report['shots'].append({'file': file, 'scene': scene['name'], 'theme': self.theme, 'viewport': [vp['width'], vp['height']]})
        scene['shots'].append(file)

    def header(self, scene, key):
        result = self.page.evaluate(HEADER_GEOMETRY)
        report['header'][key] = result
        if result.get('missing') or result['problems']:
            scene['problems'].append('conversation header ' + key + ': ' + json.dumps(result.get('problems', 'missing'), ensure_ascii=False))

    def pump(self):
        """Hand the world events emitted since the last call to the page's WebSocket, in order."""
        if not self.world:
            return
        events = self.world.call('GET', '/__fixture/events')['events']
        for event in events[self.world.delivered:]:
            assert self.page.evaluate('e => window.__AO_SHOT_WS__(e)', event), 'no open office WebSocket to hand the event to'
            self.world.delivered += 1

    def close(self):
        self.context.close()


def run_scene(s, name, body, allow=(), console_ok=None):
    """Runs one scene on page `s`: the body takes pictures with s.shot(scene, ...); any assertion, a console or page
    error (unless console_ok accepts it), a blocked request or a write the scene did not name fails it."""
    if only and name not in only:
        return
    scene = {'name': name, 'page': s.name, 'shots': [], 'problems': [], 'writes': []}
    report['scenes'].append(scene)
    c0, e0, b0, w0 = len(s.console), len(s.errors), len(s.blocked), len(s.writes)
    s.allow = list(allow)
    t0 = time.monotonic()
    try:
        body(scene)
    except Exception as e:
        scene['problems'].append('error: ' + ''.join(traceback.format_exception_only(type(e), e)).strip()[:1500])
        try:
            s.page.screenshot(path=str(out / f'failed-{name}.png'))
            # Leave the page as the next scene expects it: nothing open, usual size, light theme.
            for _ in range(3):
                s.page.keyboard.press('Escape')
            close_stage(s)
            s.size(1440, 900)
            s.set_theme('light')
        except Exception:
            pass
    s.page.wait_for_timeout(200)  # let late console lines of this scene arrive
    s.allow = []
    bad = [c for c in s.console[c0:] if c[0] == 'error' and not (console_ok and console_ok(c))]
    if bad:
        scene['problems'].append('console errors: ' + json.dumps(bad, ensure_ascii=False)[:1500])
    crowded = sum('Too many active WebGL contexts' in c[1] for c in s.console[c0:])
    if crowded:  # a page may have 16; the 3D view has one while it is open and gives it back when it closes
        scene['problems'].append(f'the browser took a WebGL context away {crowded} times: something keeps them')
    if len(s.errors) > e0:
        scene['problems'].append('page errors: ' + json.dumps(s.errors[e0:], ensure_ascii=False)[:1500])
    if len(s.blocked) > b0:
        scene['problems'].append('blocked requests: ' + json.dumps(s.blocked[b0:], ensure_ascii=False))
    scene['writes'] = s.writes[w0:]
    scene['seconds'] = round(time.monotonic() - t0, 1)
    scene['ok'] = not scene['problems']
    note(('PASS ' if scene['ok'] else 'FAIL ') + name + f" ({len(scene['shots'])} pictures, {scene['seconds']} s)"
         + ('' if scene['ok'] else ': ' + ' | '.join(scene['problems'])))


def world_404(c):
    """A page on a kernel without world routes learns so from a 404 for GET /api/world; Chrome logs that line."""
    return c[1].startswith('Failed to load resource') and c[2].split('?')[0].endswith('/api/world')


# ── helpers on the page ────────────────────────────────────────────────────────────────────────────────────────────

def tid(s, test_id):
    return s.page.get_by_test_id(test_id)


def close_stage(s):
    """Closes the workspace beside the chat: a docked stage goes floating on a second click, a floating one closes."""
    for _ in range(4):
        floating = tid(s, 'floating-workspace-window')
        if floating.count():
            tid(s, 'float-close-btn').first.click()
            expect(floating).to_have_count(0)
            continue
        active = s.page.locator('[data-testid^="view-tab-"][aria-pressed=true]')
        if not active.count():
            return
        active.first.click()
        s.page.wait_for_timeout(300)
    raise AssertionError('the stage did not close')


def open_view(s, key):
    """Docks view `key` (2d / 3d / list / split) beside the chat."""
    close_stage(s)
    tid(s, 'view-tab-' + key).click()
    expect(tid(s, 'view-tab-' + key)).to_have_attribute('aria-pressed', 'true')
    expect(tid(s, 'docked-workspace-panel')).to_be_visible()


def wait_3d(s, settle=1500):
    """The 3D view is up: its canvas with name tags (WebGL) or its list (no WebGL), then a moment to draw."""
    expect(tid(s, 'office3d').first).to_be_visible()
    if tid(s, 'office3d-fallback').count() == 0:
        expect(s.page.locator('[data-testid=office3d] canvas').first).to_be_attached()
        try:
            tid(s, 'desk-tag').first.wait_for(state='attached', timeout=20000)
        except Exception:
            pass  # an empty room has no name tags
    s.page.wait_for_timeout(settle)


def each_theme(s, fn):
    for theme in THEMES:
        s.set_theme(theme)
        fn(theme)
    s.set_theme('light')


def three_looks(s, scene, name):
    """Light, dark, and dark without any colour: <name>-light, <name>-dark, <name>-gray."""
    each_theme(s, lambda theme: s.shot(scene, f'{name}-{theme}'))
    s.set_theme('dark')
    grey = s.page.add_style_tag(content='html { filter: grayscale(1); }')
    s.page.wait_for_timeout(150)
    s.shot(scene, f'{name}-gray')
    grey.evaluate('e => e.remove()')
    s.set_theme('light')


def panel_matrix(s, scene, name, open_panel, close_panel):
    """The panel at the usual width and the narrowest, light and dark: <name>-<theme>-<width>.png."""
    for width, height in PANEL_WIDTHS:
        s.size(width, height)
        open_panel()
        each_theme(s, lambda theme: s.shot(scene, f'{name}-{theme}-{width}'))
        close_panel()
    s.size(1440, 900)


# ── scenes: main screen and the 3D office with 20 people, at every width, whole window and beside the chat ─────────

def scene_matrix(s):
    def body(scene):
        first = True
        for theme in THEMES:
            s.set_theme(theme)
            for width, height in WIDTHS:
                s.size(width, height)
                close_stage(s)
                s.page.wait_for_timeout(300)
                s.shot(scene, f'main-{theme}-{width}')
                s.header(scene, f'main-{theme}-{width}')
                open_view(s, '3d')
                wait_3d(s, 6000 if first else 2000)
                first = False
                if not report.get('webgl'):
                    report['webgl'] = s.page.evaluate("(()=>{const c=document.createElement('canvas');const g=c.getContext('webgl2')||c.getContext('webgl');"
                                                      "if(!g)return null;const d=g.getExtension('WEBGL_debug_renderer_info');"
                                                      "return d?g.getParameter(d.UNMASKED_RENDERER_WEBGL):g.getParameter(g.RENDERER);})()")
                expect(tid(s, 'office3d-fallback')).to_have_count(0)
                s.shot(scene, f'office3d-20-{theme}-{width}-dock')
                s.header(scene, f'dock-{theme}-{width}')
                tid(s, 'view-tab-3d').click()  # docked -> floating window
                expect(tid(s, 'floating-workspace-window')).to_be_visible()
                tid(s, 'float-maximize-btn').click()
                wait_3d(s, 2000)
                s.shot(scene, f'office3d-20-{theme}-{width}-max')
                close_stage(s)
                open_view(s, 'split')
                expect(tid(s, 'split-stage-top')).to_be_visible()
                wait_3d(s, 2000)
                s.shot(scene, f'main-{theme}-{width}-split')
                s.header(scene, f'split-{theme}-{width}')
                close_stage(s)
        s.set_theme('light')
        s.size(1440, 900)
        open_view(s, '3d')
        wait_3d(s)
        # The process pane (Ctrl+J, the button's shortcut): beside a docked stage it opens as a drawer over the page,
        # a dialog (P3b): focus moves in; it is closed with the same key.
        s.page.keyboard.press('Control+J')
        expect(tid(s, 'topbar-inspector-toggle')).to_have_attribute('aria-expanded', 'true')
        expect(s.page.get_by_role('dialog', name='过程：终端输出和改动的代码')).to_be_visible()
        s.page.wait_for_timeout(600)
        s.shot(scene, 'main-light-1440-dock-inspector')
        s.header(scene, 'dock-inspector-light-1440')
        s.page.keyboard.press('Control+J')
        expect(tid(s, 'topbar-inspector-toggle')).to_have_attribute('aria-expanded', 'false')
        close_stage(s)
    run_scene(s, 'main-and-office3d-20', body)


# ── scenes: the small world's panels (world fixture) ────────────────────────────────────────────────────────────────

def scene_wallet(s):
    def open_():
        tid(s, 'wallet-chip').click()
        expect(tid(s, 'wallet-popover')).to_be_visible()
        expect(tid(s, 'wallet-treasury')).to_be_visible()

    def close():
        s.page.keyboard.press('Escape')
        if tid(s, 'wallet-popover').count():
            tid(s, 'wallet-chip').click()
        expect(tid(s, 'wallet-popover')).to_have_count(0)
    run_scene(s, 'wallet-popover', lambda scene: panel_matrix(s, scene, 'wallet-popover', open_, close))


def scene_ledger(s):
    def open_():
        tid(s, 'wallet-chip').click()
        tid(s, 'wallet-open-ledger').click()
        expect(tid(s, 'ledger-drawer')).to_be_visible()
        expect(tid(s, 'ledger-row').first).to_be_visible()

    def close():
        s.page.get_by_role('button', name='关闭账本').click()
        expect(tid(s, 'ledger-drawer')).to_have_count(0)
    run_scene(s, 'ledger', lambda scene: panel_matrix(s, scene, 'ledger', open_, close))


def scene_profile(s):
    def open_():
        s.page.keyboard.press('Control+K')
        tid(s, 'command-palette-input').fill('资料')
        s.page.locator('[data-testid^="command-item-profile-"]').first.click()
        expect(tid(s, 'member-profile-panel')).to_be_visible()

    def close():
        s.page.get_by_role('button', name='关闭成员资料').click()
        expect(tid(s, 'member-profile-panel')).to_have_count(0)
    run_scene(s, 'profile-panel', lambda scene: panel_matrix(s, scene, 'profile-panel', open_, close))


def scene_rename(s):
    def open_():
        s.page.get_by_test_id('conversation-title').hover()
        tid(s, 'session-rename-header').click()
        box = tid(s, 'session-title-input-header')
        expect(box).to_be_focused()
        box.fill('核对预约接口的交付')

    def close():
        tid(s, 'session-title-input-header').press('Escape')
        expect(tid(s, 'session-title-input-header')).to_have_count(0)
    run_scene(s, 'rename-inline', lambda scene: panel_matrix(s, scene, 'rename-inline', open_, close))


def scene_palette(s):
    def open_():
        s.page.keyboard.press('Control+K')
        expect(s.page.get_by_role('dialog', name='快捷指令')).to_be_visible()

    def close():
        s.page.keyboard.press('Escape')
        expect(tid(s, 'command-palette-input')).to_have_count(0)
    run_scene(s, 'command-palette', lambda scene: panel_matrix(s, scene, 'command-palette', open_, close))


def scene_settings(s):
    def body(scene):
        def open_():
            s.page.keyboard.press('Control+,')
            expect(s.page.get_by_role('dialog', name='设置中心')).to_be_visible()

        def close():
            s.page.keyboard.press('Escape')
            expect(tid(s, 'settings-tab-cli')).to_have_count(0)
        panel_matrix(s, scene, 'settings', open_, close)

        def open_world():
            open_()
            tid(s, 'settings-tab-worldOffice').click()
            expect(tid(s, 'world-settings-form')).to_be_visible()
        panel_matrix(s, scene, 'settings-world', open_world, close)
    run_scene(s, 'settings', body)


def open_org(s):
    s.page.keyboard.press('Control+,')
    expect(s.page.get_by_role('dialog', name='设置中心')).to_be_visible()
    tid(s, 'settings-tab-org').click()


def close_org(s):
    s.page.keyboard.press('Escape')
    expect(tid(s, 'settings-tab-org')).to_have_count(0)


def scene_org_real(s):
    """R2: the organization page on the real kernel, no stand-in: a refusal at its field, a save that is still there
    after a reload, a template, and the switch that stays off because nothing applies positions yet."""
    def body(scene):
        def open_():
            open_org(s)
            expect(tid(s, 'org-unavailable')).to_have_count(0)
            expect(tid(s, 'org-enforcement')).to_contain_text('职位限制：未生效')
            expect(tid(s, 'org-enforcement')).to_contain_text('这一版还不能让职位限制生效')
            expect(tid(s, 'org-enforce-toggle')).to_be_disabled()
            expect(tid(s, 'org-always-true')).to_contain_text('任何职位都不能替你点头')
        panel_matrix(s, scene, 'settings-org-real', open_, lambda: close_org(s))

        open_()
        tid(s, 'org-position-pos.staff').click()
        tid(s, 'org-position-name').fill('组员')
        tid(s, 'org-member-codex').select_option(label='组员')
        with s.page.expect_response(lambda r: r.url.endswith('/api/org') and r.request.method == 'PUT') as saved:
            tid(s, 'org-save').click()
        assert saved.value.status == 200, saved.value.text()
        org = saved.value.json()
        assert org['enforced'] is False and [(m['agentId'], m['positionName']) for m in org['members']] == [('codex', '组员')], org
        expect(tid(s, 'org-save-bar')).to_contain_text('已保存')
        expect(tid(s, 'org-ask-enforce')).to_have_count(0)
        close_org(s)
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        open_()
        expect(tid(s, 'org-position-pos.staff')).to_contain_text('组员')
        expect(tid(s, 'org-member-codex')).to_have_value('pos.staff')
        s.shot(scene, 'settings-org-real-saved-light-1440')
        close_org(s)
        open_profile(s, 'claude', 'position')
        expect(tid(s, 'member-position')).to_contain_text('有没有职位，干活都一样')
        s.shot(scene, 'member-position-none-light-1440')
        close_profile(s)
        open_org(s)

        # The small-team template keeps the staff position, so nobody loses one and nothing is asked.
        tid(s, 'org-preset-small').click()
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('已保存')
        expect(tid(s, 'org-position-pos.director')).to_have_count(0)
        expect(tid(s, 'org-enforcement')).to_have_attribute('data-enforced', 'false')

        # Nobody holds a position again: the scenes after this one use the same kernel.
        tid(s, 'org-member-codex').select_option('')
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save')).to_have_count(0)
        expect(tid(s, 'org-member-codex')).to_have_value('')
        close_org(s)
    run_scene(s, 'settings-org-real', body, allow=[('PUT', '/api/org')])


def scene_org_transfer(s):
    """R2b, on the real kernel: a refused file, the preview of an import (nothing is saved before the yes), the import
    and what the page says afterwards; the export file goes back in unchanged."""
    def body(scene):
        def choose(value):
            raw = value if isinstance(value, bytes) else json.dumps(value, ensure_ascii=False).encode()
            tid(s, 'org-import-file').set_input_files({'name': '别人的架构.json', 'mimeType': 'application/json', 'buffer': raw})

        def saved():
            with s.page.expect_download() as d:
                tid(s, 'org-export').click()
            assert d.value.suggested_filename == 'agentflagship-org.json', d.value.suggested_filename
            return json.loads(Path(d.value.path()).read_bytes())

        def changed(file):
            staff = next(p for p in file['positions'] if p['id'] == 'pos.staff')
            staff['grants'].update(canSupervise=True, writeScope=[], maxAttempts=None)
            staff['duties'].update(summary='接活干活，听部门经理安排', items=['先看懂再动手', '改完自己先跑一遍检查，跑不过的不要交'])
            file['positions'] = [p for p in file['positions'] if p['id'] != 'pos.director']
            file['positions'].append({**staff, 'id': 'pos_0123456789abcdef', 'name': '复核员', 'sortOrder': 9,
                                      'grants': {**staff['grants'], 'canReview': True, 'writeScope': ['src/ui/', 'docs/'], 'roles': []}})
            file['rules']['reviewerOutranks'] = True
            file['departments'] = [{'id': 'dept_0123456789abcdef', 'name': '前端部', 'sortOrder': 0}]
            file['members'] = [{'agentId': 'codex', 'positionId': 'pos_0123456789abcdef', 'departmentId': 'dept_0123456789abcdef',
                                'reportsTo': '~user', 'personalDuty': '看管接口', 'limits': {'maxTasksPerRun': 2}}]
            return file

        open_org(s)
        original = saved()
        assert original['format'] == 'agentflagship-org-v1' and 'enforced' not in original, original
        choose({**original, 'enforced': True})
        expect(tid(s, 'org-transfer-problem')).to_contain_text('没有改动任何内容')
        tid(s, 'org-transfer-problem').scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-transfer-refused-{theme}-1440'))
        close_org(s)

        def open_():
            open_org(s)
            choose(changed(json.loads(json.dumps(original))))
            expect(s.page.get_by_role('dialog', name='核对要导入的组织架构')).to_be_visible()
            expect(s.page.get_by_role('region', name='将要改动的内容')).to_be_focused()
            expect(tid(s, 'org-import-confirm')).to_be_disabled()

        def close():
            s.page.keyboard.press('Escape')
            expect(tid(s, 'org-import-dialog')).to_have_count(0)
            expect(tid(s, 'org-import')).to_be_visible()
            close_org(s)
        panel_matrix(s, scene, 'settings-org-transfer', open_, close)

        # From the keyboard alone: scroll through it, tick both, confirm.
        open_()
        changes = tid(s, 'org-import-changes')
        s.page.keyboard.press('End')
        s.page.wait_for_timeout(600)
        assert changes.evaluate('e => e.scrollTop') > 0
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-transfer-end-{theme}-1440'))
        expect(changes.get_by_role('article', name='删除：总监')).to_have_count(1)
        expect(changes.get_by_role('article', name='新增：复核员')).to_have_count(1)
        expect(tid(s, 'org-import-change-pos.staff').get_by_test_id('org-import-field-grants.canSupervise')).to_have_attribute('data-wider', 'true')
        for name in ('duties', 'permissions'):
            s.page.keyboard.press('Tab')
            expect(tid(s, 'org-import-seen-' + name)).to_be_focused()
            expect(tid(s, 'org-import-confirm')).to_be_disabled()
            s.page.keyboard.press('Space')
        with s.page.expect_response(lambda r: r.url.endswith('/api/org/import')) as done:
            press_agrees_key(s.page, tid(s, 'org-import-confirm'))
        org = done.value.json()
        assert done.value.status == 200 and org['enforced'] is False, org
        expect(tid(s, 'org-import-dialog')).to_have_count(0)
        expect(tid(s, 'org-save-bar')).to_contain_text('已导入。职位限制：未生效。')
        expect(tid(s, 'org-enforcement')).to_contain_text('职位限制：未生效')
        expect(tid(s, 'org-member-codex')).to_have_value('pos_0123456789abcdef')
        s.shot(scene, 'settings-org-transfer-done-light-1440')

        # The exported file of now changes nothing; the first one brings the start back for the scenes after this one.
        choose(saved())
        expect(tid(s, 'org-import-dialog')).to_contain_text('和现在的组织架构一样')
        expect(tid(s, 'org-import-confirm')).to_be_disabled()
        tid(s, 'org-import-cancel').click()
        expect(tid(s, 'org-import-dialog')).to_have_count(0)
        choose(original)
        for name in ('duties', 'permissions'):
            tid(s, 'org-import-seen-' + name).check()
        press_agrees(s.page, tid(s, 'org-import-confirm'))
        expect(tid(s, 'org-import-dialog')).to_have_count(0)
        assert saved() == original
        close_org(s)
    run_scene(s, 'settings-org-transfer', body, allow=[('POST', '/api/org/check'), ('POST', '/api/org/import')],
              # The refused file is a 400, which the browser logs.
              console_ok=lambda c: c[2].endswith('/api/org/check') and '400' in c[1])


def scene_org(s):
    """R12: the organization page on the page's own fake service (page switch __AO_ORG_FIXTURE__ = 'demo')."""
    def body(scene):
        def open_():
            open_org(s)
            expect(tid(s, 'org-enforcement')).to_contain_text('职位限制：未生效')
        panel_matrix(s, scene, 'settings-org', open_, lambda: close_org(s))
        open_()
        # Every limit says it is not in effect: the 15 grants of the open position (P1-P13, and which skills and which MCP
        # tools it may use: P14 and P15, one line each).
        tid(s, 'org-position-pos.staff').click()
        expect(tid(s, 'org-grant-inactive')).to_have_count(15)
        tid(s, 'org-grant-canSupervise').scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-grants-{theme}-1440'))

        # Edit: a refused name stays unsaved, a good one is saved only after 「保存」.
        tid(s, 'org-position-add').click()
        tid(s, 'org-position-name').fill('')
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('没有保存')
        s.shot(scene, 'settings-org-problem-light-1440')
        tid(s, 'org-position-name').fill('实习生')
        tid(s, 'org-duty-add').click()
        tid(s, 'org-duty-item-0').fill('先看懂再动手')
        expect(tid(s, 'org-enforce-toggle')).to_be_disabled()
        # The draft outlives the window.
        close_org(s)
        open_org(s)
        expect(tid(s, 'org-position-name')).to_have_value('实习生')
        # Nobody may supervise any more: enforcing then needs two ticks.
        for agent in ('claude', 'codex', 'gemini'):
            tid(s, 'org-member-' + agent).select_option(label='实习生')
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('限制还没有生效')
        expect(tid(s, 'org-enforcement')).to_have_attribute('data-enforced', 'false')
        tid(s, 'org-ask-enforce').click()
        expect(tid(s, 'org-enforce-confirm')).to_be_disabled()
        tid(s, 'org-ack-NO_SUPERVISOR_ELIGIBLE').check()
        expect(tid(s, 'org-enforce-confirm')).to_be_disabled()
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-enforce-{theme}-1440'))
        tid(s, 'org-ack-NO_REVIEWER_PATH').check()
        press_agrees(s.page, tid(s, 'org-enforce-confirm'))
        expect(tid(s, 'org-enforcement')).to_contain_text('职位限制：已生效')
        expect(tid(s, 'org-grant-inactive')).to_have_count(0)
        expect(tid(s, 'org-enforce-dialog')).to_have_count(0)
        tid(s, 'org-enforcement').scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-active-{theme}-1440'))

        # Deleting a held position asks first; the people in it end up without one.
        tid(s, 'org-position-remove').click()
        expect(tid(s, 'org-position-remove-confirm')).to_be_visible()
        s.shot(scene, 'settings-org-remove-light-1440')
        press_agrees(s.page, tid(s, 'org-position-remove-yes'))
        expect(tid(s, 'org-member-claude')).to_have_value('')
        tid(s, 'org-discard').click()
        expect(tid(s, 'org-member-claude')).not_to_have_value('')
        close_org(s)
    run_scene(s, 'settings-org', body)


def scene_org_chart(s):
    """R13: the chart of who reports to whom: a card dragged onto another moves there with its people, a circle is
    refused with the reason, Escape lets go of a held card only, and the lists do the same from the keyboard."""
    def body(scene):
        def middle(member):
            box = tid(s, 'org-chart-' + member).bounding_box()
            return box['x'] + box['width'] / 2, box['y'] + box['height'] / 2

        def hold(member, target):
            x, y = middle(member)
            s.page.mouse.move(x, y)
            s.page.mouse.down()
            x, y = middle(target)
            s.page.mouse.move(x - 20, y - 6, steps=6)

        def open_():
            open_org(s)
            tid(s, 'org-chart').scroll_into_view_if_needed()
            tid(s, 'org-chart').evaluate('el => el.scrollIntoView({block: "start"})')
        panel_matrix(s, scene, 'settings-org-chart', open_, lambda: close_org(s))
        open_()
        superior = tid(s, 'org-chart-superior')
        # Down onto someone below: refused, nothing to save.
        hold('claude', 'codex')
        drop = tid(s, 'org-chart-drop')
        expect(drop).to_have_text('不能放：会绕成一圈')
        expect(tid(s, 'org-chart-codex')).to_have_css('border-top-style', 'dashed')
        s.shot(scene, 'settings-org-chart-refused-light-1440')
        s.page.mouse.up()
        expect(tid(s, 'org-chart-note')).to_contain_text('会绕成一圈')
        expect(tid(s, 'org-save')).to_have_count(0)
        # Escape lets go; the settings stay open.
        hold('gemini', 'opencode')
        s.page.keyboard.press('Escape')
        s.page.mouse.up()
        expect(tid(s, 'org-save')).to_have_count(0)
        expect(tid(s, 'org-chart')).to_be_visible()
        # A real move.
        hold('codex', 'opencode')
        expect(drop).to_have_text('放到这里')
        expect(tid(s, 'org-chart-opencode')).to_have_css('border-top-style', 'solid')
        expect(tid(s, 'org-chart-opencode')).to_have_css('border-top-width', '2px')
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-chart-drag-{theme}-1440'))
        s.page.mouse.up()
        expect(tid(s, 'org-chart-note')).to_contain_text('现在汇报给')
        tid(s, 'org-chart-codex').click()
        expect(superior).to_have_value('opencode')
        # From the keyboard: pick a card, choose; someone below cannot be chosen.
        tid(s, 'org-chart-opencode').focus()
        s.page.keyboard.press('Enter')
        expect(superior).to_have_value('claude')
        expect(superior.locator('option[value=gemini]')).to_be_disabled()
        superior.select_option('~user')
        tid(s, 'org-department-name').fill('测试部')
        s.page.keyboard.press('Enter')
        tid(s, 'org-chart-department').select_option(label='测试部')
        expect(tid(s, 'org-chart-opencode')).to_contain_text('测试部')
        s.shot(scene, 'settings-org-chart-moved-light-1440')
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('已保存')
        close_org(s)
    run_scene(s, 'settings-org-chart', body)


def scene_org_titles(s):
    """R12: a kernel that saves positions but does not enforce them yet: the switch stays off and saving never offers it."""
    def body(scene):
        open_org(s)
        expect(tid(s, 'org-enforcement')).to_contain_text('这一版还不能让职位限制生效')
        expect(tid(s, 'org-enforce-toggle')).to_be_disabled()
        tid(s, 'org-grant-canReview').click()
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('已保存')
        expect(tid(s, 'org-ask-enforce')).to_have_count(0)
        tid(s, 'org-enforcement').scroll_into_view_if_needed()
        s.shot(scene, 'settings-org-titles-light-1440')
        close_org(s)
    run_scene(s, 'settings-org-titles', body)


def scene_org_refused(s):
    """R12: a refused save loses nothing and marks the input the service named; a template says who loses the position first."""
    def body(scene):
        open_org(s)
        confirm, codex = tid(s, 'org-preset-confirm'), tid(s, 'org-member-codex')
        held = codex.input_value()
        tid(s, 'org-preset-small').click()
        expect(confirm).to_contain_text('会变成没有职位')
        expect(confirm).to_contain_text('2 个部门会去掉')
        expect(codex).to_have_value(held)
        s.shot(scene, 'settings-org-template-light-1440')
        tid(s, 'org-preset-no').click()
        expect(confirm).to_have_count(0)
        expect(tid(s, 'org-save')).to_have_count(0)
        tid(s, 'org-preset-small').click()
        tid(s, 'org-preset-yes').click()
        expect(codex).to_have_value('')
        tid(s, 'org-discard').click()
        tid(s, 'org-position-pos.staff').click()
        tid(s, 'org-position-name').fill('组员')
        tid(s, 'org-save').click()
        expect(tid(s, 'org-save-bar')).to_contain_text('已标出')
        scope = tid(s, 'org-grant-writeScope')
        expect(tid(s, 'org-position-pos.gm')).to_have_attribute('aria-current', 'true')
        expect(scope).to_have_attribute('aria-invalid', 'true')
        expect(tid(s, 'org-position-pos.staff')).to_contain_text('组员')
        scope.scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'settings-org-refused-{theme}-1440'))
        scope.fill('src/ui/')
        expect(scope).not_to_have_attribute('aria-invalid', 'true')
        tid(s, 'org-discard').click()
        close_org(s)
    run_scene(s, 'settings-org-refused', body)


def scene_roster(s):
    def open_():
        open_view(s, 'list')
        expect(tid(s, 'office-directory-view')).to_be_visible()
        expect(tid(s, 'directory-roster-filter-all')).to_have_attribute('aria-selected', 'true')

    run_scene(s, 'roster-tabs', lambda scene: panel_matrix(s, scene, 'roster-tabs', open_, lambda: close_stage(s)))


def scene_floating(s):
    def open_():
        open_view(s, 'list')
        tid(s, 'stage-detach-float-btn').click()
        expect(tid(s, 'floating-workspace-window')).to_be_visible()
        expect(tid(s, 'float-tab-list')).to_have_attribute('aria-selected', 'true')
        tid(s, 'float-tab-list').focus()

    run_scene(s, 'floating-view-switch', lambda scene: panel_matrix(s, scene, 'floating-view-switch', open_, lambda: close_stage(s)))


def open_3d(s):
    open_view(s, '3d')
    wait_3d(s)
    expect(tid(s, 'office3d-shop-btn')).to_be_visible()


def layout_revision(s):
    """What the layout is at now: a change made by hand has to say so (400 without it, 409 when it has moved on)."""
    return s.world.call('GET', '/api/world')['layout']['revision']


def shop_item(s, item_id, name):
    """An item of the open tab. A long list only draws what is in view (SW-G), so it is looked up by its name first."""
    tid(s, 'shop-search').fill(name)
    return s.page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')


def scene_shop(s):
    def open_():
        tid(s, 'office3d-shop-btn').click()
        expect(tid(s, 'shop-panel')).to_be_visible()
        expect(tid(s, 'shop-item').first).to_be_visible()

    def close():
        s.page.get_by_role('button', name='关闭商店').click()
        expect(tid(s, 'shop-panel')).to_have_count(0)

    def body(scene):
        open_3d(s)
        panel_matrix(s, scene, 'shop', open_, close)
        # Buy a small plant with the treasury (the fake world's purchase route): the confirmation, then the result.
        open_()
        # The built-in catalog has gear, facilities and pets: their tabs show (blocks SW-A and SW-B).
        for kind in ('gear', 'facility', 'pet'):
            expect(tid(s, 'shop-tab-' + kind)).to_be_visible()
        tid(s, 'shop-tab-facility').click()
        expect(tid(s, 'shop-item')).to_have_count(10)
        each_theme(s, lambda theme: s.shot(scene, f'shop-facility-{theme}-1440'))
        # The office draws all six expansions: none may be called unfinished or show the missing picture.
        tid(s, 'shop-tab-room').click()
        expect(tid(s, 'shop-item')).to_have_count(6)
        expect(tid(s, 'shop-panel')).not_to_contain_text('制作中')
        expect(tid(s, 'shop-panel').locator('.o3d-shop-art--placeholder')).to_have_count(0)
        each_theme(s, lambda theme: s.shot(scene, f'shop-rooms-{theme}-1440'))
        tid(s, 'shop-tab-furniture').click()
        item = shop_item(s, 'furniture.plant-small', '小盆栽')
        item.get_by_test_id('shop-buy').click()
        expect(item.get_by_test_id('shop-confirm')).to_be_visible()
        each_theme(s, lambda theme: s.shot(scene, f'shop-confirm-{theme}-1440'))
        item.get_by_test_id('shop-confirm-buy').click()
        expect(item.get_by_test_id('shop-result')).to_be_visible()
        s.pump()
        each_theme(s, lambda theme: s.shot(scene, f'shop-result-{theme}-1440'))
        close()
        assert any(w.startswith('POST /api/world/purchases') for w in s.writes), s.writes
    run_scene(s, 'shop', body, allow=[('POST', '/api/world/purchases')])


def scene_shop_tabs(s):
    """U14: the 个人装备, 设施 and 宠物 tabs show; milestone
    rewards say 里程碑奖励 instead of 买; a hand-held mug and a chair, once bought, go on with 「现在换上」 and come off
    again in 换装 (U0: the equipment routes take all nine slots)."""
    def body(scene):
        open_3d(s)
        tid(s, 'office3d-shop-btn').click()
        panel = tid(s, 'shop-panel')
        expect(panel).to_be_visible()
        expect(panel.get_by_role('tab')).to_have_count(8)
        for kind in ('gear', 'facility', 'pet'):
            expect(tid(s, 'shop-tab-' + kind)).to_be_visible()
        # Keyboard: End goes to the last shown tab (宠物), Home back to 人物.
        tid(s, 'shop-tab-apparel').click()
        tid(s, 'shop-tab-apparel').press('End')
        expect(tid(s, 'shop-tab-pet')).to_be_focused()
        expect(tid(s, 'shop-tab-pet')).to_have_attribute('aria-selected', 'true')
        each_theme(s, lambda theme: s.shot(scene, f'shop-tabs-pet-{theme}-1440'))
        tid(s, 'shop-tab-pet').press('Home')
        expect(tid(s, 'shop-tab-character')).to_be_focused()
        # A milestone reward: labelled, no 买.
        tid(s, 'shop-tab-furniture').click()
        tid(s, 'shop-group-decor').click()
        sign = shop_item(s, 'furniture.golden-sign', '金色招牌')
        expect(sign).to_have_attribute('data-status', 'reward')
        expect(sign.get_by_test_id('shop-reward')).to_have_text('里程碑奖励')
        expect(sign.get_by_test_id('shop-item-state')).to_contain_text('公司累计交付 500 次时送（里程碑「金字招牌」）；还差')
        expect(sign.get_by_test_id('shop-buy')).to_have_count(0)
        sign.scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'shop-tabs-reward-{theme}-1440'))
        # The hand-held mug: bought from the member's wallet and put on at once.
        def buy_and_use(row, done):
            expect(row.get_by_test_id('shop-item-equip-soon')).to_have_count(0)
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            expect(row.get_by_test_id('shop-result')).to_be_visible()
            s.pump()
            row.get_by_test_id('shop-equip-now').click()
            expect(row.get_by_test_id('shop-result')).to_contain_text(done)
            s.pump()
            row.scroll_into_view_if_needed()
        tid(s, 'shop-search').fill('')  # what is searched for stays from tab to tab
        tid(s, 'shop-tab-apparel').click()
        tid(s, 'shop-group-hand').click()
        mug = s.page.locator('[data-testid=shop-item][data-item-id="apparel.hand.mug-coffee"]')
        buy_and_use(mug, '已经穿上了')
        expect(mug.get_by_test_id('shop-item-state')).to_have_text('已拥有 · 正穿着')
        each_theme(s, lambda theme: s.shot(scene, f'shop-tabs-hand-on-{theme}-1440'))
        mug.get_by_test_id('shop-result-ok').click()
        # 个人装备 is paid from a member's wallet: 「给谁买」 and the wallet line show there.
        tid(s, 'shop-tab-gear').click()
        expect(tid(s, 'shop-member-select')).to_be_visible()
        expect(tid(s, 'shop-balance')).to_contain_text('的钱包')
        s.shot(scene, 'shop-tabs-gear-light-1440')
        chair = s.page.locator('[data-testid=shop-item][data-item-id="gear.chair.ergonomic"]')
        buy_and_use(chair, '已经用上了')
        expect(chair.get_by_test_id('shop-item-state')).to_have_text('已拥有 · 正在用')
        member = tid(s, 'shop-member-select').input_value()
        s.page.get_by_role('button', name='关闭商店').click()
        expect(panel).to_have_count(0)
        # 换装 lists every place the catalog sells something for, and takes the chair off again.
        tid(s, 'office3d-wardrobe-btn').click()
        tid(s, 'wardrobe-member-select').select_option(member)
        for slot in ('hand', 'chair'):
            tid(s, 'wardrobe-tab-' + slot).click()
            expect(tid(s, 'wardrobe-slot-' + slot).get_by_test_id('wardrobe-owned')).to_have_attribute('aria-pressed', 'true')
        tid(s, 'wardrobe-tab-monitor').click()
        expect(tid(s, 'wardrobe-slot-monitor').get_by_test_id('wardrobe-owned')).to_have_count(0)
        tid(s, 'wardrobe-tab-chair').click()
        each_theme(s, lambda theme: s.shot(scene, f'wardrobe-hand-chair-{theme}-1440'))
        tid(s, 'wardrobe-slot-chair').get_by_test_id('wardrobe-owned').click()
        expect(tid(s, 'wardrobe-slot-chair').get_by_test_id('wardrobe-owned')).to_have_attribute('aria-pressed', 'false')
        s.pump()
        s.page.get_by_role('button', name='关闭换装').click()
        equipment = f'/api/world/members/{member}/equipment/'
        assert s.writes == ['POST /api/world/purchases', f'PUT {equipment}hand', 'POST /api/world/purchases', f'PUT {equipment}chair', f'DELETE {equipment}chair'], s.writes
    run_scene(s, 'shop-tabs', body, allow=[('POST', '/api/world/purchases'), ('PUT', '/api/world/members/'), ('DELETE', '/api/world/members/')])


def scene_shop_try(s):
    """U3b: looking before buying. Decor and clothes show in the office at once and are stored nowhere; a brick wall is
    bought, put up from the shop, still there after a reload, and taken down by another page; a hat is tried on by a member."""
    def decor():
        return s.world.call('GET', '/api/world')['layout']['decor']

    def open_shop(tab):
        tid(s, 'office3d-shop-btn').click()
        expect(tid(s, 'shop-panel')).to_be_visible()
        tid(s, 'shop-tab-' + tab).click()

    def row(item_id):
        r = shop_item(s, item_id, {'decor.wall.brick': '红砖墙'}[item_id])
        r.scroll_into_view_if_needed()
        return r

    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-try', 'salaries': [
            {'taskId': f'try-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-try'}
            for n in range(120)]})
        s.pump()
        open_3d(s)
        open_shop('decor')
        wall = row('decor.wall.brick')
        wall.get_by_test_id('shop-try').click()
        expect(wall.get_by_test_id('shop-trying')).to_contain_text('只是看看')
        s.page.wait_for_timeout(600)
        each_theme(s, lambda theme: s.shot(scene, f'shop-try-decor-{theme}-1440'))
        assert decor() == {} and not s.writes, (decor(), s.writes)
        wall.get_by_test_id('shop-buy').click()
        wall.get_by_test_id('shop-confirm-buy').click()
        expect(wall.get_by_test_id('shop-result')).to_be_visible()
        s.pump()
        wall.get_by_test_id('shop-equip-now').click()
        expect(wall.get_by_test_id('shop-result')).to_contain_text('已经换上了')
        expect(wall.get_by_test_id('shop-item-state')).to_have_text('已拥有 · 正在用')
        assert decor()['wall']['itemId'] == 'decor.wall.brick', decor()
        s.pump()
        each_theme(s, lambda theme: s.shot(scene, f'shop-decor-in-use-{theme}-1440'))
        # Clothes: the view moves in on the member who tries them on.
        tid(s, 'shop-tab-apparel').click()
        tid(s, 'shop-member-select').select_option('claude')
        tid(s, 'shop-search').fill('')
        tid(s, 'shop-group-head').click()
        hat = s.page.locator('[data-testid=shop-item][data-item-id^="apparel.head."]:has([data-testid=shop-try])').first
        hat.scroll_into_view_if_needed()
        hat.get_by_test_id('shop-try').click()
        expect(hat.get_by_test_id('shop-trying')).to_contain_text('试穿')
        s.page.wait_for_timeout(1500)
        each_theme(s, lambda theme: s.shot(scene, f'shop-try-hat-{theme}-1440'))
        hat.get_by_test_id('shop-try').click()
        expect(hat.get_by_test_id('shop-trying')).to_have_count(0)
        s.page.get_by_role('button', name='关闭商店').click()
        # The wall is the kernel's: a reload brings it back, another page takes it down here too.
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        open_3d(s)
        tid(s, 'office3d-arrange-btn').click()
        tid(s, 'office3d-arrange').get_by_role('tab', name='装修').click()
        brick = tid(s, 'office3d-decor-wall').locator('[data-decor-item="decor.wall.brick"]')
        expect(brick).to_have_attribute('aria-pressed', 'true')
        s.shot(scene, 'decor-after-reload-light-1440')
        s.world.call('DELETE', f'/api/world/layout/decor/wall?revision={layout_revision(s)}')
        s.pump()
        expect(brick).to_have_attribute('aria-pressed', 'false')
        s.shot(scene, 'decor-taken-down-elsewhere-light-1440')
    run_scene(s, 'shop-try', body, allow=[('POST', '/api/world/purchases'), ('PUT', '/api/world/layout/')])


def scene_shop_find(s):
    """SW-G: finding things among 176 items. Search, filters and order; 往季 greyed with the month it comes back; the shop
    spread out to 720; the sets with their progress and 整套试穿; buying by keyboard alone; and only what is in view drawn."""
    page = s.page

    def ids():
        return page.eval_on_selector_all('[data-testid=shop-item]', 'els => els.map(e => e.dataset.itemId)')

    def focused(attr):
        return page.evaluate('a => document.activeElement.getAttribute(a)', attr)

    def scroll_through(scene, least):
        """Down the whole list and back: every item is drawn at some point, never more than a part of them at once."""
        total = int(tid(s, 'shop-list').get_attribute('data-count'))
        assert total >= least, total
        seen, most = set(), 0
        for _ in range(200):
            now = ids()
            seen.update(now); most = max(most, len(now))
            if page.evaluate("() => { const p = document.querySelector('[data-testid=shop-panel]'); const was = p.scrollTop; p.scrollTop += 400; return p.scrollTop === was; }"):
                break
            page.wait_for_timeout(40)
        assert len(seen) == total, (len(seen), total)
        assert most < total * 0.75, ('the whole list is drawn at once', most, total)
        page.evaluate("() => { document.querySelector('[data-testid=shop-panel]').scrollTop = 0; }")
        scene.setdefault('drawn', []).append([most, total])

    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-find', 'salaries': [
            {'taskId': f'find-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-find'}
            for n in range(20)]})
        s.pump()
        open_3d(s)
        tid(s, 'office3d-shop-btn').click()
        panel = tid(s, 'shop-panel')
        expect(panel).to_be_visible()
        tid(s, 'shop-tab-apparel').click()
        tid(s, 'shop-member-select').select_option('claude')
        page.wait_for_timeout(200)
        scroll_through(scene, COUNTS['longList'])
        # Search: 「/」 goes to the field; name, kind or description; what other tabs have; nothing found.
        tid(s, 'shop-tab-apparel').press('/')
        expect(tid(s, 'shop-search')).to_be_focused()
        page.keyboard.type('棒球帽')
        expect(tid(s, 'shop-found')).to_have_text(f"找到 {len(COUNTS['searchCaps'])} 件")
        assert set(ids()) == set(COUNTS['searchCaps']), ids()
        tid(s, 'shop-search').fill('咖啡')
        expect(tid(s, 'shop-elsewhere-furniture')).to_be_visible()
        each_theme(s, lambda theme: s.shot(scene, f'shop-search-{theme}-1440'))
        tid(s, 'shop-elsewhere-furniture').click()
        expect(tid(s, 'shop-tab-furniture')).to_have_attribute('aria-selected', 'true')
        expect(page.locator('[data-item-id="furniture.coffee-machine"]')).to_be_visible()
        tid(s, 'shop-search').fill('没有这种东西')
        expect(tid(s, 'shop-empty')).to_have_text('没有符合条件的商品。')
        tid(s, 'shop-clear').click()
        expect(tid(s, 'shop-search')).to_be_focused()
        # Filters and order.
        tid(s, 'shop-filters-toggle').click()
        tid(s, 'shop-filter-affordable').click()
        tid(s, 'shop-sort').select_option('price-down')
        expect(tid(s, 'shop-found')).to_contain_text('找到')
        states = page.eval_on_selector_all('[data-testid=shop-item]', 'els => els.map(e => e.dataset.status)')
        assert states and set(states) == {'buyable'}, states
        page.wait_for_timeout(200)
        each_theme(s, lambda theme: s.shot(scene, f'shop-filters-{theme}-1440'))
        tid(s, 'shop-clear').click()
        tid(s, 'shop-sort').select_option('default')
        # 往季: named under the list, listed greyed with the month it comes back, not for sale.
        tid(s, 'shop-tab-apparel').click()
        tid(s, 'shop-group-head').click()
        expect(tid(s, 'shop-past-more')).to_contain_text('往季还有 2 件')
        tid(s, 'shop-past-more').click()
        assert set(ids()) == {'apparel.head.pumpkin-hat-orange', 'apparel.head.flower-crown-spring'}, ids()
        past = page.locator('[data-testid=shop-item][data-item-id="apparel.head.pumpkin-hat-orange"]')
        expect(past).to_have_attribute('data-status', 'outOfSeason')
        expect(past.get_by_test_id('shop-buy')).to_be_disabled()
        assert re.fullmatch(r'\d+ 月再来', past.get_by_test_id('shop-buy').inner_text()), past.inner_text()
        each_theme(s, lambda theme: s.shot(scene, f'shop-past-{theme}-1440'))
        tid(s, 'shop-clear').click()
        tid(s, 'shop-filters-toggle').click()
        # Spread out: three tiles a line, the filters beside them; the room stays in view and moves aside.
        tid(s, 'shop-group-all').click()
        tid(s, 'shop-widen').click()
        expect(tid(s, 'shop-list')).to_have_attribute('data-cols', '3')
        assert panel.bounding_box()['width'] == 720, panel.bounding_box()
        expect(tid(s, 'shop-filters')).to_be_visible()
        page.wait_for_timeout(1200)
        scroll_through(scene, COUNTS['longList'])
        page.wait_for_timeout(200)
        each_theme(s, lambda theme: s.shot(scene, f'shop-wide-{theme}-1440'))
        # A whole purchase by keyboard, from the search on.
        page.keyboard.press('/')
        page.keyboard.type('耳机')
        page.keyboard.press('ArrowDown')
        assert focused('data-item-id') == 'apparel.head.headphones-white', focused('data-item-id')
        page.keyboard.press('ArrowRight')
        assert focused('data-item-id') == 'apparel.head.headphones-black', focused('data-item-id')
        page.keyboard.press('ArrowLeft')
        assert focused('data-item-id') == 'apparel.head.headphones-white', focused('data-item-id')
        spoken = focused('aria-label')
        assert '白色耳机' in spoken and '头饰' in spoken and '300 金币' in spoken and '可以买' in spoken, spoken
        page.keyboard.press('Enter')
        expect(tid(s, 'shop-confirm')).to_contain_text('以实际结算为准')
        expect(tid(s, 'shop-confirm-cancel')).to_be_focused()  # never by itself on a button that spends
        each_theme(s, lambda theme: s.shot(scene, f'shop-wide-confirm-{theme}-1440'))
        page.keyboard.press('Tab')
        expect(tid(s, 'shop-confirm-buy')).to_be_focused()
        page.keyboard.press('Enter')
        expect(tid(s, 'shop-result')).to_be_visible()
        s.pump()
        expect(tid(s, 'shop-result-ok')).to_be_focused()
        page.keyboard.press('Tab')
        expect(tid(s, 'shop-equip-now')).to_be_focused()
        page.keyboard.press('Enter')
        expect(tid(s, 'shop-result')).to_contain_text('已经穿上了')
        s.pump()
        expect(tid(s, 'shop-result-ok')).to_be_focused()
        page.keyboard.press('Enter')
        expect(tid(s, 'shop-result')).to_have_count(0)
        assert focused('data-item-id') == 'apparel.head.headphones-white', focused('data-item-id')
        assert focused('aria-label').endswith('已拥有 · 正穿着'), focused('aria-label')
        # Tab stays inside the panel, whatever is drawn below.
        for _ in range(40):
            page.keyboard.press('Tab')
            assert page.evaluate("() => !!document.activeElement.closest('[data-testid=shop-panel]')"), 'Tab left the shop'
        # The sets: progress, one open, the whole of it tried on and nothing stored.
        tid(s, 'shop-search').fill('')
        tid(s, 'shop-view-sets').click()
        expect(tid(s, 'shop-set')).to_have_count(5)
        each_theme(s, lambda theme: s.shot(scene, f'shop-sets-{theme}-1440'))
        coder = page.locator('[data-set-id=coder]')
        expect(coder.get_by_test_id('shop-set-progress')).to_have_text('已有 0 / 5 件')
        coder.get_by_test_id('shop-set-open').click()
        expect(coder.get_by_test_id('shop-item')).to_have_count(5)
        writes = len(s.writes)
        coder.get_by_test_id('shop-set-try').click()
        expect(tid(s, 'shop-set-trying')).to_contain_text('试穿整套：只是看看，不会保存')
        page.wait_for_timeout(2500)
        each_theme(s, lambda theme: s.shot(scene, f'shop-set-try-{theme}-1440'))
        assert len(s.writes) == writes, s.writes
        duck = coder.locator('[data-testid=shop-item][data-item-id="apparel.desk.duck-yellow"]')
        duck.get_by_test_id('shop-buy').click()
        coder.get_by_test_id('shop-confirm-buy').click()
        expect(coder.get_by_test_id('shop-result')).to_be_visible()
        s.pump()
        expect(coder.get_by_test_id('shop-set-progress')).to_have_text('已有 1 / 5 件')
        coder.get_by_test_id('shop-result-ok').click()
        tid(s, 'shop-set-try').click()
        # The narrowest window: beside the chat there is room for one column only; with the whole window, for the wide shop.
        s.size(1024, 768)
        tid(s, 'shop-view-tabs').click()
        page.wait_for_timeout(400)
        each_theme(s, lambda theme: s.shot(scene, f'shop-find-dock-{theme}-1024'))
        page.get_by_role('button', name='关闭商店').click()
        tid(s, 'view-tab-3d').click()  # docked -> floating window
        tid(s, 'float-maximize-btn').click()
        wait_3d(s, 800)
        tid(s, 'office3d-shop-btn').click()
        tid(s, 'shop-tab-furniture').click()
        expect(tid(s, 'shop-list')).to_have_attribute('data-cols', '3')
        page.wait_for_timeout(600)
        each_theme(s, lambda theme: s.shot(scene, f'shop-wide-{theme}-1024'))
        tid(s, 'shop-widen').click()
        expect(tid(s, 'shop-list')).to_have_attribute('data-cols', '1')
        page.get_by_role('button', name='关闭商店').click()
        s.size(1440, 900)
    run_scene(s, 'shop-find', body, allow=[('POST', '/api/world/purchases'), ('PUT', '/api/world/members/')])


def scene_wardrobe(s):
    def open_():
        tid(s, 'office3d-wardrobe-btn').click()
        expect(tid(s, 'wardrobe-panel')).to_be_visible()
        expect(tid(s, 'wardrobe-member-select')).to_be_visible()

    def close():
        s.page.get_by_role('button', name='关闭换装').click()
        expect(tid(s, 'wardrobe-panel')).to_have_count(0)

    def body(scene):
        open_3d(s)
        panel_matrix(s, scene, 'wardrobe', open_, close)
    run_scene(s, 'wardrobe', body)


def scene_wardrobe_grid(s):
    """U15 and SW-C: the tabs and the grid by keyboard, search and filter, a whole outfit tried on and put on piece by
    piece, a new character and a wheelchair; Esc gives the focus back to the button that opened it."""
    def body(scene):
        open_3d(s)
        for i in range(12):
            s.world.call('POST', '/__fixture/pay', {'runId': f'run-wardrobe-{i}', 'salaries': [
                {'taskId': f'w{i}-{j}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理衣柜', 'sessionId': 'session-history'} for j in range(4)]})
        catalog = s.world.call('GET', '/api/world/catalog')
        pieces = [x['id'] for x in catalog['items'] if 'seaside' in x.get('sets', [])]
        for i, item in enumerate(pieces[:-1] + ['apparel.top.hoodie-blue', 'apparel.top.dot-pink']):
            s.world.call('POST', '/api/world/purchases', {'itemId': item, 'payer': {'kind': 'member', 'agentId': 'claude'}, 'requestId': f'wardrobe-buy-{i:04d}'})
        s.pump()
        opener = tid(s, 'office3d-wardrobe-btn')
        opener.click()
        panel = tid(s, 'wardrobe-panel')
        expect(tid(s, 'wardrobe-member-select')).to_be_focused()
        tid(s, 'wardrobe-member-select').select_option('claude')
        tid(s, 'wardrobe-tab-top').click()
        # The arrow keys: along the tabs, into the grid, across it. One tab stop each.
        s.page.keyboard.press('ArrowDown')
        expect(tid(s, 'wardrobe-tab-bottom')).to_have_attribute('aria-selected', 'true')
        s.page.keyboard.press('ArrowUp')
        s.page.keyboard.press('Tab')
        expect(tid(s, 'wardrobe-default')).to_be_focused()
        s.page.keyboard.press('ArrowRight')
        expect(tid(s, 'wardrobe-owned').first).to_be_focused()
        # The grid is the last stop here: Tab goes round to the top of the panel, Shift+Tab back into the grid.
        while s.page.evaluate("document.activeElement.getAttribute('aria-label') !== '关闭换装'"):
            assert s.page.evaluate("!!document.activeElement.closest('[data-testid=wardrobe-panel]')"), 'Tab left the panel'
            s.page.keyboard.press('Tab')
        for _ in range(3):
            s.page.keyboard.press('Shift+Tab')
            if s.page.evaluate("document.activeElement.dataset.testid === 'wardrobe-owned'"):
                break
        expect(tid(s, 'wardrobe-owned').first).to_be_focused()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'wardrobe-message')).to_contain_text('穿上了')
        s.pump()
        s.page.wait_for_timeout(700)
        banner_last_line(s, scene)
        each_theme(s, lambda theme: s.shot(scene, f'wardrobe-top-{theme}-1440'))
        s.size(1024, 700)
        s.shot(scene, 'wardrobe-top-light-1024')
        s.size(1440, 900)
        tid(s, 'wardrobe-search').fill('条纹')
        expect(tid(s, 'wardrobe-count')).to_contain_text('找到')
        s.shot(scene, 'wardrobe-search-light-1440')
        tid(s, 'wardrobe-filter-owned').click()
        expect(panel.get_by_test_id('wardrobe-try')).to_have_count(0)
        tid(s, 'wardrobe-filter-all').click()
        tid(s, 'wardrobe-tab-sets').click()
        outfit = s.page.locator('[data-testid=wardrobe-set][data-set-id=seaside]')
        outfit.scroll_into_view_if_needed()
        outfit.get_by_test_id('wardrobe-set-try').click()
        expect(tid(s, 'wardrobe-trying')).to_contain_text('1 件还没买')
        s.page.wait_for_timeout(700)
        each_theme(s, lambda theme: s.shot(scene, f'wardrobe-set-trying-{theme}-1440'))
        # Esc while the second piece is on its way: nothing of the outfit stays, and that is said outside the panel.
        worn = lambda: next(m for m in s.world.call('GET', '/api/world')['members'] if m['agentId'] == 'claude')['equipment']
        before, held = worn(), []
        hold = lambda route: held.append(route) if route.request.method == 'PUT' and len(held) == 0 and worn() != before else route.fallback()
        s.page.route('**/api/world/members/**', hold)
        outfit.get_by_test_id('wardrobe-set-wear').click()
        for _ in range(100):
            if held:
                break
            s.page.wait_for_timeout(50)
        assert held and worn() != before, 'one piece is on, the next is on its way'
        s.page.keyboard.press('Escape')
        expect(panel).to_have_count(0)
        held[0].fallback()
        expect(tid(s, 'office3d-outfit-notice')).to_contain_text('已换回原来的样子')
        s.page.unroute('**/api/world/members/**', hold)
        assert worn() == before, (before, worn())
        s.pump()
        s.page.wait_for_timeout(700)
        s.shot(scene, 'wardrobe-set-called-off-light-1440')
        opener.click()
        tid(s, 'wardrobe-member-select').select_option('claude')
        tid(s, 'wardrobe-tab-sets').click()
        outfit.scroll_into_view_if_needed()
        outfit.get_by_test_id('wardrobe-set-wear').click()
        expect(tid(s, 'wardrobe-message')).to_contain_text('买了才能穿')
        s.pump()
        s.page.wait_for_timeout(700)
        s.shot(scene, 'wardrobe-set-worn-light-1440')
        tid(s, 'wardrobe-tab-character').click()
        tid(s, 'wardrobe-character-character.female-e').click()
        expect(tid(s, 'wardrobe-message')).to_contain_text('换成了')
        s.page.wait_for_timeout(700)
        each_theme(s, lambda theme: s.shot(scene, f'wardrobe-character-{theme}-1440'))
        tid(s, 'wardrobe-tab-aid').click()
        tid(s, 'wardrobe-aid-wheelchair-coral').click()
        expect(tid(s, 'wardrobe-message')).to_contain_text('用上了')
        s.page.wait_for_timeout(700)
        each_theme(s, lambda theme: s.shot(scene, f'wardrobe-aid-{theme}-1440'))
        s.page.keyboard.press('Escape')
        expect(panel).to_have_count(0)
        expect(opener).to_be_focused()
        assert not [w for w in s.writes if w.startswith('POST')], s.writes  # nothing is ever bought from here
    run_scene(s, 'wardrobe-grid', body, allow=[('PUT', '/api/world/members/'), ('PATCH', '/api/world/members/'), ('DELETE', '/api/world/members/')])


def scene_arrange(s):
    """布置办公室 with the plant bought in the shop scene: put it in the room, then move the grid cursor by keyboard."""
    def body(scene):
        open_3d(s)
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            tid(s, 'office3d-arrange-btn').click()
            panel = tid(s, 'office3d-arrange')
            expect(panel).to_be_visible()
            expect(tid(s, 'office3d-arrange-grid')).to_be_visible()
            piece = tid(s, 'office3d-arrange-piece').first
            expect(piece).to_be_visible()
            put = piece.get_by_role('button', name='摆上')
            if put.count():
                put.click()
            elif piece.get_by_role('button').first.get_attribute('aria-pressed') != 'true':
                piece.get_by_role('button').first.click()  # already in the room: select it
            grid = tid(s, 'office3d-arrange-map')
            expect(grid).to_be_visible()
            grid.focus()
            before = (grid.get_attribute('data-cursor-col'), grid.get_attribute('data-cursor-row'))
            for key in ('ArrowRight', 'ArrowRight', 'ArrowDown'):
                s.page.keyboard.press(key)
            s.page.wait_for_timeout(200)
            after = (grid.get_attribute('data-cursor-col'), grid.get_attribute('data-cursor-row'))
            assert after != before, ('the grid cursor did not move', before, after)
            expect(grid).to_be_focused()
            each_theme(s, lambda theme: s.shot(scene, f'arrange-cursor-{theme}-{width}'))
            s.page.get_by_role('button', name='关闭布置').click()
            expect(panel).to_have_count(0)
        s.size(1440, 900)
    run_scene(s, 'arrange-panel', body, allow=[('PUT', '/api/world/layout/')])


def scene_furniture(s):
    """WU4: every catalog furniture item bought with the treasury and put in the room with 「摆上」, and what the milestones
    gave; none waits in the store room for a model. All six rooms are bought first: that much needs the whole office.
    A piece of a time of the year is bought on the first day of its season, whatever the date of this run, so none is left out."""
    def body(scene):
        catalog = s.world.call('GET', '/api/world/catalog')['items']
        pieces = [i['id'] for i in catalog if i['category'] == 'furniture']
        assert pieces, 'the catalog has furniture'
        rewards = [i['id'] for i in catalog if i.get('reward')]
        items = [i for i in pieces if i not in rewards]
        season = {i['id']: i['availability']['from'] for i in catalog if i.get('availability')}
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-furniture', 'salaries': [
            {'taskId': f'furniture-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-furniture'}
            for n in range(1000)]})
        # The scenes before this one share the world: the milestone banner's has bought the first room already.
        owned = {o['itemId'] for o in s.world.call('GET', '/api/world')['inventory']}
        rooms = [r for r in ('room.open-plan', 'room.lounge', 'room.meeting-room', 'room.rooftop', 'room.lobby', 'room.executive') if r not in owned]
        assert {r for r in rewards if r.startswith('furniture.')} <= owned, 'a thousand deliveries brought the milestones\' gifts'
        for n, item_id in enumerate(rooms + items):
            if item_id in season:
                s.world.call('POST', '/__fixture/today', {'day': season[item_id]})
            s.world.call('POST', '/api/world/purchases', {'itemId': item_id, 'payer': {'kind': 'treasury'}, 'requestId': f'furniture-buy-{n:03d}'})
        s.world.call('POST', '/__fixture/today', {'day': SHOP_DAY})
        have = {o['itemId'] for o in s.world.call('GET', '/api/world')['inventory']}
        assert set(pieces) <= have, ('not in the store room', set(pieces) - have)
        note(f'furniture: {len(pieces)} pieces, {sum(i in season for i in items)} of them bought in their season, 0 left out')
        s.pump()
        open_3d(s)
        tid(s, 'office3d-arrange-btn').click()
        panel = tid(s, 'office3d-arrange')
        expect(panel).to_be_visible()
        expect(panel.get_by_text('还没有模型，先放在仓库')).to_have_count(0)
        listed = panel.get_by_test_id('office3d-arrange-piece').count()
        assert listed >= len(pieces), (listed, len(pieces))
        put = panel.get_by_role('button', name='摆上')
        for left in range(put.count() - 1, -1, -1):
            put.first.click()
            expect(put).to_have_count(left)
        expect(panel.get_by_role('button', name='摆上')).to_have_count(0)
        s.page.get_by_role('button', name='关闭布置').click()
        expect(panel).to_have_count(0)
        s.page.wait_for_timeout(1500)
        each_theme(s, lambda theme: s.shot(scene, f'office3d-furniture-{theme}-1440'))
        for key, zone in (('4', 'lounge'), ('1', 'desks')):
            wings_key_shot(s, scene, key, zone, f'office3d-furniture-{zone}-light-1440')
        close_stage(s)
    run_scene(s, 'office3d-furniture', body, allow=[('PUT', '/api/world/layout/')])


def scene_layout(s):
    """U5: furniture arranged with an older version (in the 3D settings) moves into the kernel's layout when the 3D view
    opens; then put out, move, turn and put away, change the decor, an office rearranged by another page (409), and an
    expansion that leaves a piece without a place: it goes back to the store room and the view says so. Two facilities
    after that press the same piece off its place twice: put away and told both times."""
    diy = 'api/office3d/diy-config'
    auth = {'Authorization': 'Bearer ' + (Path(s.kernel.tmp) / 'fixture-session').read_text()}

    def layout():
        return s.world.call('GET', '/api/world')['layout']

    def until(check, what):
        for _ in range(60):
            if check():
                return
            s.page.wait_for_timeout(100)
        raise AssertionError('not in time: ' + what)

    def old_items():
        items = s.page.request.get(s.kernel.url + diy, headers=auth).json()['config']['items']
        return [i for i in items if i['id'].startswith('af-office:grid:')]

    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-layout', 'salaries': [
            {'taskId': f'layout-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-layout'}
            for n in range(300)]})
        bought = []

        def buy(item_id):
            bought.append(item_id)
            return s.world.call('POST', '/api/world/purchases', {
                'itemId': item_id, 'payer': {'kind': 'treasury'}, 'requestId': f'layout-buy-{len(bought):03d}'})['owned']['id']
        plant, bear, chair, lamp = (buy('furniture.' + n) for n in ('plant-small', 'teddy-bear', 'lounge-chair', 'floor-lamp'))
        for n in ('books', 'trashcan', 'side-table'):
            buy('furniture.' + n)
        for n in ('floor.wood', 'floor.tile', 'wall.mint', 'light.warm'):
            buy('decor.' + n)
        # What an older version stored: cell (col, row) at 0.4 + n * 0.4, the turn in degrees.
        def old(owned_id, name, col, row, deg):
            return dict(id='af-office:grid:' + owned_id, name=name, shape='glb', glbUrl='/models/furniture/pottedPlant.glb', x=0.4 + col * 0.4, y=0,
                        z=0.4 + row * 0.4, sx=1, sy=1, sz=1, rotationY=deg, color='#ffffff', material='matte', animation='none', visible=True)
        answer = s.page.request.put(s.kernel.url + diy, headers=auth, data={'lightingMode': 'auto', 'items': [
            old(plant, '小绿植', 8, 14, 0), old(bear, '小熊', 10, 14, 90)]})
        assert answer.ok, (answer.status, answer.text())
        assert len(old_items()) == 2, old_items()
        s.pump()
        open_3d(s)
        until(lambda: not old_items(), 'the old entries go away')
        assert [(p['ownedId'], p['col'], p['row'], p['rotation']) for p in layout()['placements']] == [(plant, 8, 14, 0), (bear, 10, 14, 90)], layout()
        s.pump()

        tid(s, 'office3d-arrange-btn').click()
        panel = tid(s, 'office3d-arrange')
        expect(panel).to_be_visible()
        expect(panel.get_by_text('摆着的 2 件')).to_be_visible()
        # Five of the seven bought, and the plaque the company was given for its 50th delivery.
        expect(panel.get_by_text('在仓库 6 件')).to_be_visible()
        expect(panel.get_by_text('开业纪念牌', exact=True)).to_have_count(1)
        row = lambda owned_id: panel.locator(f'[data-owned-id="{owned_id}"]')
        # Find it, put it out, move it, turn it.
        tid(s, 'office3d-arrange-search').fill('没有这件')
        expect(panel.get_by_text('没有找到这样的家具')).to_be_visible()
        tid(s, 'office3d-arrange-search').fill('灯')
        expect(panel.get_by_test_id('office3d-arrange-piece')).to_have_count(1)
        row(lamp).get_by_role('button', name='摆上').click()
        until(lambda: any(p['ownedId'] == lamp for p in layout()['placements']), 'the lamp stands')
        at = lambda owned_id: next(p for p in layout()['placements'] if p['ownedId'] == owned_id)
        col = at(lamp)['col']
        row(lamp).get_by_role('button', name='往右挪一格').click()
        until(lambda: at(lamp)['col'] == col + 1, 'the lamp moved')
        row(lamp).get_by_role('button', name='转 90 度').click()
        until(lambda: at(lamp)['rotation'] == 90, 'the lamp turned')
        tid(s, 'office3d-arrange-search').fill('')
        s.pump()
        panel.evaluate('e => { e.scrollTop = 0; }')
        each_theme(s, lambda theme: s.shot(scene, f'arrange-layout-{theme}-1440'))
        row(lamp).get_by_role('button', name='收回仓库').click()
        until(lambda: all(p['ownedId'] != lamp for p in layout()['placements']), 'the lamp is away')
        expect(panel.get_by_text('在仓库 6 件')).to_be_visible()

        # The decor page.
        panel.get_by_role('tab', name='装修').click()
        expect(panel.get_by_text('仓库里有 4 件装修，可以换上。')).to_be_visible()
        floor = tid(s, 'office3d-decor-floor')
        tile = floor.locator('[data-decor-item="decor.floor.tile"]')
        tile.click()
        expect(tile).to_have_attribute('aria-pressed', 'true')
        until(lambda: layout()['decor'].get('floor', {}).get('itemId') == 'decor.floor.tile', 'the floor is in use')
        each_theme(s, lambda theme: s.shot(scene, f'arrange-decor-{theme}-1440'))
        floor.get_by_role('button', name='默认').click()
        until(lambda: 'floor' not in layout()['decor'], 'the default floor is back')
        s.pump()

        # Another page moves the bear; this one has not heard of it (no event handed over) and moves the plant.
        panel.get_by_role('tab', name='家具').click()
        s.world.call('PUT', f'/api/world/layout/placements/{bear}', {'col': 11, 'row': 14, 'rotation': 0, 'revision': layout()['revision']})
        row(plant).get_by_role('button').first.click()
        row(plant).get_by_role('button', name='往左挪一格').click()
        told = tid(s, 'office3d-arrange-refused')
        expect(told).to_contain_text('布置刚在别处改过，已换成最新的样子')
        assert at(plant)['col'] == 8 and at(bear)['col'] == 11, layout()
        expect(row(bear)).to_contain_text('第 12 列')
        panel.evaluate('e => { e.scrollTop = 0; }')
        each_theme(s, lambda theme: s.shot(scene, f'arrange-conflict-{theme}-1440'))
        row(plant).get_by_role('button', name='往左挪一格').click()
        until(lambda: at(plant)['col'] == 7, 'the second try goes through')
        expect(told).to_have_count(0)
        s.page.get_by_role('button', name='关闭布置').click()

        # The office grows: both pieces stand where a desk or a lane is now.
        buy('room.open-plan')
        s.pump()
        notice = tid(s, 'office3d-layout-notice')
        expect(notice).to_contain_text('原来的位置放不下了，已经收回仓库')
        until(lambda: layout()['placements'] == [], 'the pieces are away')
        s.page.wait_for_timeout(1500)
        each_theme(s, lambda theme: s.shot(scene, f'arrange-outgrown-{theme}-1440'))
        notice.get_by_role('button', name='知道了').click()
        # Nothing to see any more, but screen readers keep the region (visibility: hidden would take it away from them).
        expect(notice).to_have_text('')
        box = notice.bounding_box()
        assert box['width'] <= 1 and box['height'] <= 1, box
        assert notice.evaluate('e => getComputedStyle(e).visibility + getComputedStyle(e).display') == 'visibleblock'

        # Two facilities on the same level, one after the other: the piece the first one pressed off its place is put
        # out again and pressed again by the second. Both times it goes away, and the view says why.
        buy('room.lounge')
        s.pump()
        for n, (facility, col, row_) in enumerate((('facility.tea-room', 8, 18), ('facility.reading-corner', 13, 14))):
            s.world.call('PUT', f'/api/world/layout/placements/{plant}', {'col': col, 'row': row_, 'rotation': 0, 'revision': layout()['revision']})
            s.pump()
            expect(notice).to_have_text('')  # it stands again: nothing left to say about it
            assert [p['ownedId'] for p in layout()['placements']] == [plant], layout()
            buy(facility)
            s.pump()
            expect(notice).to_contain_text('新设施占了这块地方，「小盆栽」已经收回仓库。')
            until(lambda: layout()['placements'] == [], 'the plant is away')
            s.page.wait_for_timeout(1500)
            each_theme(s, lambda theme: s.shot(scene, f'arrange-facility-{n + 1}-{theme}-1440'))
        close_stage(s)
    run_scene(s, 'arrange-layout', body, allow=[('PUT', '/api/world/layout/'), ('DELETE', '/api/world/layout/'), ('PUT', '/api/office3d/diy-config')],
              console_ok=lambda c: '409' in c[1] and '/api/world/layout/placements/' in c[2])


# U3: one picture per set; together the sets show every floor (8), wall (10), light (6) and view (6). Keys: logic/decor.ts.
DECOR_SETS = [
    ('cream-stars', 'floor-wood.oak', 'wall-paint.cream', 'light-string.star', 'window-view.city'),
    ('mint-lanterns', 'floor-tile.white', 'wall-paint.mint', 'light-lantern.paper', 'window-view.forest'),
    ('sky-pendants', 'floor-wood.ash', 'wall-paint.sky', 'light-pendant.group', 'window-view.sea'),
    ('sakura-warm', 'floor-herringbone.honey', 'wall-paint.sakura', 'light-ambient.warm', 'window-view.city'),
    ('fog-cool', 'floor-carpet.slate', 'wall-paint.fog', 'light-ambient.cool', 'window-view.rain'),
    ('brick-neon', 'floor-checker.mono', 'wall-brick.red', 'light-neon.edge', 'window-view.stars'),
    ('walnut-pendants', 'floor-terrazzo.cream', 'wall-panel.walnut', 'light-pendant.group', 'window-view.snow'),
    ('chalk-stars', 'floor-wood.oak', 'wall-chalkboard.green', 'light-string.star', 'window-view.stars'),
    ('books-lanterns', 'floor-herringbone.honey', 'wall-bookshelf.oak', 'light-lantern.paper', 'window-view.snow'),
    ('plants-warm', 'floor-carpet.grass', 'wall-plants.ivy', 'light-ambient.warm', 'window-view.forest'),
]


def decor_open(s, level, keys):
    """Opens the 3D view at `level` with decor put up through the page switch __AO_OFFICE3D_DECOR__ (None: as built)."""
    close_stage(s)
    decor = None if keys is None else dict(zip(('floor', 'wall', 'light', 'window'), ('decor.' + k for k in keys)))
    s.page.evaluate("""([level, decor]) => { window.__AO_OFFICE3D_LEVEL__ = level;
      if (decor) window.__AO_OFFICE3D_DECOR__ = decor; else delete window.__AO_OFFICE3D_DECOR__; }""", [level, decor])
    open_view(s, '3d')
    wait_3d(s, 2000)
    expect(tid(s, 'office3d')).to_have_attribute('data-office-level', str(level))
    expect(tid(s, 'office3d-fallback')).to_have_count(0)


def scene_decor(s, hour):
    """U3: the room with each set of decor, by day in both themes; in the evening the lamps and the lit city. The
    room as built comes first: only the sky in its windows is new."""
    def body(scene):
        for name, *keys in [('as-built',)] + DECOR_SETS:
            decor_open(s, 1, keys or None)
            each_theme(s, lambda theme: s.shot(scene, f'office3d-decor-{name}-{theme}-{hour}-1440'))
        # An L-shaped floor and the wall that closes its notch.
        name, *keys = DECOR_SETS[8]
        decor_open(s, 5, keys)
        s.shot(scene, f'office3d-decor-L5-{name}-light-{hour}-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_DECOR__; }')
    run_scene(s, 'office3d-decor', body, console_ok=world_404)


def scene_payroll(s):
    """A payroll for two members while the 3D office is open: the toast (bottom right, or moved off the stage's
    name tags, coins and panels, P3b) and coins over their heads."""
    count = {'n': 0}

    def pay():
        count['n'] += 1
        n = count['n']
        s.world.call('POST', '/__fixture/pay', {'runId': f'run-shot-{n}', 'salaries': [
            {'taskId': f'shot-{n}-a', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页的表单校验', 'sessionId': 'session-shot'},
            {'taskId': f'shot-{n}-b', 'agentId': 'codex', 'baseTier': 2, 'reworkCount': 1, 'taskTitle': '修复导出按钮', 'sessionId': 'session-shot'}]})
        s.pump()

    def body(scene):
        open_3d(s)
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            for theme in THEMES:
                s.set_theme(theme)
                for close in s.page.get_by_role('button', name='关闭这条发薪提示').all():
                    close.click()
                expect(tid(s, 'payroll-toast')).to_have_count(0)
                pay()
                expect(tid(s, 'payroll-toast').first).to_be_visible()
                expect(tid(s, 'coin-float').first).to_be_attached(timeout=3000)
                s.page.wait_for_timeout(300)
                s.shot(scene, f'payroll-toast-{theme}-{width}')
        s.set_theme('light')
        s.size(1440, 900)
    run_scene(s, 'payroll-toast', body)


def scene_milestone(s):
    """Block U17. The first expansion, bought in the shop with the treasury, is a milestone: the banner, everybody
    jumps, confetti, and the camera shows the new meeting area for two seconds and comes back. The banner goes by
    itself after 10 s unless the pointer is on it (P3b), so its pictures are taken with the pointer resting on it.
    Then events handed to the page: a member's badge, one found on an upgrade (nothing shows), and a company
    milestone with reduced motion (the banner, no confetti)."""
    def tell(milestone_id, agent_id=None, backfilled=False):
        event = {'type': 'WORLD_MILESTONE', 'milestones': [{'id': milestone_id, 'agentId': agent_id, 'achievedAt': CLOCK, 'backfilled': backfilled, 'bonus': 0}]}
        assert s.page.evaluate('e => window.__AO_SHOT_WS__(e)', event), 'no open office WebSocket to hand the event to'

    def body(scene):
        open_3d(s)
        tid(s, 'office3d-shop-btn').click()
        expect(tid(s, 'shop-panel')).to_be_visible()
        tid(s, 'shop-tab-room').click()
        item = s.page.locator('[data-testid=shop-item][data-item-id="room.open-plan"]')
        item.get_by_test_id('shop-buy').click()
        item.get_by_test_id('shop-confirm-buy').click()
        expect(item.get_by_test_id('shop-result')).to_be_visible()
        s.page.get_by_role('button', name='关闭商店').click()
        office = tid(s, 'office3d')
        expect(office).to_have_attribute('data-camera-zone', 'home')
        s.pump()
        banner = tid(s, 'milestone-banner')
        expect(banner).to_be_visible()
        expect(office).to_have_attribute('data-celebrating', '')
        s.page.wait_for_timeout(700)
        s.shot(scene, 'milestone-celebration-light-1440')
        banner.hover()
        # There, and back by itself; the confetti is gone.
        expect(office).to_have_attribute('data-camera-zone', 'meeting')
        s.shot(scene, 'milestone-new-area-light-1440')
        expect(office).to_have_attribute('data-camera-zone', 'home')
        expect(office).not_to_have_attribute('data-celebrating', '')
        expect(banner).to_contain_text('办公室扩建成大开间，会议区已开放')
        expect(tid(s, 'milestone-live')).to_contain_text('会议区已开放')
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            banner.hover()  # the stack may have moved with the new size; keep the pointer on it
            banner_last_line(s, scene)
            each_theme(s, lambda theme: s.shot(scene, f'milestone-banner-{theme}-{width}'))
        banner.get_by_role('button', name='知道了').click()
        expect(banner).to_have_count(0)
        s.size(1440, 900)
        badge = tid(s, 'badge-toast')
        tell('delivery-1000', backfilled=True)
        tell('member-delivery-100', 'claude', backfilled=True)
        s.page.wait_for_timeout(500)
        expect(banner).to_have_count(0)
        expect(badge).to_have_count(0)
        tell('member-days-30', 'claude')
        expect(badge).to_contain_text('拿到徽章')
        s.shot(scene, 'milestone-badge-light-1440')
        badge.get_by_role('button').click()
        expect(badge).to_have_count(0)
        s.page.emulate_media(reduced_motion='reduce')
        tell('team-12')
        expect(banner).to_be_visible()
        s.page.wait_for_timeout(500)
        expect(office).not_to_have_attribute('data-celebrating', '')
        expect(office).to_have_attribute('data-camera-zone', 'home')
        s.shot(scene, 'milestone-reduced-motion-light-1440')
        banner.get_by_role('button', name='知道了').click()
        expect(banner).to_have_count(0)
        # Three right after each other: one banner, and one sentence read out that names them all.
        for milestone_id in ('delivery-250', 'delivery-500', 'tier3-clean-25'):
            tell(milestone_id)
        for name in ('行业新星', '金字招牌', '稳如老手'):
            expect(banner).to_contain_text(name)
            expect(tid(s, 'milestone-live')).to_contain_text(name)
        banner.get_by_role('button', name='知道了').click()
        s.page.emulate_media(reduced_motion='no-preference')
    run_scene(s, 'milestone-banner', body, allow=[('POST', '/api/world/purchases')])


def scene_exit_confirmation(s):
    """2D flow with two vertically stacked threads both showing exit-confirmation overlays (unconfirmed, then
    abandoned with the inspector open to show the quarantine path and copy button), in light and dark themes."""
    def push(event):
        assert s.page.evaluate('e => window.__AO_SHOT_WS__(e)', event), 'no open office WebSocket to hand the event to'

    def make_thread(session_id, run_id, thread_id, agent_id, agent_name, title, now_ms, exit_confirmation, receipt=None):
        thread = {
            'id': thread_id,
            'sessionId': session_id,
            'runId': run_id,
            'agentId': agent_id,
            'agentName': agent_name,
            'title': title,
            'status': 'FAILED',
            'progress': 80,
            'executionSpec': '截图场景：退出确认叠加层',
            'targetFiles': [],
            'attachments': [],
            'latestLine': '等待进程退出确认',
            'logSnapshot': '',
            'attempt': 1,
            'maxAttempts': 3,
            'createdAt': now_ms - 40_000,
            'updatedAt': now_ms,
            'exitConfirmation': exit_confirmation,
        }
        if receipt is not None:
            thread['receipt'] = receipt
        return thread

    def assert_stacked_no_overlap(top_id, bottom_id):
        top_box = tid(s, 'agent-task-node-' + top_id).bounding_box()
        bottom_box = tid(s, 'agent-task-node-' + bottom_id).bounding_box()
        assert top_box and bottom_box, ('missing bounding box for stacked cards', top_box, bottom_box)
        assert top_box['y'] + top_box['height'] <= bottom_box['y'] + 0.5, (
            'stacked exit-confirmation cards overlap', top_box, bottom_box)

    def assert_card_header_clean(thread_id, strip_label):
        name_el = tid(s, 'node-member-name-' + thread_id)
        metrics = name_el.evaluate(
            'el => ({ scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, text: el.textContent })')
        assert metrics['scrollWidth'] <= metrics['clientWidth'], (
            'member name truncated on exit-confirmation card', thread_id, metrics)
        header_status = (tid(s, 'node-status-' + thread_id).text_content() or '').strip()
        assert header_status and header_status != strip_label, (
            'header status duplicates exit-confirmation strip label', thread_id, header_status, strip_label)

    def body(scene):
        sessions = s.page.kernel_get(s.kernel.url + 'api/sessions').json().get('sessions', [])
        assert sessions, 'no active session for exit-confirmation scene'
        session_id = sessions[0]['id']
        run_id = 'run-exit-confirmation-shot'
        top_id = 'thread-exit-top'
        bottom_id = 'thread-exit-bottom'
        quarantine_top = 'D:\\Agent-Office\\quarantine\\wt-exit-top'
        quarantine_bottom = 'D:\\Agent-Office\\quarantine\\wt-exit-bottom'

        s.size(1440, 900)
        open_view(s, '2d')

        # 1) Unconfirmed state: two vertically adjacent threads (linked by THREAD_HANDOFF) both show the strip,
        # with `since` computed from current time so the countdown stays a stable two-digit number.
        now_ms = int(time.time() * 1000)
        push({
            'type': 'THREAD_UPDATED',
            'thread': make_thread(
                session_id, run_id, top_id, 'codex', 'Codex CLI', '实现预约接口', now_ms,
                {'state': 'unconfirmed', 'reason': '退出未确认', 'pids': [4120, 4125], 'outsiders': [9001],
                 'since': now_ms - 18_000, 'retryMs': 2_000, 'timeoutMs': 60_000},
            ),
        })
        push({
            'type': 'THREAD_UPDATED',
            'thread': make_thread(
                session_id, run_id, bottom_id, 'gemini', 'Gemini CLI', '编写帮助文档', now_ms,
                {'state': 'unconfirmed', 'reason': '退出未确认', 'pids': [4210],
                 'since': now_ms - 25_000, 'retryMs': 2_000, 'timeoutMs': 60_000},
            ),
        })
        push({
            'type': 'THREAD_HANDOFF',
            'sessionId': session_id,
            'runId': run_id,
            'fromThreadId': top_id,
            'toThreadId': bottom_id,
            'timestamp': now_ms,
        })

        top_strip = tid(s, 'node-exit-confirmation-' + top_id)
        bottom_strip = tid(s, 'node-exit-confirmation-' + bottom_id)
        expect(top_strip).to_be_visible()
        expect(bottom_strip).to_be_visible()
        expect(top_strip).to_have_attribute('data-exit-state', 'unconfirmed')
        expect(bottom_strip).to_have_attribute('data-exit-state', 'unconfirmed')
        expect(top_strip).to_contain_text('退出未确认')
        expect(bottom_strip).to_contain_text('退出未确认')
        s.page.wait_for_timeout(500)
        assert_stacked_no_overlap(top_id, bottom_id)
        assert_card_header_clean(top_id, '退出未确认')
        assert_card_header_clean(bottom_id, '退出未确认')
        each_theme(s, lambda theme: s.shot(scene, f'exit-confirmation-unconfirmed-{theme}-1440'))

        # 2) Abandoned state: both stacked cards switch to isolated, and clicking the top strip opens the inspector
        # where the full quarantine path and copy button are visible.
        now_ms = int(time.time() * 1000)
        push({
            'type': 'THREAD_UPDATED',
            'thread': make_thread(
                session_id, run_id, top_id, 'codex', 'Codex CLI', '实现预约接口', now_ms,
                {'state': 'abandoned', 'reason': '退出未确认到期', 'pids': [4120], 'outsiders': [9001],
                 'since': now_ms - 62_000, 'retryMs': 2_000, 'timeoutMs': 60_000,
                 'quarantinedPath': quarantine_top},
                receipt={
                    'status': 'FAILED',
                    'durationMs': 62_000,
                    'filesChanged': 1,
                    'additions': 12,
                    'deletions': 2,
                    'summary': '退出未确认到期，工作区已隔离',
                    'files': [],
                    'verifiedAt': now_ms,
                    'quarantine': {'path': quarantine_top, 'reason': '停止超时，仍有子进程存活', 'pids': [4120]},
                },
            ),
        })
        push({
            'type': 'THREAD_UPDATED',
            'thread': make_thread(
                session_id, run_id, bottom_id, 'gemini', 'Gemini CLI', '编写帮助文档', now_ms,
                {'state': 'abandoned', 'reason': '退出未确认到期', 'pids': [4210],
                 'since': now_ms - 65_000, 'retryMs': 2_000, 'timeoutMs': 60_000,
                 'quarantinedPath': quarantine_bottom},
            ),
        })

        expect(top_strip).to_have_attribute('data-exit-state', 'abandoned')
        expect(bottom_strip).to_have_attribute('data-exit-state', 'abandoned')
        expect(top_strip).to_contain_text('工作区已隔离')
        expect(bottom_strip).to_contain_text('工作区已隔离')
        s.page.wait_for_timeout(500)
        assert_stacked_no_overlap(top_id, bottom_id)
        assert_card_header_clean(top_id, '工作区已隔离')
        assert_card_header_clean(bottom_id, '工作区已隔离')

        top_strip.click()
        expect(tid(s, 'topbar-inspector-toggle')).to_have_attribute('aria-expanded', 'true')
        inspector_banner = tid(s, 'inspector-exit-confirmation')
        expect(inspector_banner).to_be_visible()
        expect(inspector_banner).to_have_attribute('data-exit-state', 'abandoned')
        expect(inspector_banner).to_contain_text(quarantine_top)
        expect(inspector_banner.get_by_role('button', name='复制隔离路径')).to_be_visible()
        s.page.wait_for_timeout(400)
        each_theme(s, lambda theme: s.shot(scene, f'exit-confirmation-abandoned-{theme}-1440'))

        s.page.keyboard.press('Control+J')
        expect(tid(s, 'topbar-inspector-toggle')).to_have_attribute('aria-expanded', 'false')
        close_stage(s)
        s.size(1440, 900)
    run_scene(s, 'exit-confirmation', body)


# ── scenes on their own pages: states, empty room, no WebGL ─────────────────────────────────────────────────────────

def scene_states(s):
    """STATES kernel: working (and its reviewing / reworking phases), waiting for a colleague, waiting for you (failed),
    resting, absent (in the lists only); then the kernel is stopped and the same room shows everyone offline."""
    def body(scene):
        open_3d_plain(s)
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            wait_3d(s, 1500)
            each_theme(s, lambda theme: s.shot(scene, f'office3d-states-{theme}-{width}'))
        s.size(1440, 900)
        close_stage(s)
        open_view(s, 'list')
        expect(tid(s, 'office-directory-view')).to_be_visible()
        each_theme(s, lambda theme: s.shot(scene, f'office3d-states-roster-{theme}-1440'))
        close_stage(s)
        open_3d_plain(s)
        s.kernel.stop()
        expect(s.page.locator('[data-kernel-status=connected]')).to_have_count(0, timeout=20000)
        s.page.wait_for_timeout(1500)
        expect(s.page.locator('[data-testid=office3d-mood][data-mood=offline]').first).to_be_attached()  # SW-F: 「…」
        each_theme(s, lambda theme: s.shot(scene, f'office3d-states-offline-{theme}-1440'))

    def ok(c):
        # Without world routes the page asks once and gets 404; after the kernel is stopped, reconnects fail.
        return world_404(c) or s.kernel.proc.poll() is not None
    run_scene(s, 'office3d-states', body, console_ok=ok)


def open_3d_plain(s):
    open_view(s, '3d')
    wait_3d(s, 3000)


def scene_room(s, name, fallback):
    def body(scene):
        open_view(s, '3d')
        wait_3d(s, 3000)
        if fallback:
            expect(tid(s, 'office3d-fallback')).to_be_visible()
        else:
            expect(tid(s, 'office3d-fallback')).to_have_count(0)
            expect(s.page.locator('[data-testid=office3d] canvas').first).to_be_visible()
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            s.page.wait_for_timeout(800)
            each_theme(s, lambda theme: s.shot(scene, f'{name}-{theme}-{width}'))
        s.size(1440, 900)
        close_stage(s)
    run_scene(s, name, body, console_ok=world_404)


def zoom_in(s, ticks):
    s.page.evaluate("""async (n) => {
      const c = document.querySelector('[data-testid=office3d] canvas'), r = c.getBoundingClientRect();
      for (let i = 0; i < n; i++) {
        c.dispatchEvent(new WheelEvent('wheel', { deltaY: -120, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, bubbles: true, cancelable: true }));
        await new Promise(requestAnimationFrame);
      }
    }""", ticks)
    s.page.wait_for_timeout(1000)


def scene_positions(s, broken=False):
    """R15: seats and titles from the organization (page switch __AO_ORG_FIXTURE__ = 'demo', 8 stand-in people): the
    card says the position, the name tag does not, and two heads do not make the small office deeper."""
    def body(scene):
        close_stage(s)
        open_view(s, '3d')
        wait_3d(s, 2500)
        if broken:
            row = s.page.locator('[data-testid=office3d-fallback] button[data-member=codex]')
            expect(row).to_contain_text('部门经理 · 前端部')
            each_theme(s, lambda theme: s.shot(scene, f'office3d-positions-list-{theme}-1440'))
            close_stage(s)
            return
        key = lambda member: s.page.locator(f'[data-testid=office3d-member-key][data-member={member}]')
        expect(key('codex')).to_contain_text('，部门经理 · 前端部，')
        expect(key('cursor')).not_to_contain_text(' · ')
        expect(s.page.locator('[data-testid=desk-tag][data-member=codex]')).not_to_contain_text('部门经理')
        s.shot(scene, 'office3d-positions-L0-light-1440')
        key('claude').focus()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'office3d-card-position')).to_have_text('总经理')
        s.page.wait_for_timeout(800)
        each_theme(s, lambda theme: s.shot(scene, f'office3d-positions-card-{theme}-1440'))
        s.page.keyboard.press('Escape')
        # The badge on the chest, close: somebody who stands facing the camera.
        key('gemini').focus()
        s.page.keyboard.press('Enter')
        s.page.wait_for_timeout(1000)
        zoom_in(s, 18)
        each_theme(s, lambda theme: s.shot(scene, f'office3d-positions-badge-close-{theme}-1440'))
        tid(s, 'office3d-reset-view').click()
        s.page.keyboard.press('Escape')
        key('cursor').focus()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'office3d-card')).to_be_visible()
        expect(tid(s, 'office3d-card-position')).to_have_count(0)
        s.page.keyboard.press('Escape')
        close_stage(s)
        s.page.evaluate('() => { window.__AO_OFFICE3D_LEVEL__ = 6; }')
        open_view(s, '3d')
        wait_3d(s, 2500)
        tid(s, 'office3d').focus()
        s.page.keyboard.press('8')
        expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'executive')
        s.page.wait_for_timeout(1000)
        s.shot(scene, 'office3d-positions-L6-executive-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-positions-list' if broken else 'office3d-positions', body, console_ok=world_404)


def org_with(places):
    """GET /api/org of a kernel where `places` ({member: (position id, name, badge)}) have those positions, limits not in effect.
    The user's own positions get their badge shapes as the kernel hands them out: the lowest free number, in this order."""
    made = subprocess.run([shutil.which('node'), '--experimental-strip-types', '-e',
                           "import('./packages/ui/src/org/fixture.ts').then(m => console.log(JSON.stringify(m.FIXTURE_ORG_DEMO)))"],
                          cwd=root, capture_output=True, text=True, encoding='utf-8', check=True)
    org = json.loads(made.stdout)
    member, by_id = org['members'][0], {p['id']: p for p in org['positions']}
    org['enforced'], org['members'] = False, []
    for agent, (pid, name, badge) in places.items():
        if pid not in by_id:
            by_id[pid] = {**by_id['pos.staff'], 'id': pid, 'name': name, 'badge': badge, 'isPreset': False, 'sortOrder': len(by_id),
                          'badgeShape': 5 + sum(1 for p in by_id.values() if not p['isPreset'])}
            org['positions'].append(by_id[pid])
        position = by_id[pid]
        org['members'].append({**member, 'agentId': agent, 'positionId': pid, 'positionName': position['name'], 'rank': position['rank'],
                               'badge': position['badge'], 'badgeShape': position['badgeShape'], 'reportsTo': None})
    return org


# The five built-in positions; the scene adds four of the user's own, all in one colour on purpose.
EVERY_BADGE = {
    'claude': ('pos.chairman', '', ''), 'codex': ('pos.gm', '', ''), 'gemini': ('pos.director', '', ''), 'opencode': ('pos.manager', '', ''),
    'cursor': ('pos.staff', '', ''),
}


def scene_badges(s):
    """Every position's badge, all grey: told apart by shape alone on the chest and on the name tag, usual view and close."""
    def body(scene):
        close_stage(s)
        open_view(s, '3d')
        wait_3d(s, 2500)
        tags = s.page.locator('[data-testid=desk-tag] svg[data-shape]')
        expect(tags).to_have_count(len(s.org['members']))
        shapes = {tags.nth(i).get_attribute('data-shape') for i in range(tags.count())}
        assert len(shapes) == 9, shapes
        each_theme(s, lambda theme: s.shot(scene, f'office3d-badges-usual-{theme}-1440'))
        close_stage(s)
    run_scene(s, 'office3d-badges', body, console_ok=world_404)


def scene_badges_close(s, shapes):
    """The badges on the chest, close, on the two people who stand facing the camera."""
    def body(scene):
        close_stage(s)
        open_view(s, '3d')
        wait_3d(s, 2500)
        s.page.locator('[data-testid=office3d-member-key][data-member=gemini]').focus()
        s.page.keyboard.press('Enter')
        s.page.wait_for_timeout(900)
        zoom_in(s, 18)
        each_theme(s, lambda theme: s.shot(scene, f"office3d-badges-close-{'-'.join(shapes)}-{theme}-1440"))
        close_stage(s)
    run_scene(s, 'office3d-badges', body, console_ok=world_404)


def scene_badge_places(s, held):
    """SW-D-R3: the same badge wherever a member's position is named, in colour and without any: name tags of the three sizes,
    roster, plan and profile. `held` is the part of the organization the members of the plan have now."""
    def body(scene):
        def both(name):
            s.shot(scene, f'{name}-light-1440')
            grey = s.page.add_style_tag(content='html { filter: grayscale(1); }')
            s.page.wait_for_timeout(200)
            s.shot(scene, f'{name}-grey-1440')
            grey.evaluate('e => e.remove()')
        close_stage(s)
        if held == 'built-in':
            sizes = set()
            for name, level, docked in (('large', 6, False), ('usual', 0, True)):
                s.page.evaluate(f'() => {{ window.__AO_OFFICE3D_LEVEL__ = {level}; }}')
                open_view(s, '3d')
                if not docked:
                    tid(s, 'view-tab-3d').click()
                    expect(tid(s, 'floating-workspace-window')).to_be_visible()
                wait_3d(s, 2500)
                seen = s.page.evaluate("""() => [...document.querySelectorAll('[data-testid=desk-tag]:not([data-hidden])')].filter(t => t.querySelector('svg[data-shape]'))
                  .map(t => { const b = t.querySelector('svg[data-shape]').getBoundingClientRect(); return [t.dataset.size, b.width >= 12 && b.height >= 12]; })""")
                assert seen and all(drawn for _, drawn in seen), seen
                sizes |= {size for size, _ in seen}
                both(f'badge-places-tags-{name}')
                close_stage(s)
            print('badge-places: name tag sizes', sorted(sizes))
            assert sizes == {'full', 'short', 'minimal'}, sizes
            s.size(1440, 2600)  # everybody with a position in one picture
            open_view(s, 'list')
            expect(s.page.locator('[data-testid^=directory-agent-position-] svg[data-shape]')).to_have_count(len(s.org['members']))
            both('badge-places-roster')
            s.size(1440, 900)
            close_stage(s)
        if held == 'many':  # more than there are shapes: the same ones the other way round
            open_view(s, '3d')
            wait_3d(s, 2500)
            both('badge-places-tags-inverse')
            close_stage(s)
            open_org(s)
            note = tid(s, 'org-no-position-note')
            note.scroll_into_view_if_needed()
            expect(note).to_contain_text('没有职位的成员不受职位限制')
            both('badge-places-org-note')
            tid(s, 'org-position-' + s.org['members'][0]['positionId']).click()
            expect(tid(s, 'org-badge-words')).to_have_text('白底紫色斜着的两点')
            expect(tid(s, 'org-badge-note')).to_contain_text('自己建的职位超过 16 个后图形会再用一遍，这时改成白底彩色图形来区分。')
            tid(s, 'org-badge-words').scroll_into_view_if_needed()
            both('badge-places-org-inverse')
            close_org(s)
        tid(s, 'plan-member').first.scroll_into_view_if_needed()
        expect(s.page.locator('[data-testid=plan-member] svg[data-shape]').first).to_be_visible()
        both(f'badge-places-plan-{held}')
        for member in AGENTS.split(','):
            open_profile(s, member, 'position')
            both(f'badge-places-profile-{held}-{member}')
            close_profile(s)
    run_scene(s, 'org-badge-places', body, console_ok=world_404)


def scene_plan_titles(s):
    """A plan's tasks keep room for their own titles beside a long position name, also with the office docked."""
    def body(scene):
        for docked in (False, True):
            for width, height in PANEL_WIDTHS:
                s.size(width, height)
                close_stage(s)
                if docked:
                    open_view(s, 'list')
                row = tid(s, 'plan-member').first
                row.scroll_into_view_if_needed()
                title = row.locator('xpath=following-sibling::span[1]')
                sizes = title.evaluate("""e => { const m = e.previousElementSibling, box = e.getBoundingClientRect(), who = m.getBoundingClientRect();
                  return { title: box.width, who: who.width, row: e.parentElement.getBoundingClientRect().width, over: m.firstElementChild.getBoundingClientRect().right - who.right }; }""")
                assert sizes['title'] >= sizes['who'] * 0.6 and sizes['title'] >= 100 and sizes['over'] <= 1, sizes
                expect(row.locator('[data-testid^=member-title-]')).to_have_attribute('title', re.compile('跨部门质量保障负责总监'))
                each_theme(s, lambda theme: s.shot(scene, f"plan-long-position-{'docked' if docked else 'alone'}-{theme}-{width}"))
        s.size(1440, 900)
        close_stage(s)
    run_scene(s, 'plan-long-position', body)


def open_profile(s, member, tab=None):
    s.page.keyboard.press('Control+K')
    tid(s, f'command-item-profile-{member}').click()
    expect(tid(s, 'member-profile-panel')).to_be_visible()
    if tab:
        tid(s, f'member-profile-tab-{tab}').click()
        expect(tid(s, f'member-profile-tab-{tab}')).to_have_attribute('aria-selected', 'true')
        s.page.wait_for_timeout(300)  # the tab's colour transition


def close_profile(s):
    s.page.get_by_role('button', name='关闭成员资料').click()
    expect(tid(s, 'member-profile-panel')).to_have_count(0)


def scene_growth(s):
    """U16: the profile panel's three pages (organization stand-in 'titles'), a badge put on the 3D card, the badge on the
    chest seen close, and the milestones reached while the page was closed."""
    def body(scene):
        for tab in ('form', 'growth', 'position'):
            def open_():
                open_profile(s, 'codex', tab)
                expect(tid(s, 'member-profile-enforcement')).to_have_text('职位限制：未生效')
                expect(tid(s, 'member-profile-position')).to_contain_text('部门经理 · 前端部')
            panel_matrix(s, scene, f'member-{tab}', open_, lambda: close_profile(s))
        open_profile(s, 'codex', 'form')
        tid(s, 'member-profile-scroll').evaluate('e => { e.scrollTop = e.scrollHeight; }')
        s.shot(scene, 'member-form-end-light-1440')
        # From the keyboard: the arrows move along the pages, a badge is a toggle.
        tid(s, 'member-profile-tab-form').focus()
        s.page.keyboard.press('ArrowRight')
        expect(tid(s, 'member-profile-tab-growth')).to_be_focused()
        first = s.page.locator('[data-testid=member-growth] li[data-reached=true] button').first
        first.focus()
        s.page.keyboard.press('Enter')
        expect(first).to_have_attribute('aria-pressed', 'true')
        s.page.wait_for_timeout(300)
        s.shot(scene, 'member-growth-pinned-light-1440')
        # Kept by the kernel, not by this browser: still on after everything the browser stored is gone.
        close_profile(s)
        s.page.evaluate('() => localStorage.clear()')
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        open_profile(s, 'codex', 'growth')
        expect(first).to_have_attribute('aria-pressed', 'true')
        each_theme(s, lambda theme: s.shot(scene, f'member-growth-pinned-reopened-{theme}-1440'))
        tid(s, 'member-growth').evaluate('e => { e.parentElement.scrollTop = e.parentElement.scrollHeight; }')
        s.shot(scene, 'member-growth-end-light-1440')
        close_profile(s)
        open_profile(s, 'codex', 'position')
        tid(s, 'member-position').evaluate('e => { e.parentElement.scrollTop = e.parentElement.scrollHeight; }')
        s.shot(scene, 'member-position-end-light-1440')
        expect(tid(s, 'position-grants')).to_contain_text('6 次（默认）')
        expect(tid(s, 'position-grants')).to_contain_text('跟随通用设置：600 秒')
        close_profile(s)

        open_view(s, '3d')
        wait_3d(s, 2500)
        s.page.locator('[data-testid=office3d-member-key][data-member=codex]').focus()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'office3d-card-growth')).to_contain_text('个任务')
        s.page.wait_for_timeout(1500)
        each_theme(s, lambda theme: s.shot(scene, f'member-card-growth-{theme}-1440'))
        tid(s, 'office3d-card-growth').click()
        expect(tid(s, 'member-growth')).to_be_visible()
        close_profile(s)
        s.page.keyboard.press('Escape')
        close_stage(s)

        # Nothing is news the first time; what was reached since the page was last open is.
        expect(tid(s, 'topbar-milestones')).to_have_attribute('aria-label', '里程碑')
        def three_unseen(route):
            answer = s.world.call('GET', '/api/world')
            assert len(answer['milestonesSeen']) >= 5, 'too few milestones'
            answer['milestonesSeen'] = answer['milestonesSeen'][:-3]
            route.fulfill(json=answer)
        s.page.route('**/api/world', three_unseen, times=1)
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        button = tid(s, 'topbar-milestones')
        expect(button).to_have_attribute('aria-label', '里程碑，你不在的时候达成了 3 个')
        s.shot(scene, 'milestone-record-button-light-1440')
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            button.focus()
            s.page.keyboard.press('Enter')
            expect(tid(s, 'milestone-record')).to_be_visible()
            expect(tid(s, 'milestone-missed')).to_have_count(1 if width == 1440 else 0)
            each_theme(s, lambda theme: s.shot(scene, f'milestone-record-{theme}-{width}'))
            if width == 1440:
                tid(s, 'milestone-members').scroll_into_view_if_needed()
                s.shot(scene, 'milestone-record-members-light-1440')
            s.page.keyboard.press('Escape')
            expect(tid(s, 'milestone-record')).to_have_count(0)
            expect(button).to_be_focused()
            expect(button).to_have_attribute('aria-label', '里程碑')
        s.size(1440, 900)
    run_scene(s, 'member-growth', body, allow=[('PATCH', '/api/world/members/codex'), ('PUT', '/api/world/milestones/seen')])


def scene_habit_held(s):
    """SW-D-R4: the kernel refuses to save (500) while Enter stays down in a field: one request for one press, on the member's
    card in the 3D office and in the profile form; let go and pressed again, the next one."""
    def body(scene):
        sent = []

        def refuse(route):
            if route.request.method != 'PATCH':
                return route.fallback()
            sent.append(route.request.post_data)
            route.fulfill(status=500, content_type='application/json', body='{"error":"boom"}')
        s.page.route('**/api/world/members/codex', refuse)
        keys = Keyboard(s.page)

        def answered():
            return s.page.expect_response(lambda r: r.request.method == 'PATCH')

        def held(field, told):
            for says_so in (True, False):
                sent.clear()
                field.focus()
                with answered():
                    keys.down('Enter')
                expect(told).to_be_visible()  # the refusal is on the page: the form could be sent again
                keys.keep('Enter', says_so)
                keys.up('Enter')
                assert len(sent) == 1, (says_so, sent)
            with answered():
                keys.tap('Enter')
            assert len(sent) == 2, ('pressed again', sent)

        open_view(s, '3d')
        wait_3d(s, 2500)
        s.page.locator('[data-testid=office3d-member-key][data-member=codex]').focus()
        s.page.keyboard.press('Enter')
        tid(s, 'habit-edit').click()
        tid(s, 'habit-text').fill('一到下午就想喝茶')
        held(tid(s, 'habit-text'), s.page.locator('[data-testid=habit-note][role=alert]'))
        assert tid(s, 'habit-note').evaluate(IN_SIGHT), 'the refusal on the card'
        each_theme(s, lambda theme: s.shot(scene, f'member-habit-refused-{theme}-1440'))
        s.page.keyboard.press('Escape')
        close_stage(s)
        open_profile(s, 'codex', 'form')
        tid(s, 'profile-catchphrase').fill('稳了')
        held(tid(s, 'profile-catchphrase'), tid(s, 'member-profile-error'))
        # Said beside the button, wherever the form is scrolled to, in a low window too.
        for height in (900, 700):
            s.size(1440, height)
            for to in ('0', 'el.scrollHeight'):
                tid(s, 'member-profile-scroll').evaluate('el => { el.scrollTop = %s; }' % to)
                assert tid(s, 'member-profile-error').evaluate(IN_SIGHT), ('the refusal in the form', height, to)
        s.size(1440, 900)
        each_theme(s, lambda theme: s.shot(scene, f'member-form-refused-{theme}-1440'))
        s.page.unroute('**/api/world/members/codex', refuse)
    run_scene(s, 'member-habit-held', body, console_ok=lambda c: c[1].startswith('Failed to load resource') and c[2].endswith('/api/world/members/codex'))


def scene_org_members(s):
    """R14: titles and duties where members are named (organization stand-in 'demo'), first as today, with nothing in
    effect, then with the restrictions on: who may not lead is greyed out and the reason says where to change it."""
    def body(scene):
        def list_():
            open_view(s, 'list')
            expect(tid(s, 'directory-agent-position-codex')).to_contain_text('部门经理 · 前端部')
        def picker():
            tid(s, 'topbar-supervisor-trigger').first.click()
            expect(tid(s, 'supervisor-org-note')).to_be_visible()
        def palette():
            s.page.keyboard.press('Control+K')
            expect(tid(s, 'command-item-sup-codex')).to_contain_text('部门经理 · 前端部')
        escape = lambda: s.page.keyboard.press('Escape')
        expect(tid(s, 'topbar-org')).to_have_attribute('aria-label', '组织架构，职位限制：未生效')
        panel_matrix(s, scene, 'org-members-roster', lambda: (list_(), expect(tid(s, 'directory-org-note')).to_contain_text('职位限制：未生效')), lambda: close_stage(s))
        picker()
        each_theme(s, lambda theme: s.shot(scene, f'org-members-picker-{theme}-1440'))
        expect(tid(s, 'supervisor-org-note')).to_contain_text('职位限制：未生效')
        for member in ('claude', 'codex', 'gemini'):
            expect(tid(s, 'supervisor-option-' + member)).not_to_have_attribute('aria-disabled', 'true')
        escape()
        panel_matrix(s, scene, 'org-members-palette', palette, escape)
        open_profile(s, 'gemini', 'position')
        expect(tid(s, 'position-duties')).to_contain_text('还不会告诉成员')
        expect(tid(s, 'member-profile-panel')).not_to_contain_text('由程序强制执行')
        each_theme(s, lambda theme: s.shot(scene, f'org-members-position-{theme}-1440'))
        close_profile(s)
        # The plan waiting for a yes: who does what, the advice and the templates.
        advice, team = tid(s, 'dispatch-advice'), tid(s, 'team-templates')
        advice.locator('summary').click()
        expect(advice).to_contain_text('codex（部门经理 · 前端部）')
        advice.scroll_into_view_if_needed()
        panel_matrix(s, scene, 'org-members-advice', lambda: advice.scroll_into_view_if_needed(), lambda: None)
        advice.locator('summary').click()
        team.locator('summary').click()
        expect(tid(s, 'team-no-positions')).to_be_visible()
        expect(team).to_contain_text('当前主控：')
        panel_matrix(s, scene, 'org-members-team', lambda: team.scroll_into_view_if_needed(), lambda: None)
        team.locator('summary').click()

        # In effect (only the stand-in service can): the staff member may not lead.
        tid(s, 'topbar-org').click()
        tid(s, 'org-enforce-toggle').click()
        expect(tid(s, 'org-enforce-confirm')).to_be_visible()
        for tick in s.page.locator('[data-testid^=org-ack-]').all():
            tick.check()
        press_agrees(s.page, tid(s, 'org-enforce-confirm'))
        expect(tid(s, 'org-enforcement')).to_contain_text('职位限制：已生效')
        close_org(s)
        picker()
        refused = tid(s, 'supervisor-option-gemini')
        expect(refused).to_have_attribute('aria-disabled', 'true')
        expect(refused).to_contain_text('「员工」这个职位不能当主控')
        refused.click(force=True)  # greyed out for a reader, yet it can be pressed: nothing may happen
        expect(refused).to_be_visible()
        each_theme(s, lambda theme: s.shot(scene, f'org-members-picker-active-{theme}-1440'))
        escape()
        list_()
        expect(tid(s, 'directory-agent-card-gemini').get_by_role('button', name='设为主控')).to_have_attribute('aria-disabled', 'true')
        s.shot(scene, 'org-members-roster-active-light-1440')
        close_stage(s)
        # The position page says the other half now.
        open_profile(s, 'gemini', 'position')
        expect(tid(s, 'position-grants')).to_contain_text('由程序强制执行')
        expect(tid(s, 'position-duties')).to_contain_text('仅作为提示')
        each_theme(s, lambda theme: s.shot(scene, f'org-members-position-active-{theme}-1440'))
        close_profile(s)
    run_scene(s, 'org-members', body)


def toolbar_rows(s):
    """Rows the 3D toolbar's two groups take: 1 when they sit side by side (tops within 4 px), else 2."""
    return s.page.evaluate("""() => {
      const g = [...document.querySelectorAll('[data-testid="office3d"] .o3d-toolbar__main > .o3d-toolbar__group')];
      if (g.length < 2) return 1;
      return Math.abs(g[0].getBoundingClientRect().top - g[1].getBoundingClientRect().top) <= 4 ? 1 : 2;
    }""")


def toolbar_widths(s):
    """Widths (px) of the 3D toolbar's groups, for the report."""
    return s.page.evaluate("""() => [...document.querySelectorAll('[data-testid="office3d"] .o3d-toolbar__main > .o3d-toolbar__group')]
      .map(g => Math.round(g.getBoundingClientRect().width))""")


def toolbar_hits_help(s):
    """True when a toolbar group overlaps the 「?」 button."""
    return s.page.evaluate("""() => {
      const h = document.querySelector('[data-testid="office3d-shortcuts-btn"]').getBoundingClientRect();
      return [...document.querySelectorAll('[data-testid="office3d"] .o3d-toolbar__group')].some(g => {
        const r = g.getBoundingClientRect();
        return r.left < h.right && h.left < r.right && r.top < h.bottom && h.top < r.bottom;
      });
    }""")


def scene_levels(s):
    """U1: the office at every level with 20 stand-in people (page switch __AO_OFFICE3D_LEVEL__). Positions and
    camera only: the new rooms' furniture is drawn by a later block."""
    def body(scene):
        home = {}
        for level in range(7):
            close_stage(s)
            s.page.evaluate(f'() => {{ window.__AO_OFFICE3D_LEVEL__ = {level}; }}')
            open_view(s, '3d')
            wait_3d(s, 2000)
            expect(tid(s, 'office3d')).to_have_attribute('data-office-level', str(level))
            expect(tid(s, 'office3d-fallback')).to_have_count(0)
            for zone, unlocked in (('meeting', 1), ('terrace', 4), ('lobby', 5), ('executive', 6)):
                if zone == 'meeting':
                    expect(tid(s, 'office3d-zone-meeting')).to_have_count(1)
                    if level >= unlocked:
                        expect(tid(s, 'office3d-zone-meeting')).not_to_have_attribute('aria-disabled', 'true')
                else:
                    expect(tid(s, 'office3d-zone-' + zone)).to_have_count(1 if level >= unlocked else 0)
            rows = toolbar_rows(s)
            print(f'office3d-levels L{level}: toolbar groups {toolbar_widths(s)} px, {rows} row(s)')
            assert rows == 1, f'L{level}: the 3D toolbar wraps to {rows} rows at 1440'
            expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'home')
            s.page.wait_for_timeout(1000)
            home[level] = float(tid(s, 'office3d').get_attribute('data-camera-distance'))
            s.shot(scene, f'office3d-level-{level}-light-1440')
            if level in (3, 6):
                s.set_theme('dark')
                s.shot(scene, f'office3d-level-{level}-dark-1440')
                s.set_theme('light')
            if level == 6:
                tid(s, 'office3d').focus()
                s.page.keyboard.press('7')
                expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'lobby')
                s.shot(scene, 'office3d-level-6-lobby-light-1440')
                s.page.keyboard.press('0')
                expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'home')
                s.size(1024, 768)
                assert not toolbar_hits_help(s), 'L6 at 1024: a toolbar group runs under the ? button'
                s.shot(scene, 'office3d-level-6-light-1024')
                s.size(1440, 900)
        print(f'office3d-levels home distances: {home}')
        assert home[6] <= home[4] + 0.5, f'L6 default view should frame the main building like L4: {home}'
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-levels', body, console_ok=world_404)


def wings_key_shot(s, scene, key, zone, name):
    tid(s, 'office3d').focus()
    s.page.keyboard.press(key)
    expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', zone)
    s.page.wait_for_timeout(800)
    s.shot(scene, name)


def wings_open(s, level):
    close_stage(s)
    s.page.evaluate(f'() => {{ window.__AO_OFFICE3D_LEVEL__ = {level}; }}')
    open_view(s, '3d')
    wait_3d(s, 2500)
    expect(tid(s, 'office3d')).to_have_attribute('data-office-level', str(level))
    expect(tid(s, 'office3d-fallback')).to_have_count(0)


def scene_gestures(s):
    """SW-F: real news on the STATES team, told as the kernel tells it (THREAD_UPDATED). For each piece the bubble comes up
    and the person really does the gesture (window.__AO_OFFICE3D_GESTURE_LOG__, written by the body as it begins).
    Later, qwen, whose task has failed from the start, looks sorry and never waves."""
    def body(scene):
        session = s.page.kernel_get(s.kernel.url + 'api/sessions').json()['sessions'][0]['id']
        detail = s.page.kernel_get(s.kernel.url + 'api/sessions/' + session).json()['session']
        threads = {t['id']: t for t in detail['threads']}
        s.page.evaluate('() => { window.__AO_OFFICE3D_GESTURE_LOG__ = []; }')

        def tell(member, status, line):
            # The kernel's own thread, only further on: same createdAt, so nothing looks older or newer than it is.
            thread = {**threads['thr_state_' + member], 'status': status, 'latestLine': line, 'updatedAt': int(time.time() * 1000)}
            assert s.page.evaluate('e => window.__AO_SHOT_WS__(e)', {'type': 'THREAD_UPDATED', 'thread': thread}), 'no open office WebSocket'

        def did(member, *what):
            try:
                s.page.wait_for_function("([id, what]) => window.__AO_OFFICE3D_GESTURE_LOG__.some(g => g.id === id && what.includes(g.what))",
                                         arg=[member, list(what)], timeout=20000)
            except TimeoutError:
                seen = s.page.evaluate("id => window.__AO_OFFICE3D_GESTURE_LOG__.filter(g => g.id === id).map(g => g.what)", member)
                raise AssertionError(f'{member} never did {what}, only {seen}') from None

        open_view(s, '3d')
        wait_3d(s, 4500)  # the bubbles' quiet time after opening
        tell('codex', 'DONE', '已回传')
        bubble = s.page.locator('[data-testid=office3d-bubble][data-kind=done]')
        expect(bubble).to_have_attribute('data-member', 'codex')
        expect(bubble).to_contain_text('「实现预约接口」')
        did('codex', 'pump', 'cheer')
        did('chair:codex', 'back')  # it rolled out from under them, all the way
        s.page.wait_for_timeout(500)
        s.shot(scene, 'office3d-gesture-done-light-1440')
        s.page.wait_for_timeout(5000)
        chair = [g['what'] for g in s.page.evaluate('() => window.__AO_OFFICE3D_GESTURE_LOG__') if g['id'] == 'chair:codex']
        assert chair[-2:] == ['back', 'in'], f'the chair rolls back, and in again when codex has gone: {chair}'
        tell('kimi', 'REWORKING', '按验收意见修改')
        did('kimi', 'sleeves')
        s.page.wait_for_timeout(700)
        s.shot(scene, 'office3d-gesture-rework-light-1440')
        s.page.wait_for_timeout(5000)
        tell('kimi', 'FAILED', '未成功退出')
        did('kimi', 'sweat')
        did('kimi', 'worried')
        s.page.wait_for_timeout(1500)
        s.shot(scene, 'office3d-gesture-failed-light-1440')
        # The next time those who wait show it: at most a minute after the last.
        s.page.wait_for_function("() => window.__AO_OFFICE3D_GESTURE_LOG__.some(g => g.what === 'sorry')", timeout=75000)
        log = s.page.evaluate('() => window.__AO_OFFICE3D_GESTURE_LOG__')
        assert not [g for g in log if g['what'] == 'wave' and g['id'] in ('qwen', 'kimi')], log
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_GESTURE_LOG__; }')
    run_scene(s, 'office3d-gestures', body, console_ok=world_404)


def scene_nap(s):
    """SW-F-R2: the lunch break of a whole team at rest (CROWD, clock 12:30, the day's schedule from a fixed moment). Some doze
    in their seats with their eyes shut, the others are up to something with open eyes, and the Zz are over people with
    their eyes shut and over nobody else (six at most)."""
    def body(scene):
        s.page.evaluate('() => { window.__AO_OFFICE3D_GESTURE_LOG__ = []; window.__AO_OFFICE3D_IDLE_CLOCK__ = 1800003030000; }')
        open_view(s, '3d')
        wait_3d(s, 9000)
        s.page.get_by_role('button', name='把镜头转到休息').click()
        s.page.wait_for_timeout(1500)
        # Only who sits in the lounge may doze (logic/idle.ts canIdle): at this moment of the schedule four or more of them do.
        # At one moment: who has a Zz, whose eyes are shut by what the scene did last with them, and who is there.
        seen = s.page.evaluate("""() => {
          const eyes = {};
          for (const g of window.__AO_OFFICE3D_GESTURE_LOG__) if (g.what.startsWith('eyes-')) eyes[g.id] = g.what;
          return { shut: Object.keys(eyes).filter(id => eyes[id] === 'eyes-shut'),
            zz: [...document.querySelectorAll('[data-testid=office3d-mood][data-mood=lunch]')].map(e => e.dataset.member),
            all: [...document.querySelectorAll('[data-testid=desk-tag]')].map(e => e.dataset.member) };
        }""")
        assert set(seen['zz']) <= set(seen['shut']), f'a Zz over open eyes: {seen}'
        assert len(seen['zz']) == min(6, len(seen['shut'])), f'a sleeper without a Zz: {seen}'
        assert 3 <= len(seen['shut']) < len(seen['all']), f'some sleep, some are awake: {seen}'
        # A Zz covers no other name tag, and no other Zz.
        covered = s.page.evaluate("""() => {
          const shown = q => [...document.querySelectorAll(q)].filter(e => !e.hasAttribute('data-hidden')).map(e => ({ of: e.dataset.member, r: e.getBoundingClientRect() }));
          const zz = shown('[data-testid=office3d-mood]'), tags = shown('[data-testid=desk-tag]');
          const on = (a, b) => a.r.left < b.r.right && b.r.left < a.r.right && a.r.top < b.r.bottom && b.r.top < a.r.bottom;
          return zz.flatMap((z, i) => [...tags.filter(t => t.of !== z.of && on(z, t)).map(t => `Zz of ${z.of} on the tag of ${t.of}`), ...zz.slice(i + 1).filter(o => on(z, o)).map(o => `Zz of ${z.of} on that of ${o.of}`)]);
        }""")
        assert not covered, covered
        each_theme(s, lambda theme: s.shot(scene, f'office3d-nap-{theme}-1440'))
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_GESTURE_LOG__; delete window.__AO_OFFICE3D_IDLE_CLOCK__; }')
    run_scene(s, 'office3d-nap', body, console_ok=world_404)


def scene_episodes(s):
    """WU6: a hand-over at L1 (page switch __AO_OFFICE3D_EPISODES__, 20 stand-in people): codex picks up a folder,
    carries it to qwen's desk and hands it over. Pictures only; the walk is timed by the page, not asserted."""
    def body(scene):
        close_stage(s)
        s.page.evaluate("""() => { window.__AO_OFFICE3D_LEVEL__ = 1;
          window.__AO_OFFICE3D_EPISODES__ = [{ kind: 'handoff', id: 'codex', to: 'qwen', afterMs: 4000 }]; }""")
        open_view(s, '3d')
        wait_3d(s, 2500)
        expect(tid(s, 'office3d')).to_have_attribute('data-office-level', '1')
        s.page.wait_for_timeout(4000 + 1200 + 1500 - 2500)
        s.shot(scene, 'office3d-episodes-carrying-light-1440')
        s.page.wait_for_timeout(4000)
        s.shot(scene, 'office3d-episodes-handover-light-1440')
        s.page.wait_for_timeout(9000)
        s.shot(scene, 'office3d-episodes-back-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_EPISODES__; }')
    run_scene(s, 'office3d-episodes', body, console_ok=world_404)


def scene_door(s):
    """WU6b: the door leaf swings open as somebody reaches it to go out (page switch __AO_OFFICE3D_DOOR__: gemini, who
    waits at the board beside the door, is drawn walking out 4 s after the view opens; L1, 20 stand-in people) and
    shuts when they are gone (8 s later; the stand-in then walks back, it never really left). Camera on the board (key 2),
    where the door is. Pictures only; the walk and the swing are timed by the page, not asserted."""
    def body(scene):
        close_stage(s)
        s.page.evaluate("""() => { window.__AO_OFFICE3D_LEVEL__ = 1; window.__AO_OFFICE3D_DOOR__ = [{ id: 'gemini', afterMs: 4000 }]; }""")
        open_view(s, '3d')
        wait_3d(s, 1500)
        expect(tid(s, 'office3d')).to_have_attribute('data-office-level', '1')
        wings_key_shot(s, scene, '2', 'board', 'office3d-door-shut-light-1440')
        s.page.wait_for_timeout(4000 + 3000 - 1500 - 800)
        s.shot(scene, 'office3d-door-open-light-1440')
        s.page.wait_for_timeout(8000 - 3000 + 1000)
        s.shot(scene, 'office3d-door-shut-again-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_DOOR__; }')
    run_scene(s, 'office3d-door', body, console_ok=world_404)


def facilities_open(s, minutes, idle):
    """L6 with all ten facilities, at this minute of the day and this moment of the idle schedule (page switches)."""
    close_stage(s)
    s.page.evaluate("""([minutes, idle]) => { window.__AO_OFFICE3D_LEVEL__ = 6; window.__AO_OFFICE3D_FACILITIES__ = true;
      window.__AO_OFFICE3D_CLOCK__ = minutes; window.__AO_OFFICE3D_IDLE_CLOCK__ = idle; }""", [minutes, idle])
    open_view(s, '3d')
    wait_3d(s, 2500)
    expect(tid(s, 'office3d')).to_have_attribute('data-office-level', '6')


def scene_facilities(s):
    """U8 and U10: the ten facilities at L6 with 20 stand-in people, three of whom use them (logic/routine.ts: at 15:00 a
    book, a game and the treadmill; at 12:30 two naps and a book; at 22:40 lamps on). Pictures only."""
    def body(scene):
        facilities_open(s, 900, 241290000)
        s.shot(scene, 'office3d-facilities-L6-light-1440')
        for key, zone in (('3', 'meeting'), ('4', 'lounge'), ('6', 'terrace'), ('7', 'lobby'), ('2', 'board')):
            wings_key_shot(s, scene, key, zone, f'office3d-facilities-{zone}-light-1440')
        facilities_open(s, 750, 241290000)
        s.set_theme('dark')
        s.shot(scene, 'office3d-facilities-L6-dark-1440')
        wings_key_shot(s, scene, '4', 'lounge', 'office3d-facilities-lunch-lounge-dark-1440')
        s.set_theme('light')
        wings_key_shot(s, scene, '4', 'lounge', 'office3d-facilities-lunch-lounge-light-1440')
        facilities_open(s, 1360, 657000000)
        s.shot(scene, 'office3d-facilities-L6-night-light-1440')
        wings_key_shot(s, scene, '1', 'desks', 'office3d-facilities-desks-night-light-1440')
        close_stage(s)
        s.page.evaluate("""([clock]) => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_FACILITIES__;
          window.__AO_OFFICE3D_CLOCK__ = clock; delete window.__AO_OFFICE3D_IDLE_CLOCK__; }""", [CLOCK])
    run_scene(s, 'office3d-facilities', body, console_ok=world_404)


def scene_episodes_toggle(s):
    """WU6b: reduced motion switched on while codex carries the folder over (L1, 20 stand-in people): codex is at once
    back at its place and the tag says 歇着 again; switched off after the hand-over would have ended, codex stays home.
    While carrying, codex's tag says 送文件夹 (data-errand) and has no lunch Zz chip. Pictures, plus those two checks."""
    def body(scene):
        close_stage(s)
        s.page.evaluate("""() => { window.__AO_OFFICE3D_LEVEL__ = 1;
          window.__AO_OFFICE3D_EPISODES__ = [{ kind: 'handoff', id: 'codex', to: 'qwen', afterMs: 4000 }]; }""")
        open_view(s, '3d')
        wait_3d(s, 2500)
        expect(tid(s, 'office3d')).to_have_attribute('data-office-level', '1')
        tid(s, 'office3d').focus()
        for _ in range(3):
            s.page.keyboard.press('+')
        tag = s.page.locator('[data-testid=desk-tag][data-member=codex]')
        expect(tag).to_have_attribute('data-errand', 'handoff', timeout=8000)
        expect(s.page.locator('[data-testid=office3d-mood][data-member=codex]')).to_have_count(0)
        s.page.wait_for_timeout(1500)
        s.shot(scene, 'office3d-toggle-carrying-light-1440')
        s.page.emulate_media(reduced_motion='reduce')
        expect(tag).not_to_have_attribute('data-errand', 'handoff')
        s.page.wait_for_timeout(1500)
        s.shot(scene, 'office3d-toggle-reduced-light-1440')
        s.page.wait_for_timeout(15000)
        s.page.emulate_media(reduced_motion='no-preference')
        s.page.wait_for_timeout(1500)
        s.shot(scene, 'office3d-toggle-back-on-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_EPISODES__; }')
    run_scene(s, 'office3d-episodes-toggle', body, console_ok=world_404)


def scene_wings(s):
    """U2: the new rooms drawn at every level (page switch __AO_OFFICE3D_LEVEL__, 20 stand-in people), then the
    camera on each new area. L1-L4 are what users can buy today."""
    zone_shots = {1: (('3', 'meeting', 'collab'),), 2: (('4', 'lounge', 'lounge'),), 3: (('3', 'meeting', 'meeting'),),
                  4: (('6', 'terrace', 'terrace'),),
                  6: (('3', 'meeting', 'meeting'), ('4', 'lounge', 'lounge'), ('6', 'terrace', 'terrace'),
                      ('7', 'lobby', 'lobby'), ('1', 'desks', 'desks'), ('8', 'executive', 'executive'))}
    def body(scene):
        for level in range(7):
            wings_open(s, level)
            s.shot(scene, f'office3d-wings-L{level}-light-1440')
            if level in (3, 4, 5, 6):
                s.set_theme('dark')
                s.page.wait_for_timeout(600)
                s.shot(scene, f'office3d-wings-L{level}-dark-1440')
                s.set_theme('light')
            for key, zone, name in zone_shots.get(level, ()):
                wings_key_shot(s, scene, key, zone, f'office3d-wings-L{level}-{name}-light-1440')
            if level == 6:
                s.set_theme('dark')
                wings_key_shot(s, scene, '0', 'home', 'office3d-wings-L6-home-dark-1440')
                wings_key_shot(s, scene, '6', 'terrace', 'office3d-wings-L6-terrace-dark-1440')
                s.set_theme('light')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-wings', body, console_ok=world_404)


def scene_wings_night(s):
    """U2: the terrace (L4) and the whole L6 office at 21:30, lamps and string lights on."""
    def body(scene):
        wings_open(s, 4)
        wings_key_shot(s, scene, '6', 'terrace', 'office3d-wings-L4-terrace-night-light-1440')
        wings_open(s, 6)
        s.shot(scene, 'office3d-wings-L6-night-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-wings-night', body, console_ok=world_404)


ACCESSORY_TEAM = ('gemini', 'goose', 'roo', 'codex', 'cursor', 'opencode', 'grok', 'droid', 'iflow', 'claude', 'qwen', 'kimi',
                  'copilot', 'aider', 'codebuddy', 'amp', 'crush', 'cline', 'continue', 'warp')


def accessory_looks(turn):
    """Looks for the 20 stand-in people from the keys the build draws (ASSETS.json): two turns show every head, face and
    hand key at least once. Those who stand at the board or rest in the lounge come first: they face the camera."""
    keys = json.loads((root / 'packages/ui/public/models/ASSETS.json').read_text(encoding='utf-8'))['assetKeys']
    slot = {p: [k for k in keys if k.startswith(p + '.')] for p in ('head', 'face', 'hand')}
    n = len(ACCESSORY_TEAM) * turn
    # Steps without a common divisor with the length of each list, so neighbours differ in everything.
    return [{'agentId': who, 'equipment': {'head': slot['head'][(n + i) * 5 % len(slot['head'])], 'face': slot['face'][(n + i) * 3 % len(slot['face'])],
                                           'hand': slot['hand'][(n + i) * 3 % len(slot['hand'])]}} for i, who in enumerate(ACCESSORY_TEAM)]


def scene_accessories(s, turn):
    """U12a: 20 stand-in people wearing headwear, something on the face and something in the hand (page switch
    __AO_OFFICE3D_LOOKS__, set when the page opens). Everybody at a desk has put the thing down on it."""
    def body(scene):
        wings_open(s, 2)
        # No shop means no world data, which would win over the looks set for this scene.
        expect(s.page.get_by_role('button', name='商店', exact=True)).to_have_count(0)
        s.shot(scene, f'office3d-accessories-{turn + 1}-L2-light-1440')
        for key, zone in (('2', 'board'), ('4', 'lounge'), ('1', 'desks')):
            wings_key_shot(s, scene, key, zone, f'office3d-accessories-{turn + 1}-{zone}-light-1440')
        if turn == 0:
            s.set_theme('dark')
            wings_key_shot(s, scene, '4', 'lounge', 'office3d-accessories-1-lounge-dark-1440')
            s.set_theme('light')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-accessories', body, console_ok=world_404)


def outfit_looks():
    """Looks for the 20 stand-in people: every patterned top, every hoodie and every patterned bottom at least once."""
    keys = json.loads((root / 'packages/ui/public/models/ASSETS.json').read_text(encoding='utf-8'))['assetKeys']
    kinds = ('stripe', 'dot', 'plaid', 'gradient')
    tops = [k for k in keys if k.split('.')[0] == 'top' and k.split('.')[1] in kinds]
    hoodies = [k for k in keys if k.startswith('top.hoodie.')]
    bottoms = [k for k in keys if k.split('.')[0] == 'bottom' and k.split('.')[1] in kinds]
    # Neighbours wear different kinds: a hoodie in every fifth place, the patterned tops in between.
    order = [hoodies[i // 5 % len(hoodies)] if i % 5 == 4 else tops[(i - i // 5) * 5 % len(tops)] for i in range(len(ACCESSORY_TEAM))]
    return [{'agentId': who, 'equipment': {'top': order[i], 'bottom': bottoms[i % len(bottoms)]}} for i, who in enumerate(ACCESSORY_TEAM)]


def crowd_looks():
    """All sixteen characters, the eight newest in front, and every aid with somebody."""
    names = ['female-e', 'male-e', 'female-f', 'male-f', 'worker', 'male-g', 'robot', 'alien', 'male-a', 'female-a', 'male-b', 'female-b', 'male-c', 'female-c', 'male-d', 'female-d']
    aids = {'gemini': 'wheelchair-blue', 'claude': 'cane', 'codex': 'wheelchair-coral', 'cursor': 'white-cane', 'qwen': 'wheelchair-power', 'grok': 'crutch', 'kimi': 'hearing-aid'}
    return [{'agentId': who, 'characterKey': f'character.{names[i % len(names)]}.default', **({'aid': aids[who]} if who in aids else {})} for i, who in enumerate(ACCESSORY_TEAM)]


def scene_crowd(s):
    """SW-C: every character and every aid in the office, from the usual view and close by."""
    def body(scene):
        wings_open(s, 2)
        s.shot(scene, 'office3d-crowd-L2-light-1440')
        for key, zone in (('2', 'board'), ('4', 'lounge'), ('1', 'desks')):
            wings_key_shot(s, scene, key, zone, f'office3d-crowd-{zone}-light-1440')
        s.set_theme('dark')
        wings_key_shot(s, scene, '1', 'desks', 'office3d-crowd-desks-dark-1440')
        s.set_theme('light')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-crowd', body, console_ok=world_404)


def scene_outfits(s):
    """U12b: 20 stand-in people in patterned tops and bottoms and in hoodies (page switch __AO_OFFICE3D_LOOKS__)."""
    def body(scene):
        wings_open(s, 2)
        s.shot(scene, 'office3d-outfits-L2-light-1440')
        for key, zone in (('2', 'board'), ('4', 'lounge'), ('1', 'desks')):
            wings_key_shot(s, scene, key, zone, f'office3d-outfits-{zone}-light-1440')
        s.set_theme('dark')
        wings_key_shot(s, scene, '1', 'desks', 'office3d-outfits-desks-dark-1440')
        s.set_theme('light')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'office3d-outfits', body, console_ok=world_404)


PET_KINDS = (('orange-cat', '橘猫'), ('tuxedo-cat', '黑白猫'), ('shiba', '柴犬'), ('corgi', '柯基'), ('goldfish', '金鱼缸'), ('parrot', '鹦鹉'))
GEAR = [('chair.cushion.coral', 'monitor.dual.white', 'deskset.drawers.mint'), ('chair.modern.blue', 'monitor.dual-arm.silver', 'deskset.corner.oak'),
        ('chair.ergonomic.teal', 'monitor.ultrawide.black', 'deskset.solid-wood.walnut'), ('chair.gaming.red', 'monitor.triple.black', 'deskset.standing.white')]


def gear_looks():
    """The 20 stand-in people, each with one of the four sets of chair, screens and desk."""
    return [{'agentId': who, 'equipment': dict(zip(('chair', 'monitor', 'deskset'), GEAR[i % 4]))} for i, who in enumerate(sorted(ACCESSORY_TEAM))]


def drawn(s, frames=3):
    """The page drew so many more pictures, however long that takes, and nothing of the 3D view is fading in or out any more."""
    s.page.evaluate('n => new Promise(done => { const next = () => (n-- > 0 ? requestAnimationFrame(next) : done()); next(); })', frames)
    s.page.wait_for_function("""() => document.querySelector('[data-testid=office3d]').getAnimations({ subtree: true })
      .every(a => !(a instanceof CSSTransition) || a.playState !== 'running')""")


def go_to(s, key, zone):
    """The camera sent somewhere by key, and there: the view says where it is once a move has ended."""
    tid(s, 'office3d').focus()
    s.page.keyboard.press(key)
    expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', zone)
    drawn(s)


def stands_still(s, who):
    """This member stopped walking: the name tag stayed where it is for thirty pictures."""
    s.page.wait_for_function("""who => new Promise(done => {
      const at = () => document.querySelector(`[data-testid=desk-tag][data-member="${who}"]`).style.transform;
      const was = at();
      let n = 30;
      const next = () => (at() !== was ? done(false) : n-- > 0 ? requestAnimationFrame(next) : done(true));
      next();
    })""", arg=who)


def closer(s, turns):
    """So many turns of the wheel in the middle of the 3D view."""
    box = tid(s, 'office3d').locator('canvas').bounding_box()
    for _ in range(turns):
        s.page.evaluate("""([x, y]) => document.querySelector('[data-testid=office3d] canvas').dispatchEvent(
          new WheelEvent('wheel', { deltaY: -120, clientX: x, clientY: y, bubbles: true, cancelable: true }))""",
          [box['x'] + box['width'] / 2, box['y'] + box['height'] / 2])
    drawn(s)


def turned(s, dx, dy=0):
    """The camera dragged round what it looks at."""
    box = tid(s, 'office3d').locator('canvas').bounding_box()
    x, y = box['x'] + box['width'] / 2, box['y'] + box['height'] / 2
    s.page.mouse.move(x, y)
    s.page.mouse.down()
    s.page.mouse.move(x + dx / 2, y + dy / 2, steps=4)
    s.page.mouse.move(x + dx, y + dy, steps=4)
    s.page.mouse.up()
    drawn(s, 60)  # it glides on for a while: of each picture's step 91 % is left in the next


def scene_pets(s):
    """SW-B: the six pets close by, stroked by key, and everybody's own desk (page switches __AO_OFFICE3D_PETS__ and
    __AO_OFFICE3D_LOOKS__; pets given a place stay there)."""
    def pets_open(level, pets):
        close_stage(s)
        s.page.evaluate('pets => { window.__AO_OFFICE3D_PETS__ = pets; }', pets)
        wings_open(s, level)
        expect(tid(s, 'office3d-pet-key')).to_have_count(len(pets))

    def body(scene):
        acts = ('stand', 'sit', 'lie', 'sit', 'stand', 'stand')
        for (kind, label), act in zip(PET_KINDS, acts):
            pets_open(2, [{'kind': kind, 'x': -2.4, 'z': 0.9, 'heading': 0.5, 'act': act}])
            wings_key_shot(s, scene, '4', 'lounge', f'office3d-pets-{kind}-lounge-light-1440')
            closer(s, 40)
            s.shot(scene, f'office3d-pets-{kind}-close-light-1440')
            # Stroked by key: said in words for a screen reader, shown over the pet for everybody else.
            key = tid(s, 'office3d-pet-key')
            expect(key).to_have_text('摸摸' + label)
            key.focus()
            expect(tid(s, 'office3d-pet-tag')).to_contain_text(label)
            s.page.keyboard.press('Enter')
            expect(tid(s, 'office3d-pet-said')).not_to_be_empty()
            s.page.wait_for_timeout(500)  # not for anything to be there: the picture is to show the middle of what the pet does
            s.shot(scene, f'office3d-pets-{kind}-stroked-light-1440')
            expect(tid(s, 'office3d-pet-said')).to_be_empty(timeout=5000)
        # Four that go where they like, and everybody's own desk.
        pets_open(2, ['orange-cat', 'shiba', 'goldfish', 'parrot'])
        each_theme(s, lambda theme: s.shot(scene, f'office3d-pets-gear-{theme}-1440'))
        wings_key_shot(s, scene, '1', 'desks', 'office3d-gear-desks-light-1440')
        closer(s, 14)
        each_theme(s, lambda theme: s.shot(scene, f'office3d-gear-desks-close-{theme}-1440'))
        wings_key_shot(s, scene, '4', 'lounge', 'office3d-pets-home-light-1440')
        pets_open(6, ['orange-cat', 'tuxedo-cat', 'shiba', 'corgi'])
        each_theme(s, lambda theme: s.shot(scene, f'office3d-pets-gear-L6-{theme}-1440'))
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; delete window.__AO_OFFICE3D_PETS__; }')
    run_scene(s, 'office3d-pets', body, console_ok=world_404)


def scene_pet_life(s):
    """SW-B: what pets do with people. The clock of the idle walks (page switch __AO_OFFICE3D_IDLE_CLOCK__) begins in a
    half minute in which the shiba follows codex, who gets up, walks to the coffee bar and stands there; then cursor,
    who is mad about pets (page switch __AO_OFFICE3D_PET_LOVERS__), has them around. Pictures only."""
    def life(scene, switches):
        close_stage(s)
        s.page.evaluate('v => { Object.assign(window, v); }', switches)
        wings_open(s, 2)

    def near_the_bar():
        go_to(s, '5', 'shop')
        closer(s, 3)

    def body(scene):
        life(scene, {'__AO_OFFICE3D_TEAM__': 8, '__AO_OFFICE3D_PETS__': ['shiba'], '__AO_OFFICE3D_IDLE_CLOCK__': 1800030240000})
        near_the_bar()
        for n in range(1, 8):
            s.shot(scene, f'office3d-pet-follow-{n}-light-1440')
            s.page.wait_for_timeout(700)  # a film: the time between two pictures of it
        stands_still(s, 'codex')
        s.shot(scene, 'office3d-pet-follow-there-light-1440')
        # The same from the side and in a full office: no name tag hangs before the shiba.
        turned(s, 260)
        s.shot(scene, 'office3d-pet-follow-turned-light-1440')
        life(scene, {'__AO_OFFICE3D_TEAM__': 20, '__AO_OFFICE3D_PETS__': ['orange-cat', 'corgi', 'shiba', 'tuxedo-cat'], '__AO_OFFICE3D_IDLE_CLOCK__': 1800031500000})
        s.shot(scene, 'office3d-pet-company-home-light-1440')
        for key, zone in (('1', 'desks'), ('4', 'lounge'), ('5', 'shop')):
            go_to(s, key, zone)
            s.shot(scene, f'office3d-pet-company-{key}-light-1440')
        life(scene, {'__AO_OFFICE3D_TEAM__': 8, '__AO_OFFICE3D_IDLE_CLOCK__': 1800030240000, '__AO_OFFICE3D_PET_LOVERS__': ['cursor', 'codex']})
        near_the_bar()
        for n in range(1, 7):
            s.shot(scene, f'office3d-pet-lover-{n}-light-1440')
            s.page.wait_for_timeout(1200)  # a film, as above
        close_stage(s)
        s.page.evaluate('() => { for (const k of ["LEVEL", "PETS", "IDLE_CLOCK", "PET_LOVERS"]) delete window[`__AO_OFFICE3D_${k}__`]; }')
    run_scene(s, 'office3d-pet-life', body, console_ok=world_404)


def scene_pets_bought(s):
    """SW-B: a pet bought with the treasury in the shop is in the office at once, and there again after a reload. 「去看看」
    goes to it. With all six everybody is out: four that walk, and the tank and the stand, which stay where they are
    on every day (page switch __AO_OFFICE3D_IDLE_CLOCK__); the shop says how that goes. Payday brings
    them round the members who were paid."""
    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-pets', 'salaries': [
            {'taskId': f'pets-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-pets'}
            for n in range(1200)]})
        s.pump()
        open_3d(s)
        expect(tid(s, 'office3d-pet-key')).to_have_count(0)
        tid(s, 'office3d-shop-btn').click()
        for tab, item in (('room', 'room.open-plan'), ('room', 'room.lounge'), ('facility', 'facility.pet-corner'), ('pet', 'pet.corgi')):
            tid(s, 'shop-tab-' + tab).click()
            row = s.page.locator(f'[data-testid=shop-item][data-item-id="{item}"]')
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            expect(row.get_by_test_id('shop-result')).to_be_visible()
            s.pump()
        expect(tid(s, 'office3d-pet-key')).to_have_count(1)
        drawn(s)
        each_theme(s, lambda theme: s.shot(scene, f'shop-pet-bought-{theme}-1440'))
        tid(s, 'shop-result-see').click()
        expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'free')
        expect(tid(s, 'office3d-pet-said')).to_contain_text('柯基')
        drawn(s)
        s.shot(scene, 'shop-pet-see-light-1440')
        # In a view this narrow the shop made room for the pet.
        expect(tid(s, 'shop-panel')).to_have_count(0)
        tid(s, 'office3d-shop-btn').click()
        tid(s, 'shop-tab-pet').click()
        for kind in ('goldfish', 'orange-cat', 'tuxedo-cat', 'shiba', 'parrot'):
            row = s.page.locator(f'[data-testid=shop-item][data-item-id="pet.{kind}"]')
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            expect(row.get_by_test_id('shop-result')).to_be_visible()
            s.pump()
        expect(tid(s, 'office3d-pet-key')).to_have_count(6)
        # On every row but the last, which has it in the thanks.
        expect(tid(s, 'shop-see')).to_have_count(5)
        roster = tid(s, 'shop-pet-roster')
        expect(roster).to_contain_text('金鱼缸、鹦鹉一直摆在办公室里，不用换班。')
        expect(roster).to_contain_text('会走动的宠物一次最多出来 4 只，再多的每天轮流休息；新买的当天先出来。')
        expect(roster).not_to_contain_text('今天轮到休息')
        roster.scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'shop-pet-roster-{theme}-1440'))
        s.size(900, 720)
        roster.scroll_into_view_if_needed()
        each_theme(s, lambda theme: s.shot(scene, f'shop-pet-roster-{theme}-900'))
        s.size(1440, 900)
        s.page.get_by_role('button', name='关闭商店').click()
        now = s.page.evaluate('Date.now()')
        for day in range(3):
            close_stage(s)
            s.page.evaluate('c => { window.__AO_OFFICE3D_IDLE_CLOCK__ = c; }', now + day * 86400000)
            open_3d(s)
            expect(tid(s, 'office3d-pet-key')).to_have_count(6)
            for kind in ('goldfish', 'parrot'):
                expect(s.page.locator(f'[data-testid=office3d-pet-key][data-pet="{kind}"]')).to_have_count(1)
            go_to(s, '4', 'lounge')
            s.shot(scene, f'office3d-pets-day-{day + 1}-light-1440')
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_IDLE_CLOCK__; }')
        # A small team, so that the lap is plain to see: gemini stands at the board, claude sits at the desk.
        close_stage(s)
        s.page.evaluate('() => { window.__AO_OFFICE3D_TEAM__ = 3; }')
        open_3d(s)
        for who, zone in (('gemini', ('2', 'board')), ('claude', ('1', 'desks'))):
            go_to(s, *zone)
            closer(s, 4)
            s.world.call('POST', '/__fixture/pay', {'runId': f'run-lap-{who}', 'salaries': [
                {'taskId': f'lap-{who}', 'agentId': who, 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-pets'}]})
            s.pump()
            for n in range(1, 17):
                s.page.wait_for_timeout(400)  # a film, as above
                s.shot(scene, f'office3d-pets-payday-{who}-{n:02}-light-1440')
        expect(tid(s, 'office3d-pet-key')).to_have_count(6)
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        open_3d(s)
        expect(tid(s, 'office3d-pet-key')).to_have_count(6)
    run_scene(s, 'pets-bought', body, allow=[('POST', '/api/world/purchases')])


def scene_executive_desk(s):
    """SW-B: a member with an executive office (page switch __AO_ORG_FIXTURE__ = 'demo') buys a desk from their own
    wallet and puts it to use: it stands in that office, in place of the large one. All four desks, one after another."""
    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-desk', 'salaries': [
            {'taskId': f'desk-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-desk'}
            for n in range(200)]})
        s.pump()
        wings_open(s, 6)
        wings_key_shot(s, scene, '8', 'executive', 'executive-desk-before-light-1440')
        turned(s, 230)
        closer(s, 8)
        s.shot(scene, 'executive-desk-before-side-light-1440')
        for item in ('drawers', 'corner', 'solid-wood', 'standing'):
            tid(s, 'office3d-shop-btn').click()
            tid(s, 'shop-tab-gear').click()
            tid(s, 'shop-member-select').select_option('claude')
            row = s.page.locator(f'[data-testid=shop-item][data-item-id="gear.deskset.{item}"]')
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            row.get_by_test_id('shop-equip-now').click()
            expect(row.get_by_test_id('shop-result')).to_contain_text('已经用上了')
            s.pump()
            s.page.get_by_role('button', name='关闭商店').click()
            go_to(s, '0', 'home')
            wings_key_shot(s, scene, '8', 'executive', f'executive-desk-{item}-light-1440')
            # From the other side, past the bookcase.
            turned(s, 230)
            closer(s, 8)
            s.shot(scene, f'executive-desk-{item}-side-light-1440')
        close_stage(s)
        s.page.evaluate('() => { delete window.__AO_OFFICE3D_LEVEL__; }')
    run_scene(s, 'executive-desk', body, allow=[('POST', '/api/world/purchases'), ('PUT', '/api/world/members/')])


def tri_shot(s, scene, name):
    """T1: capture light, dark, and dark-grayscale (<name>-light.png, <name>-dark.png, <name>-gray.png)."""
    s.set_theme('light')
    drawn(s)
    s.shot(scene, f'{name}-light')
    s.set_theme('dark')
    drawn(s)
    s.shot(scene, f'{name}-dark')
    grey = s.page.add_style_tag(content='html { filter: grayscale(1); }')
    drawn(s)
    s.shot(scene, f'{name}-gray')
    grey.evaluate('e => e.remove()')
    s.set_theme('light')


def scene_t1_gallery(s, advice, browser):
    """T1: complete small-world visual acceptance gallery (light / dark / dark-grayscale for every scene):
    7 office levels (L0-L6), crowded 20-person L6, all 8 shop tabs + sets, arrange decor panel,
    member 3D card & profile panel, milestone book, pet '去看看', nap / meeting / tea actions,
    narrow 1024x768 viewport, and close-ups of meeting-table & bookcase-open."""
    def body(scene):
        # 1. All 7 expansion levels (L0-L6) panoramas + full 20-person L6 with all facilities.
        for level in range(7):
            close_stage(s)
            s.page.evaluate(f'() => {{ window.__AO_OFFICE3D_LEVEL__ = {level}; delete window.__AO_OFFICE3D_FACILITIES__; }}')
            open_view(s, '3d')
            wait_3d(s, 1200)
            expect(tid(s, 'office3d')).to_have_attribute('data-office-level', str(level))
            tri_shot(s, scene, f'level-{level}')

        close_stage(s)
        s.page.evaluate('() => { window.__AO_OFFICE3D_LEVEL__ = 6; window.__AO_OFFICE3D_FACILITIES__ = true; }')
        open_view(s, '3d')
        wait_3d(s, 1200)
        expect(tid(s, 'office3d')).to_have_attribute('data-office-level', '6')
        tri_shot(s, scene, 'full-20')

        # 2. Narrow screen (1024x768) 3D office.
        s.size(1024, 768)
        drawn(s)
        tri_shot(s, scene, 'narrow-1024')
        s.size(1440, 900)

        # 3. Anthropomorphic actions: nap pods (12:30 lounge), meeting room (L6 meeting zone), tea room (lounge/tea).
        facilities_open(s, 750, 241290000)
        go_to(s, '4', 'lounge')
        tri_shot(s, scene, 'action-nap')

        facilities_open(s, 900, 241290000)
        go_to(s, '3', 'meeting')
        tri_shot(s, scene, 'action-meeting')

        facilities_open(s, 900, 241290000)
        go_to(s, '4', 'lounge')
        tri_shot(s, scene, 'action-tea')

        close_stage(s)
        s.page.evaluate("""([clock]) => {
            delete window.__AO_OFFICE3D_LEVEL__;
            delete window.__AO_OFFICE3D_FACILITIES__;
            delete window.__AO_OFFICE3D_IDLE_CLOCK__;
            window.__AO_OFFICE3D_CLOCK__ = clock;
        }""", [CLOCK])

        # 4. Fund the world so all shop tabs, sets, decor, pets, milestones, and furniture close-ups are live.
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-t1', 'salaries': [
            {'taskId': f't1-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '小世界验收截图', 'sessionId': 'session-t1'}
            for n in range(600)]})
        s.pump()
        open_3d(s)

        # 5. Shop: every category tab + sets view.
        tid(s, 'office3d-shop-btn').click()
        expect(tid(s, 'shop-panel')).to_be_visible()
        for tab in ('character', 'apparel', 'gear', 'furniture', 'decor', 'room', 'facility', 'pet'):
            tid(s, f'shop-tab-{tab}').click()
            expect(tid(s, f'shop-tab-{tab}')).to_have_attribute('aria-selected', 'true')
            tri_shot(s, scene, f'shop-{tab}')
        tid(s, 'shop-view-sets').click()
        expect(tid(s, 'shop-set').first).to_be_visible()
        tri_shot(s, scene, 'shop-sets')
        tid(s, 'shop-view-tabs').click()

        # 6. Buy prerequisites + decor + pet + meeting-table + bookcase-open for remaining scenes.
        def buy_in_shop(tab, item_id):
            tid(s, f'shop-tab-{tab}').click()
            tid(s, 'shop-search').fill('')
            row = s.page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')
            if not row.count():
                # Virtualized list: filter by item name from catalog.
                cat = s.world.call('GET', '/api/world/catalog')['items']
                name = next(i['name'] for i in cat if i['id'] == item_id)
                tid(s, 'shop-search').fill(name)
                row = s.page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')
            expect(row).to_be_visible()
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            expect(row.get_by_test_id('shop-result')).to_be_visible()
            s.pump()
            row.get_by_test_id('shop-result-ok').click()

        for tab, item_id in (
            ('room', 'room.open-plan'),
            ('room', 'room.lounge'),
            ('room', 'room.meeting-room'),
            ('facility', 'facility.pet-corner'),
            ('decor', 'decor.floor.tile'),
            ('decor', 'decor.wall.mint'),
            ('pet', 'pet.corgi'),
        ):
            buy_in_shop(tab, item_id)

        # 7. Pet "去看看" (shop-see on owned pet).
        tid(s, 'shop-tab-pet').click()
        tid(s, 'shop-search').fill('')
        corgi_row = s.page.locator('[data-testid=shop-item][data-item-id="pet.corgi"]')
        corgi_row.get_by_test_id('shop-see').click()
        expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'free')
        expect(tid(s, 'office3d-pet-said')).to_contain_text('柯基')
        tri_shot(s, scene, 'pet-see')

        # 8. Arrange decor panel.
        if tid(s, 'shop-panel').count():
            s.page.get_by_role('button', name='关闭商店').click()
        tid(s, 'office3d-arrange-btn').click()
        arrange = tid(s, 'office3d-arrange')
        expect(arrange).to_be_visible()
        arrange.get_by_role('tab', name='装修').click()
        tile = tid(s, 'office3d-decor-floor').locator('[data-decor-item="decor.floor.tile"]')
        tile.click()
        expect(tile).to_have_attribute('aria-pressed', 'true')
        s.pump()
        tri_shot(s, scene, 'arrange-decor')
        s.page.get_by_role('button', name='关闭布置').click()

        # 9. Close-ups of meeting-table & bookcase-open (camera guided by 「看看摆哪」, then real placed model).
        for slug, item_id, label in (
            ('closeup-meeting-table', 'furniture.meeting-table', '会议长桌'),
            ('closeup-bookcase-open', 'furniture.bookcase-open', '开放书架'),
        ):
            tid(s, 'office3d-reset-view').click()
            expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'home')
            tid(s, 'office3d-shop-btn').click()
            tid(s, 'shop-tab-furniture').click()
            tid(s, 'shop-search').fill(label)
            row = s.page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')
            expect(row).to_be_visible()
            row.get_by_test_id('shop-try').click()
            expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'free')
            row.get_by_test_id('shop-buy').click()
            row.get_by_test_id('shop-confirm-buy').click()
            expect(row.get_by_test_id('shop-result')).to_be_visible()
            s.pump()
            row.get_by_test_id('shop-result-ok').click()
            s.page.get_by_role('button', name='关闭商店').click()
            tid(s, 'office3d-arrange-btn').click()
            arrange = tid(s, 'office3d-arrange')
            expect(arrange).to_be_visible()
            if arrange.get_by_role('tab', name='家具').count():
                arrange.get_by_role('tab', name='家具').click()
            piece = tid(s, 'office3d-arrange-piece').filter(has_text=label).first
            expect(piece).to_be_visible()
            piece.get_by_role('button', name='摆上', exact=True).click()
            expect(piece).to_have_attribute('data-state', 'placed')
            s.page.get_by_role('button', name='关闭布置').click()
            closer(s, 10)
            tri_shot(s, scene, slug)
            tid(s, 'office3d-arrange-btn').click()
            arrange = tid(s, 'office3d-arrange')
            if arrange.get_by_role('tab', name='家具').count():
                arrange.get_by_role('tab', name='家具').click()
            tid(s, 'office3d-arrange-piece').filter(has_text=label).first.get_by_role('button', name='收回仓库').click()
            s.page.get_by_role('button', name='关闭布置').click()

        # 10. Member 3D card & member profile panel.
        tid(s, 'office3d-reset-view').click()
        expect(tid(s, 'office3d')).to_have_attribute('data-camera-zone', 'home')
        key = s.page.locator('[data-testid=office3d-member-key][data-member=claude]')
        key.focus()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'office3d-card')).to_be_visible()
        tri_shot(s, scene, 'member-card')
        s.page.keyboard.press('Escape')
        expect(tid(s, 'office3d-card')).to_have_count(0)

        open_profile(s, 'claude', 'form')
        # The banner of the milestones reached on the way: 「还有 N 个。」 in one piece, never 「个。」 alone on the last line.
        banner = tid(s, 'milestone-banner')
        if banner.count():
            banner_last_line(s, scene)
            rest = banner.locator('p > span')
            lines = rest.evaluate_all('els => els.map(e => [e.textContent, e.getClientRects().length])')
            scene['banner_rest'] = lines
            assert all(n == 1 for _, n in lines) and (lines or '还有' not in banner.inner_text()), (banner.inner_text(), lines)
        tri_shot(s, scene, 'member-profile')
        close_profile(s)

        # 11. Milestone book.
        tid(s, 'topbar-milestones').click()
        expect(tid(s, 'milestone-record')).to_be_visible()
        tri_shot(s, scene, 'milestone-book')
        s.page.keyboard.press('Escape')
        expect(tid(s, 'milestone-record')).to_have_count(0)
        close_stage(s)

    run_scene(s, 't1-world-gallery', body, allow=[('POST', '/api/world/purchases'), ('PUT', '/api/world/layout/'), ('DELETE', '/api/world/layout/')])


def scene_org_colours(s):
    """The colours of a position say their names without being pointed at, at both widths, none cut; the chosen one has a tick."""
    def body(scene):
        open_org(s)
        tid(s, 'org-position-pos.staff').click()
        colours = s.page.get_by_role('group', name='职位颜色')
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            colours.scroll_into_view_if_needed()
            seen = colours.get_by_role('button').evaluate_all("""els => els.map(e => { const r = e.getBoundingClientRect(), g = e.parentElement.getBoundingClientRect(), words = document.createRange(); words.selectNodeContents(e); const t = words.getBoundingClientRect();
              return { name: e.innerText.trim(), h: r.height, whole: t.left >= r.left && t.right <= r.right && t.height < r.height && r.left >= g.left - 0.5 && r.right <= g.right + 0.5, ticks: e.querySelectorAll('[data-chosen]').length, chosen: e.ariaPressed === 'true' }; })""")
            assert len(seen) == 11 and len({c['name'] for c in seen}) == 11 and all(c['name'] and c['whole'] and c['h'] >= 24 for c in seen), seen
            assert [c['ticks'] for c in seen] == [int(c['chosen']) for c in seen] and sum(c['ticks'] for c in seen) == 1, seen
            three_looks(s, scene, f'settings-org-colours-{width}')
        s.size(1440, 900)
        close_org(s)
    run_scene(s, 'settings-org-colours', body)


def scene_milestone_days(s):
    """The day on a reached badge is one line of its card, whole, in this year and in another (a card is 105px wide inside)."""
    def body(scene):
        year = int(COUNTS['today'][:4])
        days = [(year - 1, 12, 28), (year, 1, 1), (year, 12, 20), (year - 1, 1, 1), (year + 1, 12, 28)]

        def dated(route):
            answer = route.fetch(url=s.world.base + '/api/world')
            world = answer.json()
            company = [m for m in world['milestones'] if m['agentId'] is None]
            assert len(company) >= len(days), f'{len(company)} milestones reached'
            for m, (y, mo, d) in zip(company, days):
                m['achievedAt'] = int(time.mktime((y, mo, d, 12, 0, 0, 0, 0, -1)) * 1000)
            route.fulfill(response=answer, json=world)
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-days', 'salaries': [
            {'taskId': f'days-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-days'} for n in range(600)]})
        s.page.route(s.kernel.url + 'api/world', dated)
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        s.page.locator('[data-kernel-status=connected]').wait_for()
        tid(s, 'topbar-milestones').click()
        wall = tid(s, 'milestone-company')
        expect(wall.locator('[data-reached=true]').first).to_be_visible()
        notes = wall.locator('[data-reached=true]').evaluate_all("""els => els.map(li => { const e = [...li.querySelectorAll('span')].at(-1), r = document.createRange(); r.selectNodeContents(e);
          const card = li.firstElementChild, style = getComputedStyle(card), box = card.getBoundingClientRect(), text = r.getBoundingClientRect();
          return { text: e.textContent, lines: new Set([...r.getClientRects()].map(x => Math.round(x.top))).size, width: Math.round(text.width * 10) / 10,
            room: Math.round((card.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)) * 10) / 10, inside: text.left >= box.left && text.right <= box.right }; })""")
        scene['days'] = notes
        print('milestone-days', json.dumps(notes, ensure_ascii=False))
        for text in (f'{year - 1}/12/28 得到', '1月1日得到', '12月20日得到', f'{year - 1}/1/1 得到', f'{year + 1}/12/28 得到'):
            assert text in [n['text'] for n in notes], f'{text} is on no card: {notes}'
        for n in notes:
            assert n['lines'] == 1 and n['inside'] and n['width'] <= n['room'], f'the day does not fit: {n}'
        three_looks(s, scene, 'milestone-days')
        s.page.keyboard.press('Escape')
        expect(tid(s, 'milestone-record')).to_have_count(0)
        s.page.unroute(s.kernel.url + 'api/world')
    run_scene(s, 'milestone-days', body)


# Where the keyboard is, as it is drawn: the element with the focus (or what stands for it: the name tag of a member, the
# box around the search of 换装), the ring around it, and the pixels of the ring against what is right inside and outside of it.
FOCUS_AT = """() => {
  const a = document.activeElement;
  if (!a || a === document.body) return null;
  const clear = (c) => /^rgba\\(.*, 0\\)$/.test(c) || c === 'transparent';
  const outlined = (e) => { const c = getComputedStyle(e); return c.outlineStyle !== 'none' && parseFloat(c.outlineWidth) > 0 && !clear(c.outlineColor); };
  const tag = a.closest('[data-testid=office3d-member-key]') && document.querySelector('.o3d-tag[data-focused]');
  const on = tag || [a, a.closest('.o3d-wardrobe__search')].find((e) => e && outlined(e)) || a;
  const c = getComputedStyle(on), r = on.getBoundingClientRect();
  // A name tag draws its ring as shadows: surface up to 2px, the ring up to 4px (both 4px further out on a chosen one).
  const ring = tag ? { width: 2, offset: tag.matches('[data-selected]') ? 4 : 2, style: 'solid' }
    : outlined(on) ? { width: parseFloat(c.outlineWidth), offset: parseFloat(c.outlineOffset), style: c.outlineStyle } : null;
  return { name: (a.getAttribute('aria-label') || a.labels?.[0]?.innerText || a.innerText || a.title || a.tagName).trim().replace(/\\s+/g, ' ').slice(0, 24),
    chosen: ['aria-pressed', 'aria-selected', 'aria-checked', 'aria-current'].some((k) => a.getAttribute(k) === 'true') || !!tag?.matches('[data-selected]'),
    visible: a.matches(':focus-visible'), ring, x: r.x, y: r.y, w: r.width, h: r.height };
}"""
RING_PIXELS = """async ([png, at]) => {
  const img = new Image(); img.src = 'data:image/png;base64,' + png; await img.decode();
  const c = document.createElement('canvas'); c.width = img.width; c.height = img.height;
  const g = c.getContext('2d', { willReadFrequently: true }); g.drawImage(img, 0, 0);
  const px = (x, y) => (x < 0 || y < 0 || x >= c.width || y >= c.height ? null : [...g.getImageData(Math.floor(x), Math.floor(y), 1, 1).data.slice(0, 3)]);
  const line = (v) => { const s = v / 255; return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; };
  const lum = (p) => 0.2126 * line(p[0]) + 0.7152 * line(p[1]) + 0.0722 * line(p[2]);
  const ratio = (a, b) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);
  const grey = (p) => { const v = Math.round(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]); return [v, v, v]; };
  const probe = document.createElement('i'); probe.style.color = 'var(--ao-focus-ring)'; document.body.append(probe);
  const blue = getComputedStyle(probe).color.match(/\\d+/g).slice(0, 3).map(Number); probe.remove();
  const want = getComputedStyle(document.documentElement).filter.includes('grayscale') ? grey(blue) : blue;
  const far = (p) => Math.max(...p.map((v, i) => Math.abs(v - want[i])));
  const { x, y, w, h, ring } = at, mid = ring.offset + ring.width / 2;
  const sides = { top: (o, f) => [x + w * f, y - o], bottom: (o, f) => [x + w * f, y + h + o], left: (o, f) => [x - o, y + h * f], right: (o, f) => [x + w + o, y + h * f] };
  const mark = (values) => Math.round([...values].sort((a, b) => a - b)[Math.floor(values.length / 2)] * 100) / 100;
  const out = {};
  for (const [side, point] of Object.entries(sides)) {
    const seen = [];
    for (const f of [0.35, 0.5, 0.65]) {
      const line = [-1, -0.5, 0, 0.5, 1].map((d) => px(...point(mid + d, f))).filter(Boolean).sort((a, b) => far(a) - far(b))[0];
      // Right beside the ring. The pixel between two colours is a mix of both when an edge is not on a whole pixel: of the
      // first two pixels on each side, the one that is less of a mix.
      const beside = (from, to) => [0.5, 1, 1.5, 2].map((d) => px(...point(from + to * d, f))).filter(Boolean).sort((a, b) => far(b) - far(a))[0];
      const near = beside(ring.offset, -1), beyond = beside(ring.offset + ring.width, 1);
      if (line && near && beyond && far(line) <= 40) seen.push({ in: ratio(line, near), out: ratio(line, beyond), greyIn: ratio(grey(line), grey(near)), greyOut: ratio(grey(line), grey(beyond)) });
    }
    if (seen.length >= 2) out[side] = Object.fromEntries(['in', 'out', 'greyIn', 'greyOut'].map((k) => [k, mark(seen.map((s) => s[k]))]));
  }
  return out;
}"""


def banner_last_line(s, scene):
    """The milestone banner, when it is up: a last line of one or two characters (「西。」, 「个。」) reads as a slip."""
    banner = tid(s, 'milestone-banner')
    if not banner.count():
        return
    widths = banner.locator('p').evaluate("""(p) => {
      const range = document.createRange(), em = parseFloat(getComputedStyle(p).fontSize), lines = {}; range.selectNodeContents(p);
      for (const r of range.getClientRects()) { const l = lines[Math.round(r.top)] ??= [r.left, r.right]; l[0] = Math.min(l[0], r.left); l[1] = Math.max(l[1], r.right); }
      return Object.keys(lines).map(Number).sort((a, b) => a - b).map((t) => Math.round((lines[t][1] - lines[t][0]) / em * 10) / 10);
    }""")
    scene.setdefault('banner_lines_em', []).append(widths)
    assert len(widths) == 1 or widths[-1] >= 3, (banner.inner_text(), widths)


def scene_focus_walk(s):
    """The keyboard goes through the toolbar of the 3D view, a member's card, 换装, 布置, the shop and the editor of a position
    with its colours. At every step there is a ring of 2px or more, seen on three sides or more (the edge of a list may cut
    one), >= 3:1 against what is right inside and right outside of it, in colour and in grey; pictures in focus/."""
    steps, folder = [], out / 'focus'
    folder.mkdir(exist_ok=True)

    def step(part, look, n):
        at = s.page.evaluate(FOCUS_AT)
        if at is None:
            return None
        # A field taller than what was left of the list is only shown as far as its caret: here the whole of it is looked at.
        s.page.evaluate("() => document.activeElement.scrollIntoView({ block: 'nearest', inline: 'nearest' })")
        s.page.wait_for_timeout(180)  # the edges of buttons change colour for 160 ms
        at = s.page.evaluate(FOCUS_AT)
        vp = s.page.viewport_size
        left, top = max(0, min(at['x'] - 60, vp['width'] - 420)), max(0, min(at['y'] + at['h'] / 2 - 80, vp['height'] - 160))
        file = f'{part}-{look}-{n:02d}.png'
        s.page.screenshot(path=str(folder / file), clip={'x': left, 'y': top, 'width': max(420, min(at['w'] + 120, vp['width'] - left)), 'height': 160})
        sides = s.page.evaluate(RING_PIXELS, [base64.b64encode(s.page.screenshot()).decode(), at]) if at['ring'] else {}
        steps.append({'file': file, 'part': part, 'look': look, **at, 'sides': sides})
        return at

    def walk(part, look, inside, most):
        """Tab from where the keyboard is until it leaves `inside`."""
        seen = 0
        s.page.evaluate('() => { window.__AO_WALKED__ = new Set(); }')  # a panel keeps the keyboard: it comes round again
        while seen < most and s.page.evaluate('() => !window.__AO_WALKED__.has(document.activeElement) && !!window.__AO_WALKED__.add(document.activeElement)') and s.page.evaluate('q => !!document.activeElement?.closest(q)', inside):
            seen += 1
            step(part, look, seen)
            s.page.keyboard.press('Tab')
        assert seen, f'the keyboard was never in {part}'

    def start(locator):
        """The keyboard on it as after a Tab."""
        locator.focus()
        s.page.keyboard.press('Shift+Tab')
        locator.focus()

    def key(text, part, look, n):
        s.page.keyboard.press(text)
        step(part, look, n)

    def body(scene):
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-focus', 'salaries': [
            {'taskId': f'focus-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-focus'} for n in range(600)]})
        free = [i for i in s.world.call('GET', '/api/world/catalog')['items'] if i['category'] == 'furniture'
                and not any(i.get(k) for k in ('retired', 'reward', 'availability', 'requires'))]
        names = [i['name'] for i in free[:2]]
        for n, item in enumerate(free[:2]):
            s.world.call('POST', '/api/world/purchases', {'itemId': item['id'], 'payer': {'kind': 'treasury'}, 'requestId': f'focus_item_{n}'})
        s.pump()
        for look in ('light', 'dark', 'gray', 'lightgray'):
            s.set_theme('light' if look.startswith('light') else 'dark')
            grey = s.page.add_style_tag(content='html { filter: grayscale(1); }') if 'gray' in look else None
            open_3d(s)
            start(tid(s, 'office3d').locator('.o3d-toolbar button:not(:disabled)').first)
            walk('toolbar', look, '.o3d-toolbar', 30)
            # A member: the ring is around the name tag, then also around the tag of who is chosen.
            member = s.page.locator('[data-testid=office3d-member-key][data-member=codex]')
            start(member)
            step('tag', look, 1)
            s.page.keyboard.press('Enter')
            expect(tid(s, 'office3d-card')).to_be_visible()
            start(tid(s, 'office3d-card').locator('button:not(:disabled)').first)
            walk('card', look, '[data-testid=office3d-card]', 20)
            member.focus()
            step('tag', look, 2)
            tid(s, 'office3d-card').get_by_role('button', name='关闭名片').click()
            # 换装: its search, the filters, the icon tabs and the grid.
            tid(s, 'office3d-wardrobe-btn').click()
            expect(tid(s, 'wardrobe-panel')).to_be_visible()
            start(tid(s, 'wardrobe-panel').locator('button:not(:disabled)').first)
            walk('wardrobe', look, '[data-testid=wardrobe-panel]', 20)
            s.page.get_by_role('button', name='关闭换装').click()
            # 布置: a row, and the same row chosen.
            tid(s, 'office3d-arrange-btn').click()
            expect(tid(s, 'office3d-arrange')).to_be_visible()
            piece = s.page.locator('[data-testid=office3d-arrange-piece][data-state=placed]')
            if not piece.count():
                tid(s, 'office3d-arrange-piece').filter(has_text=names[0]).get_by_role('button', name='摆上', exact=True).click()
                expect(piece.first.locator('.o3d-grid-item__pick')).to_have_attribute('aria-pressed', 'true')  # what was put down is chosen
                piece.first.locator('.o3d-grid-item__pick').press('Enter')
            row = piece.first.locator('.o3d-grid-item__pick')
            start(row)
            step('arrange', look, 1)
            key('Enter', 'arrange', look, 2)
            expect(row).to_have_attribute('aria-pressed', 'true')
            key('Tab', 'arrange', look, 3)
            s.page.get_by_role('button', name='关闭布置').click()
            tid(s, 'office3d-shop-btn').click()
            expect(tid(s, 'shop-panel')).to_be_visible()
            start(tid(s, 'shop-panel').locator('button:not(:disabled)').first)
            walk('shop', look, '[data-testid=shop-panel]', 16)
            s.page.get_by_role('button', name='关闭商店').click()
            close_stage(s)
            open_org(s)
            tid(s, 'org-position-pos.staff').click()
            start(tid(s, 'org-position-name'))
            walk('position', look, '[data-testid=org-position-editor]', 60)
            colour = s.page.get_by_role('group', name='职位颜色').get_by_role('button')
            start(colour.first)
            walk('colour', look, '[aria-label=职位颜色]', 11)
            close_org(s)
            if grey:
                grey.evaluate('e => e.remove()')
        s.set_theme('light')
        scene['focus'] = steps
        poor, least = [], {}
        for at in steps:
            values = [v for side in at['sides'].values() for v in side.values()]
            where = f"{at['file']} {at['name']}"
            if not at['ring'] or at['ring']['width'] < 2 or at['ring']['style'] != 'solid':
                poor.append(f"{where}: ring {at['ring']}")
            elif len(at['sides']) < 3 or min(values) < 3:
                poor.append(f"{where}: {json.dumps(at['sides'])}")
            if values:
                k = (at['part'], at['look'])
                least[k] = min(least.get(k, 99), min(values))
        for (part, look), ratio in least.items():
            print(f'focus-walk {part} {look}: {sum(1 for at in steps if (at["part"], at["look"]) == (part, look))} steps, least {ratio}')
        assert not poor, f'{len(poor)} of {len(steps)} steps: ' + ' | '.join(poor)
    run_scene(s, 'focus-walk', body, allow=[('PUT', '/api/world/layout/')])


# ── run ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

failed = False
kernels, world, pages, worlds = [], None, [], []
def scene_swsel_chosen(s):
    """SWSEL: every chosen toggle/radio/tab in office3d has a measurable checkmark shape (::before), none on unselected
    siblings, no height growth or text clipping, and >= 3:1 contrast in both light and dark themes at 1440 and 1024."""
    MEASURE_JS = """(els) => {
      const parseRgba = (str) => {
        const m = String(str || '').match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)(?:,\\s*([\\d.]+))?\\)/);
        if (!m) return [0, 0, 0, 0];
        return [Number(m[1]), Number(m[2]), Number(m[3]), m[4] === undefined ? 1 : Number(m[4])];
      };
      const over = (fg, bg) => {
        const a = fg[3];
        return [
          Math.round(fg[0] * a + bg[0] * (1 - a)),
          Math.round(fg[1] * a + bg[1] * (1 - a)),
          Math.round(fg[2] * a + bg[2] * (1 - a)),
          1,
        ];
      };
      const lum = ([r, g, b]) => {
        const c = (v) => { const s = v / 255; return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4); };
        return 0.2126 * c(r) + 0.7152 * c(g) + 0.0722 * c(b);
      };
      const ratio = (a, b) => {
        const la = lum(a), lb = lum(b);
        return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
      };
      const effectiveBg = (el) => {
        const chain = [];
        for (let cur = el; cur; cur = cur.parentElement) {
          const rgba = parseRgba(getComputedStyle(cur).backgroundColor);
          if (rgba[3] > 0) chain.push(rgba);
          if (rgba[3] >= 0.999) break;
        }
        let acc = [255, 255, 255, 1];
        for (let i = chain.length - 1; i >= 0; i--) acc = over(chain[i], acc);
        return acc;
      };
      return els.map((el) => {
        const cs = getComputedStyle(el);
        const bef = getComputedStyle(el, '::before');
        const r = el.getBoundingClientRect();
        const chosen = el.getAttribute('aria-pressed') === 'true'
          || el.getAttribute('aria-checked') === 'true'
          || el.getAttribute('aria-selected') === 'true';
        const bg = effectiveBg(el);
        const fg = over(parseRgba(bef.borderRightColor), bg);
        return {
          text: (el.textContent || '').trim(),
          chosen,
          content: bef.content,
          bw: parseFloat(bef.width) || 0,
          bh: parseFloat(bef.height) || 0,
          h: Math.round(r.height * 10) / 10,
          w: Math.round(r.width * 10) / 10,
          scrollW: el.scrollWidth,
          clientW: el.clientWidth,
          contrast: Math.round(ratio(fg, bg) * 100) / 100,
          whiteSpace: cs.whiteSpace,
        };
      });
    }"""

    def check_group(locator, label, max_height=30.0):
        rows = locator.evaluate_all(MEASURE_JS)
        assert rows, f'{label}: no buttons found'
        chosen_rows = [r for r in rows if r['chosen']]
        other_rows = [r for r in rows if not r['chosen']]
        assert chosen_rows, f'{label}: expected at least one chosen button, got {rows}'
        assert other_rows, f'{label}: expected at least one unselected button, got {rows}'
        base_h = max(r['h'] for r in other_rows)
        for r in chosen_rows:
            assert r['content'] not in ('none', 'normal', ''), f"{label} ({r['text']}): missing ::before content ({r})"
            assert r['bw'] > 0 and r['bh'] > 0, f"{label} ({r['text']}): ::before has zero size ({r})"
            assert r['h'] <= base_h + 0.5 and r['h'] <= max_height, f"{label} ({r['text']}): height grew {r['h']} vs {base_h} ({r})"
            assert r['scrollW'] <= r['clientW'] + 1, f"{label} ({r['text']}): text clipped scrollW={r['scrollW']} clientW={r['clientW']}"
            assert r['contrast'] >= 3.0, f"{label} ({r['text']}): contrast {r['contrast']} < 3.0"
        for r in other_rows:
            assert r['content'] in ('none', 'normal'), f"{label} ({r['text']}): unselected button unexpectedly has ::before ({r})"
        return chosen_rows

    def shot_triplet(scene, name):
        s.set_theme('light')
        s.shot(scene, f'{name}-light-1440')
        s.set_theme('dark')
        s.shot(scene, f'{name}-dark-1440')
        grey = s.page.add_style_tag(content='html { filter: grayscale(1); }')
        s.page.wait_for_timeout(150)
        s.shot(scene, f'{name}-dark-gray-1440')
        grey.evaluate('e => e.remove()')
        s.size(1024, 768)
        s.shot(scene, f'{name}-dark-1024')
        s.size(1440, 900)
        s.set_theme('light')

    def body(scene):
        # Fund treasury so we can buy the longest-named decor items (floor & wall).
        s.world.call('POST', '/__fixture/pay', {'runId': 'run-swsel', 'salaries': [
            {'taskId': f'swsel-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '核对接口', 'sessionId': 'session-swsel'}
            for n in range(120)]})
        catalog = s.world.call('GET', '/api/world/catalog')['items']
        buyable = lambda slot: [i for i in catalog if i.get('category') == 'decor' and i.get('decorSlot') == slot
                                and not i.get('retired') and not i.get('reward') and not i.get('availability') and not i.get('requires')]
        longest_floor = max(buyable('floor'), key=lambda i: len(i['name']))
        longest_wall = max(buyable('wall'), key=lambda i: len(i['name']))
        for idx, item in enumerate((longest_floor, longest_wall)):
            bought = s.world.call('POST', '/api/world/purchases', {'itemId': item['id'], 'payer': {'kind': 'treasury'}, 'requestId': f'swsel_decor_{idx}_{len(item["id"])}'})
            s.world.call('PUT', f"/api/world/layout/decor/{item['decorSlot']}", {'ownedId': bought['owned']['id'], 'revision': layout_revision(s)})
        s.world.call('PATCH', '/api/world/members/claude', {'habit': '咖啡控'})
        s.pump()
        s.page.reload()
        connect(s.page, s.kernel.tmp)
        s.page.locator('[data-kernel-status=connected]').wait_for()

        open_3d(s)
        contrasts = {}

        # 1) 布置办公室 -> 装修 (longest decor names selected) + 布置页签
        tid(s, 'office3d-arrange-btn').click()
        expect(tid(s, 'office3d-arrange')).to_be_visible()
        tid(s, 'office3d-arrange').get_by_role('tab', name='装修').click()
        expect(tid(s, 'office3d-decor-floor')).to_be_visible()
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            for theme in THEMES:
                s.set_theme(theme)
                contrasts[f'decor-floor-{theme}-{width}'] = check_group(tid(s, 'office3d-decor-floor').locator('.o3d-decor-choices .o3d-btn'), f'decor-floor-{theme}-{width}')
                contrasts[f'decor-wall-{theme}-{width}'] = check_group(tid(s, 'office3d-decor-wall').locator('.o3d-decor-choices .o3d-btn'), f'decor-wall-{theme}-{width}')
                contrasts[f'arrange-tabs-{theme}-{width}'] = check_group(tid(s, 'office3d-arrange').locator('.o3d-shop-tabs [role=tab]'), f'arrange-tabs-{theme}-{width}')
        s.size(1440, 900)
        shot_triplet(scene, 'swsel-decor')
        s.page.get_by_role('button', name='关闭布置').click()
        expect(tid(s, 'office3d-arrange')).to_have_count(0)

        # 2) 成员名片 -> 小习惯 (longest habit name '咖啡控' already selected)
        s.page.locator('[data-testid=office3d-member-key][data-member=claude]').focus()
        s.page.keyboard.press('Enter')
        expect(tid(s, 'office3d-card')).to_be_visible()
        tid(s, 'habit-edit').click()
        habit_btns = tid(s, 'office3d-card').locator('.o3d-habit__choices .o3d-btn')
        expect(habit_btns.first).to_have_attribute('aria-pressed', 'true')
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            for theme in THEMES:
                s.set_theme(theme)
                contrasts[f'habit-{theme}-{width}'] = check_group(habit_btns, f'habit-{theme}-{width}')
        s.size(1440, 900)
        shot_triplet(scene, 'swsel-habit')
        s.page.get_by_role('button', name='关闭名片').click()
        expect(tid(s, 'office3d-card')).to_have_count(0)

        # 3) 商店筛选 (tabs, view toggle, groups, filters)
        tid(s, 'office3d-shop-btn').click()
        expect(tid(s, 'shop-panel')).to_be_visible()
        tid(s, 'shop-filters-toggle').click()
        expect(tid(s, 'shop-filters')).to_be_visible()
        tid(s, 'shop-filter-affordable').click()
        expect(tid(s, 'shop-filter-affordable')).to_have_attribute('aria-pressed', 'true')
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            for theme in THEMES:
                s.set_theme(theme)
                contrasts[f'shop-tabs-{theme}-{width}'] = check_group(tid(s, 'shop-panel').locator('.o3d-shop-tabs [role=tab]'), f'shop-tabs-{theme}-{width}')
                contrasts[f'shop-groups-{theme}-{width}'] = check_group(tid(s, 'shop-panel').locator('.o3d-shop-body > .o3d-shop-groups .o3d-btn'), f'shop-groups-{theme}-{width}')
                contrasts[f'shop-filters-{theme}-{width}'] = check_group(tid(s, 'shop-filters').locator('.o3d-btn'), f'shop-filters-{theme}-{width}')
        s.size(1440, 900)
        shot_triplet(scene, 'swsel-shop')
        s.page.get_by_role('button', name='关闭商店').click()
        expect(tid(s, 'shop-panel')).to_have_count(0)

        # 4) 换装 (filter pill + vertical tabs)
        tid(s, 'office3d-wardrobe-btn').click()
        expect(tid(s, 'wardrobe-panel')).to_be_visible()
        for width, height in PANEL_WIDTHS:
            s.size(width, height)
            for theme in THEMES:
                s.set_theme(theme)
                contrasts[f'wardrobe-filters-{theme}-{width}'] = check_group(tid(s, 'wardrobe-panel').locator('.o3d-wardrobe__filters button'), f'wardrobe-filters-{theme}-{width}', max_height=26.0)
                contrasts[f'wardrobe-tabs-{theme}-{width}'] = check_group(tid(s, 'wardrobe-panel').locator('.o3d-wardrobe__tab'), f'wardrobe-tabs-{theme}-{width}', max_height=46.0)
        s.size(1440, 900)
        shot_triplet(scene, 'swsel-wardrobe')
        s.page.get_by_role('button', name='关闭换装').click()
        expect(tid(s, 'wardrobe-panel')).to_have_count(0)
        close_stage(s)
        scene['swsel_contrasts'] = {k: [{'text': r['text'], 'contrast': r['contrast'], 'h': r['h']} for r in v] for k, v in contrasts.items()}
        note('swsel-chosen decor=' + longest_floor['name'] + '/' + longest_wall['name'])
    run_scene(s, 'swsel-chosen', body, allow=[('PATCH', '/api/world/members/')])


with sync_playwright() as api:
    browser = api.chromium.launch(channel='chrome', headless=True,
                                  args=['--disable-background-networking', '--enable-unsafe-swiftshader'])
    report['browser_version'] = browser.version
    try:
        advice = Kernel('ADVICE'); kernels.append(advice)
        clock = f'window.__AO_OFFICE3D_CLOCK__ = {CLOCK};'
        # Prefer the Rust kernel's real `/api/world` routes for all scenes that do not require
        # synthetic treasury funding or on-demand payroll injection; keep `ui-screenshots-world.mts`
        # only for the 5 funded/payroll scenes (ledger, shop, arrange-panel, payroll-toast, milestone-banner).
        real_world_scenes = (
            scene_matrix, scene_wallet, scene_profile, scene_rename, scene_palette, scene_settings,
            scene_roster, scene_floating, scene_wardrobe, scene_exit_confirmation,
        )
        funded_world_scenes = (scene_ledger, scene_shop, scene_arrange, scene_payroll, scene_milestone, scene_furniture)
        funded_scene_names = {'ledger', 'shop', 'arrange-panel', 'payroll-toast', 'milestone-banner', 'office3d-furniture'}
        main = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'real-world-20')
        pages.append(main)
        for scene in real_world_scenes:
            scene(main)
        main.close()
        if not only or (only & funded_scene_names):
            world = World()
            funded = Shots(browser, advice, world, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'funded-world-20')
            pages.append(funded)
            for scene in funded_world_scenes:
                scene(funded)
            funded.close()
        if not only or 'arrange-layout' in only:
            rearranged = World(); worlds.append(rearranged)
            lay = Shots(browser, advice, rearranged, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'arrange-layout'); pages.append(lay)
            scene_layout(lay)
            lay.close()
        if not only or 'shop-tabs' in only:
            stocked = World(); worlds.append(stocked)
            shelf = Shots(browser, advice, stocked, clock + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'shop-tabs'); pages.append(shelf)
            scene_shop_tabs(shelf)
            shelf.close()

        if not only or 'wardrobe-grid' in only:
            closet = World(); worlds.append(closet)
            dressed = Shots(browser, advice, closet, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'wardrobe-grid'); pages.append(dressed)
            scene_wardrobe_grid(dressed)
            dressed.close()

        if not only or 'shop-try' in only:
            looking = World(); worlds.append(looking)
            tried = Shots(browser, advice, looking, clock + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'shop-try'); pages.append(tried)
            scene_shop_try(tried)
            tried.close()

        if not only or 'shop-find' in only:
            shelves = World(sets=True); worlds.append(shelves)
            found = Shots(browser, advice, shelves, clock + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'shop-find'); pages.append(found)
            scene_shop_find(found)
            found.close()

        # First: it wants the organization as after an upgrade, and leaves it so.
        if not only or 'settings-org-transfer' in only:
            bare = Shots(browser, advice, None, clock, 'org-transfer'); pages.append(bare)
            scene_org_transfer(bare)
            bare.close()
        if not only or 'settings-org-real' in only:
            bare = Shots(browser, advice, None, clock, 'org-real'); pages.append(bare)
            scene_org_real(bare)
            bare.close()
        if not only or 'settings-org' in only:
            org = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'demo';", 'org'); pages.append(org)
            scene_org(org)
            org.close()
        if not only or 'settings-org-chart' in only:
            org = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'demo';", 'org-chart'); pages.append(org)
            scene_org_chart(org)
            org.close()
        if not only or 'settings-org-titles' in only:
            org = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'titles';", 'org-titles'); pages.append(org)
            scene_org_titles(org)
            org.close()
        if not only or 'settings-org-refused' in only:
            org = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'refusing';", 'org-refused'); pages.append(org)
            scene_org_refused(org)
            org.close()
        if not only or 'office3d-empty' in only:
            empty = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 0;', 'empty'); pages.append(empty)
            scene_room(empty, 'office3d-empty', fallback=False)
            empty.close()
        if not only or 'office3d-fallback' in only:
            flat = Shots(browser, advice, None, clock + NO_WEBGL + 'window.__AO_OFFICE3D_TEAM__ = 8;', 'no-webgl'); pages.append(flat)
            scene_room(flat, 'office3d-fallback', fallback=True)
            flat.close()
        if not only or 'office3d-decor' in only:
            for hour, minutes in (('day', CLOCK), ('evening', 1230)):
                dc = Shots(browser, advice, None, f'window.__AO_OFFICE3D_CLOCK__ = {minutes};window.__AO_OFFICE3D_TEAM__ = 12;', 'decor-' + hour); pages.append(dc)
                scene_decor(dc, hour)
                dc.close()
        if not only or 'office3d-levels' in only:
            lv = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'levels'); pages.append(lv)
            scene_levels(lv)
            lv.close()
        if not only or 'office3d-badges' in only:
            places = dict(EVERY_BADGE, **{a: (f'pos_{i:016x}', name, 'gray') for i, (a, name) in
                                          enumerate((('kimi', '实习生'), ('qwen', '救火队长'), ('goose', '文档管家'), ('aider', '审稿人')))})
            org = org_with(places)
            for m in org['members']:
                m['badge'] = 'gray'
            bd = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 12;', 'badges', org=org); pages.append(bd)
            scene_badges(bd)
            bd.close()
            worn = list(places.values())
            for one, other in zip(worn[::2], worn[1::2] + worn[:1]):
                org = org_with({'gemini': one, 'goose': other})
                bd = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 12;', 'badges-close', org=org); pages.append(bd)
                scene_badges_close(bd, [one[0].replace('.', '-'), other[0].replace('.', '-')])
                bd.close()
        if not only or 'org-badge-places' in only:
            own = [(f'pos_{i:016x}', name, badge) for i, (name, badge) in enumerate((('实习生', 'red'), ('救火队长', 'green'), ('文档管家', 'blue'), ('审稿人', 'amber')))]
            built = [EVERY_BADGE[a] for a in ('claude', 'codex', 'gemini')]
            others = ('opencode', 'cursor', 'kimi', 'qwen', 'goose', 'aider')
            last = ('pos_00000000000000ff', '气氛组组长', 'purple')
            for held, first, rest in (('built-in', built, [('pos.manager', '', ''), ('pos.staff', '', ''), *own]), ('own', own[:3], [*built, own[3]]),
                                      ('many', [last, ('pos.manager', '', ''), own[0]], [])):
                org = org_with({**dict(zip(AGENTS.split(','), first)), **dict(zip(others, rest))})
                if held == 'many':
                    like = next(p for p in org['positions'] if p['id'] == own[0][0])
                    org['positions'] += [{**like, 'id': f'pos_{i:016x}', 'name': f'职位 {i}', 'badgeShape': 6 + i, 'sortOrder': 10 + i} for i in range(1, 15)]
                    for one in (*org['positions'], *org['members']):
                        if last[1] in (one.get('name'), one.get('positionName')):
                            one['badgeShape'] = 21  # the first one of the second round
                bp = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 12;', 'badge-places-' + held, org=org); pages.append(bp)
                scene_badge_places(bp, held)
                bp.close()
        if not only or 'plan-long-position' in only:
            long = {a: ('pos_00000000000000aa', '跨部门质量保障负责总监', 'teal') for a in AGENTS.split(',')}
            pl = Shots(browser, advice, None, clock, 'plan-long-position', org=org_with(long)); pages.append(pl)
            scene_plan_titles(pl)
            pl.close()
        for name, extra in (('office3d-positions', ''), ('office3d-positions-list', NO_WEBGL)):
            if not only or name in only:
                pos = Shots(browser, advice, None, clock + extra + "window.__AO_OFFICE3D_TEAM__ = 8;window.__AO_ORG_FIXTURE__ = 'demo';", name)
                pages.append(pos)
                scene_positions(pos, broken=bool(extra))
                pos.close()
        if not only or 'org-members' in only:
            om = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'demo';", 'org-members'); pages.append(om)
            scene_org_members(om)
            om.close()
        if not only or only & {'member-growth', 'member-habit-held'}:
            grown = World(); worlds.append(grown)
            gr = Shots(browser, advice, grown, clock + "window.__AO_ORG_FIXTURE__ = 'titles';", 'member-growth'); pages.append(gr)
            scene_growth(gr)
            scene_habit_held(gr)
            gr.close()
        if not only or 'office3d-episodes' in only:
            ep = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'episodes'); pages.append(ep)
            scene_episodes(ep)
            ep.close()
        if not only or 'office3d-door' in only:
            dr = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'door'); pages.append(dr)
            scene_door(dr)
            dr.close()
        if not only or 'office3d-episodes-toggle' in only:
            tg = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'episodes-toggle'); pages.append(tg)
            scene_episodes_toggle(tg)
            tg.close()
        if not only or 'office3d-facilities' in only:
            fac = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'facilities'); pages.append(fac)
            scene_facilities(fac)
            fac.close()
        if not only or 'office3d-wings' in only:
            wg = Shots(browser, advice, None, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'wings'); pages.append(wg)
            scene_wings(wg)
            wg.close()
            nt = Shots(browser, advice, None, 'window.__AO_OFFICE3D_CLOCK__ = 1290;window.__AO_OFFICE3D_TEAM__ = 20;', 'wings-night'); pages.append(nt)
            scene_wings_night(nt)
            nt.close()
        if not only or 'office3d-accessories' in only:
            for turn in (0, 1):
                looks = json.dumps(accessory_looks(turn))
                ac = Shots(browser, advice, 'off', clock + f'window.__AO_OFFICE3D_TEAM__ = 20;window.__AO_OFFICE3D_LOOKS__ = {looks};', f'accessories-{turn + 1}')
                pages.append(ac)
                scene_accessories(ac, turn)
                ac.close()
        if not only or 'office3d-outfits' in only:
            of = Shots(browser, advice, 'off', clock + f'window.__AO_OFFICE3D_TEAM__ = 20;window.__AO_OFFICE3D_LOOKS__ = {json.dumps(outfit_looks())};', 'outfits'); pages.append(of)
            scene_outfits(of)
            of.close()
        if not only or 'office3d-crowd' in only:
            cr = Shots(browser, advice, 'off', clock + f'window.__AO_OFFICE3D_TEAM__ = 20;window.__AO_OFFICE3D_LOOKS__ = {json.dumps(crowd_looks())};', 'crowd'); pages.append(cr)
            scene_crowd(cr)
            cr.close()
        if not only or 'office3d-pets' in only:
            pt = Shots(browser, advice, 'off', clock + f'window.__AO_OFFICE3D_TEAM__ = 20;window.__AO_OFFICE3D_LOOKS__ = {json.dumps(gear_looks())};', 'pets')
            pages.append(pt)
            scene_pets(pt)
            pt.close()
        if not only or 'office3d-pet-life' in only:
            lf = Shots(browser, advice, 'off', clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'pet-life'); pages.append(lf)
            scene_pet_life(lf)
            lf.close()
        if not only or 'pets-bought' in only:
            keeper = World(); worlds.append(keeper)
            kept = Shots(browser, advice, keeper, clock + 'window.__AO_OFFICE3D_TEAM__ = 20;', 'pets-bought'); pages.append(kept)
            scene_pets_bought(kept)
            kept.close()
        if not only or 'executive-desk' in only:
            boss = World(); worlds.append(boss)
            ex = Shots(browser, advice, boss, clock + "window.__AO_OFFICE3D_TEAM__ = 8;window.__AO_ORG_FIXTURE__ = 'demo';", 'executive-desk'); pages.append(ex)
            scene_executive_desk(ex)
            ex.close()
        if not only or 'office3d-states' in only or 'office3d-gestures' in only:
            states = Kernel('STATES'); kernels.append(states)
        if not only or 'office3d-gestures' in only:
            ge = Shots(browser, states, None, clock, 'gestures'); pages.append(ge)
            scene_gestures(ge)
            ge.close()
        if not only or 'office3d-nap' in only:
            crowd = Kernel('CROWD'); kernels.append(crowd)
            np = Shots(browser, crowd, None, 'window.__AO_OFFICE3D_CLOCK__ = 750;', 'nap'); pages.append(np)
            scene_nap(np)
            np.close()
        if not only or 'office3d-states' in only:
            st = Shots(browser, states, None, clock, 'states'); pages.append(st)
            scene_states(st)
            st.close()
        if not only or 'settings-org-colours' in only:
            org = Shots(browser, advice, None, clock + "window.__AO_ORG_FIXTURE__ = 'demo';", 'org-colours'); pages.append(org)
            scene_org_colours(org)
            org.close()
        if not only or 'milestone-days' in only:
            dated_world = World(); worlds.append(dated_world)
            md = Shots(browser, advice, dated_world, clock + fixed_day(), 'milestone-days'); pages.append(md)
            scene_milestone_days(md)
            md.close()
        if not only or 'focus-walk' in only:
            walked = World(); worlds.append(walked)
            fw = Shots(browser, advice, walked, clock + fixed_day() + "window.__AO_OFFICE3D_TEAM__ = 8;window.__AO_ORG_FIXTURE__ = 'demo';", 'focus-walk'); pages.append(fw)
            scene_focus_walk(fw)
            fw.close()
        if 't1-world-gallery' in only:
            gallery_world = World(sets=True); worlds.append(gallery_world)
            gl = Shots(browser, advice, gallery_world, clock + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 20;', 't1-world-gallery'); pages.append(gl)
            scene_t1_gallery(gl, advice, browser)
            gl.close()
        if 'swsel-chosen' in only:
            swsel_world = World(sets=True); worlds.append(swsel_world)
            swsel_page = Shots(browser, advice, swsel_world, clock + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 12;', 'swsel-chosen'); pages.append(swsel_page)
            scene_swsel_chosen(swsel_page)
            swsel_page.close()
    except Exception as e:
        failed = True
        report['error'] = ''.join(traceback.format_exception(type(e), e, e.__traceback__))[-3000:]
        note('ERROR ' + report['error'])
    finally:
        for p in pages:
            try:
                p.context.close()
            except Exception:
                pass
        browser.close()
        for k in kernels:
            k.close()
        if world:
            world.close()
        for w in worlds:
            w.close()

for p in pages:
    for kind, text, url in p.console:
        log_lines.append(f'{p.name} console.{kind}: {text} {url}')
failed = failed or any(not s['ok'] for s in report['scenes'])
report['ok'] = not failed
report['seconds'] = round(time.monotonic() - started, 1)
(out / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
(out / 'console.log').write_text('\n'.join(log_lines) + '\n', encoding='utf-8')
note(f"{len(report['shots'])} pictures, {sum(1 for s in report['scenes'] if s['ok'])}/{len(report['scenes'])} scenes passed")
sys.exit(1 if failed else 0)
