"""Real Chrome, production UI, isolated kernel; no model calls. Usage: python3 scripts/verify-consent-browser.py OUT

The panel 工作区命令 (settings, 模型路由): nothing lets a command run but a press that was meant for 「允许执行」. In this order:
  1. Every button sends the decision it says, for its own set, with the hash of what is shown, once: while the answer is
     out every button is off, and more presses send nothing.
  2. For every state of a set and every button, and every way it can end: what is under the pointer afterwards, printed as
     a table (OUT/table.md). It is never 「允许执行」 after any other button, and a second press there, or 6 px beside it, allows nothing. The
     browser is told that the second press is a new one (a click count of 1), as it is after half a second.
  3. The same by keyboard: the focus is never put on 「允许执行」, and Enter, Space or a key held down allow nothing.
  4. 「允许执行」 has a column of its own, in every state and at every width.
  5. Where the page brings 「允许执行」 under a resting pointer all the same (scrolled, by mouse or by touch), the press is
     not taken and the panel says why; after the pointer has been elsewhere, it is.
  6. A damaged record: the panel says that it cannot be allowed and the way out, and the way out works.
  7. The state of a set is a word, and every word has a contrast of 4.5 or more, in both themes, printed.
  8. The page moves, or the commands change, under a hand that was on its way or rests; and where not all of the commands
     were seen, the first press only asks (consent_press_checks.py).
  9. A finger or a mouse that presses on and on, and a page that stands still between two presses (consent_tap_checks.py).
The page's clock is Playwright's: how long something has been to be seen before a press is set here, never waited for. Only
the last part has a page of its own on the browser's clock.
"""
import hashlib, json, os, shutil, socket, sqlite3, subprocess, sys, tempfile
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
from types import SimpleNamespace
from browser_session import STOP_ON_STDIN, connect, slowed, still, stop_fixture
from consent_press_checks import SEEN, check_presses, check_sources
from consent_tap_checks import check_taps
from playwright.sync_api import expect, sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)

ALLOW, REFUSE, REVOKE, REFRESH = '允许执行', '不执行', '撤销', '刷新'
WORD = {'pending': '等你确认', 'approved': '已允许执行', 'refused': '已选择不执行'}
SOURCE, ORIGIN = 'package.json', 'package.json 里的 scripts'
# What a set can be when the user comes to it: its status, and what is wrong with it.
STATES = {'等你确认': ('pending', ''), '已允许执行': ('approved', ''), '已选择不执行': ('refused', ''),
          '等你确认，有看不见的字符': ('pending', 'hidden'), '等你确认，记录坏了': ('pending', 'damaged'),
          '已允许执行，记录坏了': ('approved', 'damaged')}
PANEL = '[data-testid=workspace-commands-panel]'

# The button at a place, '' where there is none; 「允许执行」 with the number of its set. A disabled one counts: it is there.
AT = """([x, y]) => {
  const names = ['允许执行', '不执行', '撤销', '刷新'];
  const at = document.elementsFromPoint(x, y).map((e) => e.closest('button')).find((b) => b && names.includes(b.textContent.trim()));
  const byBox = [...document.querySelectorAll('[data-testid=workspace-commands-panel] button')].find((b) => {
    const r = b.getBoundingClientRect(); return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom; });
  const b = at ?? byBox, name = b?.textContent.trim() ?? '';
  return name === '允许执行' ? name + /node t(\\d)/.exec(b.closest('[data-testid=workspace-command-set]').textContent)[1] : name;
}"""
FOCUS = "() => { const e = document.activeElement; return e.localName === 'button' ? e.textContent.trim() : e.dataset.testid ?? e.localName; }"
CONTRAST = """(panel) => {
  const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (text) => { c.clearRect(0, 0, 1, 1); c.fillStyle = text; c.fillRect(0, 0, 1, 1); const d = c.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const over = (a, b) => [0, 1, 2].map((i) => a[i] * a[3] + b[i] * (1 - a[3]));
  const lum = (v) => { const [r, g, b] = v.map((x) => { x /= 255; return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const found = {};
  for (const el of document.querySelectorAll(panel + ' *')) {
    const text = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data).join('').trim();
    if (!text || el.closest(':disabled')) continue;
    const layers = [];
    for (let p = el; p; p = p.parentElement) { const bg = rgba(getComputedStyle(p).backgroundColor); if (bg[3]) layers.push(bg); if (bg[3] === 1) break; }
    let back = [255, 255, 255];
    for (const layer of layers.reverse()) back = over(layer, back);
    const [a, b] = [lum(over(rgba(getComputedStyle(el).color), back)), lum(back)];
    found[text.slice(0, 12)] = Math.round((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) * 100) / 100;
  }
  return found;
}"""


def digest(key, commands):
    text = json.dumps(['agentoffice-workspace-commands/v1', key, SOURCE, [[c['name'], c['command']] for c in commands]],
                      ensure_ascii=False, separators=(',', ':'))
    return hashlib.sha256(text.encode()).hexdigest()


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                             'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN], cwd=root, env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    browser = slowed(api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking']))
    page = browser.new_page(viewport={'width': 1440, 'height': 1300}, locale='zh-CN', has_touch=True)
    page.clock.install()
    page.set_default_timeout(12000)
    errors, sent, lists = [], [], []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    is_list = lambda r: '/api/workspace-commands?' in r.url
    is_change = lambda r: '/api/workspace-commands/' in r.url

    def saw(request):
        if is_list(request):
            lists.append(request.url)
        elif is_change(request):
            body = json.loads(request.post_data) if request.post_data else None
            sent.append((request.method, urlsplit(request.url).path.removeprefix('/api/workspace-commands/'), body))
    page.on('request', saw)
    db_file = Path(tmp) / '.agenthub' / 'history.db'

    def db(sql, args=()):
        conn = sqlite3.connect(db_file, timeout=20)
        try:
            with conn:
                return conn.execute(sql, args).fetchall()
        finally:
            conn.close()

    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-routing').click()
        panel = page.locator(PANEL)
        expect(panel).to_contain_text('还没有遇到需要确认的命令')
        key = parse_qs(urlsplit(lists[-1]).query)['workspacePath'][0]
        refresh = panel.get_by_role('button', name=REFRESH, exact=True)
        sets = panel.get_by_test_id('workspace-command-set')
        one = lambda i: sets.filter(has_text=f'node t{i}.js')
        button = lambda i, name: refresh if name == REFRESH else one(i).get_by_role('button', name=name, exact=True)

        def put(i, status, flaw=''):
            commands = [{'name': 'test', 'command': f'node t{i}.js' + ('\u200b' if flaw == 'hidden' else '')}]
            shown = [{'name': 'test', 'command': f'node t{i}.js --other'}] if flaw == 'damaged' else commands
            db('INSERT INTO workspace_command_approvals (id,workspace_key,content_hash,source,origin,commands_json,status,created_at,decided_at)'
               ' VALUES (?,?,?,?,?,?,?,?,?)', (f'r{i}', key, digest(key, commands), SOURCE, ORIGIN, json.dumps(shown, ensure_ascii=False),
                                                status, 1000 - i, None if status == 'pending' else 5))

        def idle():
            """No answer is out and the list is drawn: 「刷新」 and every 「撤销」 can be pressed."""
            page.wait_for_function("(p) => { const b = [...document.querySelectorAll(p + ' button')]; return b.every((x) => !x.disabled || x.textContent.trim() === '允许执行'); }", arg=PANEL)
            still(page, PANEL, PANEL + ' > :last-child')

        def away():
            """The pointer goes where nothing is, so that the next press starts afresh."""
            page.mouse.move(3, 3); page.mouse.move(5, 5)

        def seed(*rows):
            db('DELETE FROM workspace_command_approvals')
            for i, row in enumerate(rows):
                put(i, *row)
            with page.expect_response(is_list):
                refresh.click()
            expect(sets).to_have_count(len(rows)); idle()
            for i, row in enumerate(rows):
                expect(one(i)).to_contain_text(WORD[row[0]])
            away(); page.clock.run_for(2 * SEEN); sent.clear()

        status = lambda: dict(db('SELECT id, status FROM workspace_command_approvals'))
        allowed = lambda: {i for i, s in status().items() if s == 'approved'}
        approvals = lambda: [s for s in sent if s[2] and s[2]['decision'] == 'approve']

        def centre(where):
            """Where to press it. It has been there to be seen by then, also when the page had to be scrolled."""
            where.scroll_into_view_if_needed(); page.clock.run_for(2 * SEEN)
            box = where.bounding_box()
            return box['x'] + box['width'] / 2, box['y'] + box['height'] / 2

        def press(x, y):
            page.mouse.move(x, y); page.mouse.down(click_count=1); page.mouse.up(click_count=1)

        def settle():
            """Whatever the presses so far have sent is answered: a request made after them has come back."""
            idle()
            page.evaluate("() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))")
            idle()

        def tab_to(where, landed=True):
            """The focus goes there as a user moves it, by Tab."""
            where.focus(); page.keyboard.press('Shift+Tab'); page.keyboard.press('Tab')
            if landed:
                expect(where).to_be_focused()

        # 1. Every button sends what it says, once.
        says = {ALLOW: ('POST', 'approve', 'approved'), REFUSE: ('POST', 'refuse', 'refused'), REVOKE: ('DELETE', None, None)}
        for name, (method, decision, end) in says.items():
            for how in ('mouse', 'Enter', 'Space', 'touch'):
                seed(('pending',), ('pending',))
                held = []
                hold = lambda route: held.append(route)
                page.route('**/api/workspace-commands/**', hold)
                x, y = centre(button(1, name))
                with page.expect_request(is_change):
                    if how == 'mouse':
                        press(x, y)
                    elif how == 'touch':
                        page.touchscreen.tap(x, y)
                    else:
                        tab_to(button(1, name)); page.keyboard.press(how)
                states = panel.locator('[data-testid=workspace-command-set] button')
                expect(states.locator('visible=true')).to_have_count(6)
                for b in states.all():
                    expect(b).to_be_disabled()
                for _ in range(2):
                    press(x, y); page.keyboard.press('Enter')
                page.unroute('**/api/workspace-commands/**', hold)
                assert len(held) == 1, f'{name} by {how}: {len(held)} requests while the first was out'
                with page.expect_response(is_list):
                    held[0].continue_()
                settle()
                path = 'r1' if decision is None else 'r1/decision'
                body = None if decision is None else {'decision': decision, 'contentHash': digest(key, [{'name': 'test', 'command': 'node t1.js'}])}
                assert sent == [(method, path, body)], f'{name} by {how} sent {sent}'
                assert status() == {'r0': 'pending', **({'r1': end} if end else {})}, status()
        print('PASS each button sends the decision it says, once, and all are off until it is answered', flush=True)

        # 2 and 3. Every state x every button x every ending; then again without moving the hand.
        def changed_meanwhile():
            later = [{'name': 'test', 'command': 'node t1.js --later'}]
            db('UPDATE workspace_command_approvals SET content_hash = ?, commands_json = ? WHERE id = ?', (digest(key, later), json.dumps(later), 'r1'))

        def arrive():
            put(9, 'pending'); db("UPDATE workspace_command_approvals SET created_at = 9000 WHERE id = 'r9'")

        def leave():
            db("DELETE FROM workspace_command_approvals WHERE id = 'r0'")

        drop = lambda route: route.abort()
        fail = lambda pattern: (lambda: page.route(pattern, drop), lambda: page.unroute(pattern, drop))
        nothing = (lambda: None, lambda: None)
        ENDS = {'照常': nothing, '记录刚变过（409）': (changed_meanwhile, lambda: None), '请求没有送到': fail('**/api/workspace-commands/**'),
                '重新读取失败': fail('**/api/workspace-commands?*'), '同时来了一组新的': (arrive, lambda: None),
                '上面一组同时没有了': (leave, lambda: None)}
        table = []

        def cell(state, name, ending, how):
            """One press on a button of the middle one of three sets, and what comes after it."""
            seed(('pending',), STATES[state], ('pending',))
            before = allowed()
            target = button(1, name)
            start, stop = ENDS[ending]
            x, y = centre(target)
            start()
            over = page.expect_event('requestfinished' if ending != '重新读取失败' else 'requestfailed', is_list)
            with over:
                if how == 'mouse':
                    press(x, y)
                else:
                    tab_to(target); page.keyboard.press(how)
            settle()
            what = f'{state} / {name} / {ending} / {how}'
            first, now = list(sent), allowed()
            if name != ALLOW:
                assert not approvals() and now <= before, f'{what}: the press itself: {first}'
            under = None
            if how == 'mouse':
                near = [page.evaluate(AT, [x + dx, y + dy]) for dx, dy in ((0, 0), (6, 0), (-6, 0), (0, 6), (0, -6))]
                under = near[0]
                allow = {n for n in near if n.startswith(ALLOW)}
                # After 「允许执行」 itself, all in one column: its own again when nothing came of it or the list could not be read again, or, when something else
                # took away the set above, that of the next set. The press below is not taken there.
                fine = set()
                if name == ALLOW and (now <= before or ending == '重新读取失败'):
                    fine.add(ALLOW + '1')
                if name == ALLOW and ending == '上面一组同时没有了':
                    fine.add(ALLOW + '2')
                assert allow <= fine, f'{what}: 「{ALLOW}」 is where that button was: {near}'
                under = {ALLOW + '1': ALLOW + '（同一组的）', ALLOW + '2': ALLOW + '（另一组的，再点不收）'}.get(under, under)
                again = [lambda d=d: press(x + d[0], y + d[1]) for d in ((0, 0), (6, 0), (0, 6), (-6, -6))]
            else:
                under = page.evaluate(FOCUS)
                assert name == ALLOW or under != ALLOW, f'{what}: the focus went to 「{ALLOW}」'
                again = [lambda: page.keyboard.press(how)] * 3 + [lambda: [page.keyboard.down(how) for _ in range(8)], lambda: page.keyboard.up(how)]
            stop()
            for step in again:
                step(); settle()
            mine = {'r1'} if name == ALLOW else set()
            assert allowed() <= before | mine, f'{what}: again, without going anywhere: {allowed()} is allowed, {sent}'
            assert all(s[1] == 'r1/decision' for s in approvals()) and (name == ALLOW or not approvals()), f'{what}: {sent}'
            table.append((state, name, ending, how, under))

        for state, (kind, flaw) in STATES.items():
            for name in (ALLOW, REFUSE, REVOKE, REFRESH):
                if (name, kind) in ((ALLOW, 'approved'), (REFUSE, 'refused')) or (name == ALLOW and flaw == 'hidden'):
                    table.append((state, name, '—', '—', '没有这个按钮' if flaw != 'hidden' else '按钮是关着的'))
                    continue
                for ending in ENDS:
                    if name == REFRESH and ending in ('记录刚变过（409）', '请求没有送到'):
                        continue  # it sends no decision
                    cell(state, name, ending, 'mouse')
                for how in ('Enter', 'Space'):
                    cell(state, name, '照常', how)
        lines = ['| 状态 | 点了 | 结果 | 怎么点 | 点完后原位（键盘：焦点）是什么 |', '| --- | --- | --- | --- | --- |']
        lines += ['| ' + ' | '.join([*row[:4], row[4] or '空白 / 文字']) + ' |' for row in table]
        (out / 'table.md').write_text('\n'.join(lines) + '\n', encoding='utf-8')
        print('\n'.join(lines))
        # A button that is off takes no press, and one there when it is on again is not taken either.
        seed(('pending', 'hidden'))
        x, y = centre(button(0, ALLOW)); expect(button(0, ALLOW)).to_be_disabled()
        press(x, y); settle(); assert not sent
        print(f'PASS {len(table)} rows: 「{ALLOW}」 is never where another button was, and nothing is allowed by pressing on', flush=True)

        # 4. A column of its own.
        for width in (1440, 1000, 700):
            page.set_viewport_size({'width': width, 'height': 1300})
            seed(*STATES.values())
            boxes = [(b.inner_text().strip(), b.bounding_box()) for b in panel.get_by_role('button').all()]
            allow = [b for n, b in boxes if n == ALLOW]; others = [b for n, b in boxes if n != ALLOW]
            assert len(allow) == 4 and len(others) == 12, [n for n, _ in boxes]
            gap = min(b['x'] for b in others) - max(b['x'] + b['width'] for b in allow)
            assert gap >= 24, f'{width}: only {gap} px between the column of 「{ALLOW}」 and the others'
            print(f'PASS at {width} px the column of 「{ALLOW}」 ends {gap:.0f} px before any other button', flush=True)
        page.set_viewport_size({'width': 1440, 'height': 620})

        # 5. Brought under the pointer by the page itself.
        SCROLL = """([el, by]) => { let p = el.parentElement; while (p && !(p.scrollHeight > p.clientHeight && /auto|scroll/.test(getComputedStyle(p).overflowY))) p = p.parentElement; const was = p.scrollTop; p.scrollTop += by; return p.scrollTop - was; }"""
        PLAIN = "([x, y, dy]) => !document.elementFromPoint(x, y + dy)?.closest('button, a, input, label, [role=button]')"
        why = '指针刚在这里点过别的，这一下不算'
        # A finger that comes back later than the browser counts as one burst (what comes sooner, oneClick.ts takes away).
        TAP = """([x, y]) => { const el = document.elementFromPoint(x, y), at = { bubbles: true, cancelable: true, clientX: x, clientY: y, pointerType: 'touch' };
          el.dispatchEvent(new PointerEvent('pointerdown', { ...at, buttons: 1 })); el.dispatchEvent(new PointerEvent('pointerup', at));
          el.dispatchEvent(new PointerEvent('click', { ...at, detail: 1 })); }"""
        for how in ('mouse', 'touch'):
            hit = press if how == 'mouse' else lambda x, y: page.evaluate(TAP, [x, y])
            for first in ('text', ALLOW):
                seed(('pending',), ('pending',), ('pending',))
                go = button(1, ALLOW)
                if first == ALLOW:
                    x, y = centre(button(0, ALLOW))
                    with page.expect_response(is_list):
                        hit(x, y)
                    settle(); assert allowed() == {'r0'}
                else:
                    x, y = centre(go); y -= 60
                    assert page.evaluate(PLAIN, [x, y, 0]); hit(x, y); settle(); assert not sent
                by = go.bounding_box(); by = by['y'] + by['height'] / 2 - y
                moved = page.evaluate(SCROLL, [go.element_handle(), by])
                assert abs(moved - by) <= 1, f'scrolled {moved}, not {by}'
                assert page.evaluate(AT, [x, y]) == ALLOW + '1', 'this did not bring the button under the pointer'
                sent.clear()

                def back():
                    """The words of the panel may move the button: bring it under the pointer once more."""
                    box = go.bounding_box()
                    page.evaluate(SCROLL, [go.element_handle(), box['y'] + box['height'] / 2 - y])
                    assert page.evaluate(AT, [x, y]) == ALLOW + '1'
                if how == 'touch':
                    page.touchscreen.tap(x, y); page.touchscreen.tap(x, y); settle(); assert not sent, sent
                    back()
                for dx in (0, 6, -6):
                    hit(x + dx, y); settle()
                    if dx == 0:
                        said = one(1).get_by_role('alert')
                        expect(said).to_contain_text(why); expect(said).to_be_in_viewport()
                        page.screenshot(path=str(out / f'not-meant-{how}.png'))
                        back()
                assert not sent and 'r1' not in allowed(), f'{how} after {first}: {sent}'
                if how == 'mouse':
                    away()
                else:
                    hit(x + 200, y)
                    settle(); assert not sent
                x, y = centre(go)
                with page.expect_response(is_list):
                    hit(x, y)
                settle(); assert 'r1' in allowed(), f'{how}: a press that was meant was not taken'
        page.set_viewport_size({'width': 1440, 'height': 1300})
        print('PASS a button the page brings under a resting pointer takes no press, says why, and does after a move', flush=True)

        # 6. A damaged record and its way out.
        for name in (REVOKE, REFUSE):
            seed(('pending', 'damaged'))
            x, y = centre(button(0, ALLOW))
            with page.expect_response(is_list):
                press(x, y)
            settle()
            expect(panel.get_by_role('alert')).to_have_text('这条记录对不上，不能允许。请点「撤销」，下次用到时会重新询问')
            assert status() == {'r0': 'pending'}
            panel.screenshot(path=str(out / 'damaged.png'))
            away(); page.clock.run_for(2 * SEEN)
            with page.expect_response(is_list):
                button(0, name).click()
            settle()
            expect(panel.get_by_role('alert')).to_have_count(0)
            assert status() == ({} if name == REVOKE else {'r0': 'refused'})
        print('PASS a damaged record cannot be allowed; the panel says so, and what it says to do works', flush=True)

        # 7. Words, and their contrast.
        seed(*STATES.values())
        for theme in ('light', 'dark'):
            page.emulate_media(color_scheme=theme)
            page.wait_for_function('(t) => document.documentElement.dataset.theme === t', arg=theme)
            page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running' || a.effect.getTiming().iterations === Infinity)")
            found = page.evaluate(CONTRAST, PANEL)
            panel.screenshot(path=str(out / f'states-{theme}.png'))
            print(theme, json.dumps(found, ensure_ascii=False), flush=True)
            assert set(WORD.values()) <= set(found), found
            assert min(found.values()) >= 4.5, {k: v for k, v in found.items() if v < 4.5}
        page.emulate_media(color_scheme='light')

        # 8. The page moves under the hand.
        check_presses(SimpleNamespace(page=page, panel=panel, seed=seed, put=put, db=db, button=button, one=one, refresh=refresh, sent=sent,
                                      settle=settle, away=away, digest=digest, key=key, tab_to=tab_to, is_list=is_list, SCROLL=SCROLL, out=out))
        check_sources(page, out, SCROLL)

        # 9. In real time.
        def open_page(script):
            new = browser.new_page(viewport={'width': 1000, 'height': 620}, locale='zh-CN', has_touch=True)
            new.set_default_timeout(12000); new.on('pageerror', lambda e: errors.append(str(e)))
            new.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
            new.add_init_script(f'({script})()')
            new.goto(url, wait_until='domcontentloaded'); connect(new, tmp)
            new.locator('[data-kernel-status=connected]').wait_for()
            return new
        page.goto('about:blank')
        check_taps(SimpleNamespace(open_page=open_page, db=db, digest=digest, key=key))
        assert not errors, errors
        print('PASS', flush=True)
    finally:
        if sys.exc_info()[0]:
            page.screenshot(path=str(out / 'failed.png'))
        browser.close(); stop_fixture(proc, tmp)
