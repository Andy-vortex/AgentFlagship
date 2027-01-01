"""Real Chrome, production UI, isolated in-memory kernel; no model calls. Usage: python3 scripts/verify-errors-browser.py OUT

Checks, in this order (P3 of the small-world UI line):
  1. Deleting a conversation can be undone: the row goes at once, no DELETE is sent during the undo window,
     「撤销」 puts it back, and the kernel still has it.
  2. Without undo, exactly one DELETE goes out after the window and the kernel no longer has it.
  3. Reloading the page inside the undo window deletes nothing; the next start says so and offers 删除 / 保留.
  4. The members list shows an empty state instead of a blank area when a filter matches nobody.
  5. The members of a conversation left work that is nowhere else: nothing is deleted, a dialog names who left what, the
     focus is on 「先不删」 and Enter keeps it; when a file changes after the list was read, the yes is asked for again;
     then it goes, the branch stays, and the page says which. Of two that wait for an answer, the second click of a
     double click on the button of the first does not agree to the second. A finger that comes down on the button before
     it takes anything, and goes up afterwards, agrees to nothing; one that comes down later does.
  6. Kernel gone (断网, the process is killed) when the window ends: the row comes back and the error bar says, in Chinese, which action
     failed and why; the original text is behind 「详情」; the bar can be closed.
"""
import json, os, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, kill_fixture, stop_fixture
from playwright.sync_api import expect, sync_playwright

UNDO_SECONDS = 5  # store/deleteUndo.ts UNDO_DELETE_MS

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)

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
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    errors, deletes = [], []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.on('request', lambda r: deletes.append(r.url.split('?')[0]) if r.method == 'DELETE' else None)
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        token = (Path(tmp) / 'fixture-session').read_text()
        auth = {'Authorization': 'Bearer ' + token}

        def create(title):
            res = page.request.post(url + 'api/sessions', headers=auth, data=json.dumps({'title': title}),
                                    max_redirects=0)
            assert res.ok, res.text()
            return res.json()['session']['session']['id']

        def kernel_titles():
            res = page.request.get(url + 'api/sessions', headers=auth, max_redirects=0)
            body = res.json()
            return [s['title'] for s in (body if isinstance(body, list) else body['sessions'])]

        def start():
            page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
            page.locator('[data-kernel-status=connected]').wait_for()

        def row(title):
            return page.get_by_role('button', name='删除对话 ' + title)

        cdp = page.context.new_cdp_session(page)
        s5a_metrics = {'drawer': {}, 'contrast': {'light': {}, 'dark': {}}}

        def set_theme(scheme):
            page.emulate_media(color_scheme=scheme)
            page.evaluate(
                '''async (s) => {
                  document.documentElement.setAttribute('data-theme', s);
                  document.documentElement.classList.toggle('dark', s === 'dark');
                  await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
                  await Promise.all(document.getAnimations().map(a => a.finished.catch(() => {})));
                }''',
                scheme,
            )

        def snap_trio(prefix, locator=None):
            target = locator if locator is not None else page
            for scheme in ('light', 'dark'):
                set_theme(scheme)
                target.screenshot(path=str(out / f'{prefix}-{scheme}.png'))
            set_theme('light')
            cdp.send('Emulation.setEmulatedVisionDeficiency', {'type': 'achromatopsia'})
            target.screenshot(path=str(out / f'{prefix}-gray.png'))
            cdp.send('Emulation.setEmulatedVisionDeficiency', {'type': 'none'})

        def measure_contrast(checks):
            return page.evaluate(
                '''(checks) => {
                  const parse = (c) => {
                    const m = c.match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)(?:,\\s*([\\d.]+))?\\)/);
                    return m ? [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]] : null;
                  };
                  const blend = (fg, bg) => {
                    const a = fg[3];
                    return [
                      fg[0] * a + bg[0] * (1 - a),
                      fg[1] * a + bg[1] * (1 - a),
                      fg[2] * a + bg[2] * (1 - a),
                      1,
                    ];
                  };
                  const effectiveBg = (el) => {
                    const stack = [];
                    for (let cur = el; cur; cur = cur.parentElement) {
                      const c = parse(getComputedStyle(cur).backgroundColor);
                      if (c && c[3] > 0) stack.push(c);
                    }
                    let acc = [255, 255, 255, 1];
                    for (let i = stack.length - 1; i >= 0; i--) acc = blend(stack[i], acc);
                    return acc;
                  };
                  const lum = ([r, g, b]) => {
                    const f = (v) => { const s = v / 255; return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; };
                    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
                  };
                  const ratio = (a, b) => {
                    const l1 = lum(a), l2 = lum(b);
                    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
                  };
                  const out = {};
                  for (const item of checks) {
                    if (item.varFg && item.varBg) {
                      const probe = document.createElement('span');
                      probe.style.color = `var(${item.varFg})`;
                      probe.style.backgroundColor = `var(${item.varBg})`;
                      document.body.appendChild(probe);
                      const cs = getComputedStyle(probe);
                      const fg = parse(cs.color);
                      const bg = parse(cs.backgroundColor);
                      probe.remove();
                      out[item.name] = { ratio: +ratio(fg, bg).toFixed(2), fg: cs.color, bg: cs.backgroundColor };
                    } else {
                      const el = document.querySelector(item.selector);
                      if (!el) throw new Error('missing ' + item.selector);
                      const cs = getComputedStyle(el);
                      const rawFg = parse(item.prop === 'border' ? cs.borderTopColor : cs.color);
                      const bg = effectiveBg(el);
                      const fg = rawFg[3] < 1 ? blend(rawFg, bg) : rawFg;
                      out[item.name] = { ratio: +ratio(fg, bg).toFixed(2), fg: cs[item.prop === 'border' ? 'borderTopColor' : 'color'], bg: `rgb(${bg.slice(0,3).map(Math.round).join(', ')})` };
                    }
                  }
                  return out;
                }''',
                checks,
            )

        def assert_drawer_top(label, above_selector):
            page.wait_for_function(
                '''([sel]) => {
                  const d = document.querySelector('[data-testid="history-drawer"]');
                  const a = document.querySelector(sel);
                  if (!d || !a) return false;
                  return Math.abs(d.getBoundingClientRect().top - a.getBoundingClientRect().bottom) <= 1.0;
                }''',
                arg=[above_selector],
            )
            box = page.evaluate(
                '''(sel) => {
                  const d = document.querySelector('[data-testid="history-drawer"]').getBoundingClientRect();
                  const a = document.querySelector(sel).getBoundingClientRect();
                  return { drawerTop: +d.top.toFixed(2), aboveBottom: +a.bottom.toFixed(2), diffPx: +(d.top - a.bottom).toFixed(2) };
                }''',
                above_selector,
            )
            assert abs(box['diffPx']) <= 1.0, (label, box)
            s5a_metrics['drawer'][label] = box
            return box

        start()
        for title in ['留着的对话', '要删的对话', '关窗前删的对话', '断网时删的对话']:
            create(title)
        expect(row('断网时删的对话')).to_have_count(1)
        toast = page.get_by_test_id('undo-delete-toast')

        # 1. Undo.
        row('要删的对话').click()
        expect(row('要删的对话')).to_have_count(0)
        expect(toast).to_contain_text('将删除「要删的对话」')
        page.screenshot(path=str(out / 'undo-toast.png'))
        toast.get_by_role('button', name='撤销删除「要删的对话」').click()
        expect(row('要删的对话')).to_have_count(1)
        expect(toast).to_have_count(0)
        page.wait_for_timeout((UNDO_SECONDS + 1.5) * 1000)
        assert deletes == [], deletes
        assert '要删的对话' in kernel_titles()
        print('PASS undo: nothing sent, the kernel still has it', flush=True)

        # 2. No undo: one DELETE after the window.
        row('要删的对话').click()
        expect(toast).to_contain_text('将删除「要删的对话」')
        # Focus left with the vanished row and lands on 「撤销」; placing it there must not stop the clock.
        expect(toast.get_by_role('button', name='撤销删除「要删的对话」')).to_be_focused()
        page.mouse.move(5, 5)  # off the toast, so the clock runs
        page.wait_for_timeout((UNDO_SECONDS - 1.5) * 1000)
        assert deletes == [], 'sent before the undo window ended: %s' % deletes
        expect(toast).to_have_count(0, timeout=(UNDO_SECONDS + 6) * 1000)
        assert len(deletes) == 1 and '/api/sessions/' in deletes[0], deletes
        assert '要删的对话' not in kernel_titles()
        expect(row('要删的对话')).to_have_count(0)
        expect(page.get_by_test_id('error-banner')).to_have_count(0)
        print('PASS delete after the window: one request, gone in the kernel', flush=True)

        # 3. Reload inside the undo window.
        deletes.clear()
        row('关窗前删的对话').click()
        expect(toast).to_contain_text('将删除「关窗前删的对话」')
        start()
        notice = page.get_by_test_id('interrupted-deletes')
        expect(notice).to_contain_text('「关窗前删的对话」')
        expect(notice).to_contain_text('还没来得及删除')
        assert deletes == [], deletes
        assert '关窗前删的对话' in kernel_titles()
        expect(row('关窗前删的对话')).to_have_count(1)
        page.screenshot(path=str(out / 'interrupted-notice.png'))
        notice.get_by_role('button', name='保留').click()
        expect(notice).to_have_count(0)
        page.wait_for_timeout((UNDO_SECONDS + 1) * 1000)
        assert deletes == [] and '关窗前删的对话' in kernel_titles()
        print('PASS reload inside the window: nothing deleted, the next start said so', flush=True)

        # 4. Empty roster filter + selected filter shape indicator + floating bar & command palette contrast.
        page.get_by_test_id('view-tab-list').click()
        roster_ids = ('all', 'ready', 'busy', 'offline')

        def assert_selected_shape(active_id):
            for tid in roster_ids:
                btn = page.get_by_test_id(f'directory-roster-filter-{tid}')
                ind = btn.get_by_test_id('directory-roster-filter-indicator')
                if tid == active_id:
                    expect(btn).to_have_attribute('aria-selected', 'true')
                    expect(ind).to_have_count(1)
                    assert ind.bounding_box()['height'] >= 2, tid
                else:
                    expect(btn).to_have_attribute('aria-selected', 'false')
                    expect(ind).to_have_count(0)

        assert_selected_shape('all')
        page.get_by_role('tab', name='执行中 (0)').click()  # the roster's filters are tabs (components/tabList.ts)
        assert_selected_shape('busy')
        expect(page.get_by_test_id('directory-roster-empty')).to_contain_text('没有正在执行的成员')
        snap_trio('roster-filter', page.get_by_test_id('office-directory-view').locator('section').first)
        set_theme('light')
        page.get_by_role('button', name='看全部成员').click()
        expect(page.get_by_test_id('directory-roster-empty')).to_have_count(0)

        # Detach workspace to floating window and measure titlebar contrast in light & dark themes.
        page.get_by_test_id('stage-detach-float-btn').click()
        expect(page.get_by_test_id('floating-workspace-window')).to_be_visible()
        float_checks = [
            {'name': 'float_title', 'selector': '[data-testid="float-title-bar"] span.font-semibold'},
            {'name': 'float_tab_active', 'selector': '[data-testid="float-tab-list"]'},
            {'name': 'float_tab_inactive', 'selector': '[data-testid="float-tab-2d"]'},
            {'name': 'float_close_btn', 'selector': '[data-testid="float-close-btn"]'},
            {'name': 'float_live_badge_token', 'varFg': '--ao-diff-added', 'varBg': '--ao-bg-canvas'},
            {'name': 'float_live_badge_border', 'varFg': '--ao-diff-added', 'varBg': '--ao-bg-rail'},
        ]
        for scheme in ('light', 'dark'):
            set_theme(scheme)
            res = measure_contrast(float_checks)
            s5a_metrics['contrast'][scheme].update(res)
            for k, v in res.items():
                floor = 3.0 if k.endswith('_border') else 4.5
                assert v['ratio'] >= floor, (scheme, k, v)
        snap_trio('float-titlebar', page.get_by_test_id('float-title-bar'))
        set_theme('light')
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('floating-workspace-window')).to_have_count(0)

        # Command palette contrast in light & dark themes + screenshots.
        page.keyboard.press('Control+K')
        palette = page.get_by_test_id('global-command-palette')
        expect(palette).to_be_visible()
        palette_checks = [
            {'name': 'palette_hint', 'selector': '[data-testid="command-item-hint"]'},
            {'name': 'palette_footer', 'selector': '[data-testid="command-palette-footer"]'},
            {'name': 'palette_esc_kbd', 'selector': '[data-testid="global-command-palette"] kbd'},
            {'name': 'palette_search_icon', 'selector': '[data-testid="global-command-palette"] svg'},
            {'name': 'palette_diff_hint_token', 'varFg': '--ao-diff-added', 'varBg': '--ao-bg-canvas'},
        ]
        for scheme in ('light', 'dark'):
            set_theme(scheme)
            res = measure_contrast(palette_checks)
            s5a_metrics['contrast'][scheme].update(res)
            for k, v in res.items():
                floor = 3.0 if k.endswith('_icon') else 4.5
                assert v['ratio'] >= floor, (scheme, k, v)
        snap_trio('command-palette', palette)
        set_theme('light')
        page.keyboard.press('Escape')
        expect(palette).to_have_count(0)

        # History drawer top alignment without error banner.
        page.get_by_test_id('rail-history-button').click()
        expect(page.get_by_test_id('history-drawer')).to_be_visible()
        assert_drawer_top('no_error', 'header')
        snap_trio('history-drawer-no-error')
        set_theme('light')
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('history-drawer')).to_have_count(0)
        print('PASS empty roster, filter shape, float/palette contrast, and history drawer (no error)', flush=True)

        # 5. Work of the members. The repository and the work trees as the kernel makes them.
        deletes.clear()
        repo = Path(tmp) / 'member-project'

        # With the settings the kernel's git has here: another line-end setting makes every file a changed one.
        def git(*args, cwd=repo):
            run = subprocess.Popen([shutil.which('git'), '-c', 'user.name=t', '-c', 'user.email=t@example.invalid',
                                    '-c', 'commit.gpgsign=false', *args], cwd=cwd, stdout=subprocess.PIPE, text=True,
                                   encoding='utf-8', env={**os.environ, 'GIT_CONFIG_NOSYSTEM': '1'})
            said = run.communicate(timeout=30)[0]
            assert run.returncode == 0, args
            return said

        repo.mkdir()
        git('init', '-q', '-b', 'main')
        (repo / 'a.txt').write_text('a\n', encoding='utf-8')
        git('add', '-A'); git('commit', '-qm', 'first')
        session = create('有成果的对话')
        trees = Path(tmp) / '.agenthub' / 'worktrees' / session
        for thread in ('thr_draft', 'thr_done'):
            git('worktree', 'add', '-q', '-b', 'agentoffice/' + thread, str(trees / thread), 'HEAD')
        (trees / 'thr_draft' / 'a.txt').write_text('hours of work\n', encoding='utf-8')
        (trees / 'thr_done' / 'done.txt').write_text('done\n', encoding='utf-8')
        git('add', '-A', cwd=trees / 'thr_done'); git('commit', '-qm', 'done', cwd=trees / 'thr_done')
        dialog = page.get_by_test_id('delete-conversation-dialog')
        wait = (UNDO_SECONDS + 12) * 1000

        def ask():
            row('有成果的对话').click()
            page.mouse.move(5, 5)
            expect(dialog).to_be_visible(timeout=wait)
            expect(dialog.get_by_test_id('delete-keep')).to_be_focused()

        def shown():  # its buttons take a press only after it could be read
            expect(dialog.get_by_test_id('delete-confirm')).to_have_attribute('aria-disabled', 'false')

        ask()
        expect(row('有成果的对话')).to_have_count(1)
        expect(dialog).to_contain_text('「有成果的对话」里有没保存的成果，还要删吗？')
        expect(dialog.get_by_test_id('delete-member')).to_have_count(2)
        expect(dialog).to_contain_text('a.txt')
        done, draft = (dialog.get_by_test_id('delete-member').nth(i) for i in range(2))
        expect(done).to_contain_text('有提交还没有合入')
        expect(done).not_to_contain_text('找不回来')
        expect(draft).to_contain_text('找不回来')
        for thread in ('thr_draft', 'thr_done'):
            expect(dialog).to_contain_text(f'分支 agentoffice/{thread} 留着')
        for scheme in ('light', 'dark'):
            set_theme(scheme)
            page.wait_for_timeout(400)
            page.screenshot(path=str(out / f'delete-question-{scheme}.png'))
            cdp.send('Emulation.setEmulatedVisionDeficiency', {'type': 'achromatopsia'})
            page.screenshot(path=str(out / f'delete-question-{scheme}-gray.png'))
            cdp.send('Emulation.setEmulatedVisionDeficiency', {'type': 'none'})
        set_theme('light')
        shown()
        page.keyboard.press('Enter')
        expect(dialog).to_have_count(0)
        page.wait_for_timeout((UNDO_SECONDS + 1) * 1000)
        assert len(deletes) == 1 and '有成果的对话' in kernel_titles(), deletes
        assert (trees / 'thr_draft' / 'a.txt').read_text(encoding='utf-8') == 'hours of work\n'

        ask()
        (trees / 'thr_draft' / 'a.txt').write_text('hours of work, and more\n', encoding='utf-8')
        shown()
        dialog.get_by_test_id('delete-confirm').click()
        expect(toast.get_by_test_id('undo-delete-truth')).to_contain_text('删掉以后找不回来')
        page.mouse.move(5, 5)
        expect(dialog.get_by_test_id('delete-changed')).to_contain_text('内容又变了', timeout=wait)
        expect(dialog.get_by_test_id('delete-keep')).to_be_focused()
        page.screenshot(path=str(out / 'delete-question-changed.png'))
        assert (trees / 'thr_draft' / 'a.txt').exists() and '有成果的对话' in kernel_titles()
        shown()
        dialog.get_by_test_id('delete-confirm').click()
        page.mouse.move(5, 5)
        left = page.get_by_test_id('deleted-left')
        expect(left).to_contain_text('分支 agentoffice/thr_done、agentoffice/thr_draft 留着', timeout=wait)
        page.screenshot(path=str(out / 'deleted-left.png'))
        assert '有成果的对话' not in kernel_titles()
        for _ in range(100):
            if not trees.exists():
                break
            page.wait_for_timeout(100)
        assert not trees.exists()
        assert git('show', 'agentoffice/thr_done:done.txt') == 'done\n'
        left.get_by_role('button', name='知道了').click()
        expect(left).to_have_count(0)
        print('PASS work of the members: named first, asked again when it changed, the branch stays', flush=True)

        pair = []
        for i, title in enumerate(['先问的对话', '后问的对话']):
            dir = Path(tmp) / '.agenthub' / 'worktrees' / create(title) / f'thr_pair{i}'
            git('worktree', 'add', '-q', '-b', f'agentoffice/thr_pair{i}', str(dir), 'HEAD')
            (dir / 'draft.txt').write_text('hours of work\n', encoding='utf-8')
            pair.append(dir)
        for gap in (60, 200, 450, 600, 'held key'):
            expect(row('后问的对话')).to_have_count(1)
            expect(row('先问的对话')).to_have_count(1)
            deletes.clear()
            row('先问的对话').click()
            row('后问的对话').click()
            page.mouse.move(5, 5)
            # Which of the two the kernel answers first is up to it.
            expect(dialog).to_be_visible(timeout=wait)
            for title in ('先问的对话', '后问的对话'):
                back = page.get_by_role('button', name='删除对话 ' + title, include_hidden=True)
                expect(back).to_have_count(1, timeout=wait)
            asked = '先问的对话' if '「先问的对话」' in dialog.inner_text() else '后问的对话'
            other = {'先问的对话': '后问的对话', '后问的对话': '先问的对话'}[asked]
            assert len(deletes) == 2, deletes
            shown()
            box = dialog.get_by_test_id('delete-confirm').bounding_box()
            if gap == 'held key':
                dialog.get_by_test_id('delete-confirm').focus()
                for _ in range(30):  # the first one is the press, the others are its repeats
                    page.keyboard.down('Enter')
                    page.wait_for_timeout(50)
                page.keyboard.up('Enter')
            else:
                page.mouse.move(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
                for count in (1, 2):
                    page.mouse.down(click_count=count); page.mouse.up(click_count=count)
                    page.wait_for_timeout(gap if count == 1 else 300)
            expect(dialog).to_contain_text(f'「{other}」')
            expect(dialog.get_by_test_id('delete-keep')).to_be_focused()
            expect(toast.get_by_test_id('undo-delete')).to_have_count(1)
            page.keyboard.press('Escape')  # the toast is behind the dialog
            expect(dialog).to_have_count(0)
            toast.get_by_test_id('undo-delete').click()
            expect(toast).to_have_count(0)
        assert all((dir / 'draft.txt').exists() for dir in pair)
        print('PASS a double click, or a key that is held, answers one question only', flush=True)

        # A finger. The browser makes up the events of a mouse only when it goes up.
        touch = page.context.new_cdp_session(page)
        touch.send('Emulation.setTouchEmulationEnabled', {'enabled': True})
        page.evaluate("addEventListener('click', e => { window.clickedOn = e.target.dataset.testid }, true)")
        confirm = dialog.get_by_test_id('delete-confirm')

        def finger(box=None):
            points = [{'x': box['x'] + box['width'] / 2, 'y': box['y'] + box['height'] / 2}] if box else []
            touch.send('Input.dispatchTouchEvent', {'type': 'touchStart' if box else 'touchEnd', 'touchPoints': points})

        early = 0
        for _ in range(12):
            if early == 3:
                break
            row('先问的对话').click()
            page.mouse.move(5, 5)
            expect(dialog).to_be_visible(timeout=wait)
            page.wait_for_timeout(500)  # held for long it would be no tap
            finger(confirm.bounding_box())
            in_time = confirm.get_attribute('aria-disabled') == 'true'  # else this machine was too slow
            shown()
            page.evaluate('window.clickedOn = null')
            finger()
            page.wait_for_function("window.clickedOn === 'delete-confirm'")
            page.wait_for_timeout(200)
            if in_time:
                early += 1
                expect(dialog).to_have_count(1)
                expect(toast).to_have_count(0)
                finger(confirm.bounding_box()); finger()  # one of its own is a yes
            expect(dialog).to_have_count(0)
            toast.get_by_test_id('undo-delete').click()
            expect(toast).to_have_count(0)
        assert early == 3, early
        touch.send('Emulation.setTouchEmulationEnabled', {'enabled': False})
        assert all((dir / 'draft.txt').exists() for dir in pair)
        print('PASS a finger that came down too early agrees to nothing, 3 times', flush=True)

        # 6. Kernel gone while the delete waits.
        row('断网时删的对话').click()
        expect(toast).to_contain_text('将删除「断网时删的对话」')
        page.mouse.move(5, 5)
        # Gone means killed, not shut down. SIGTERM runs kernel.close(), whose http server waits for every open
        # connection; Node's server.close() drops idle keep-alive ones but not one that never carried a request,
        # and Chrome keeps such spare connections in its pool after a page load. With this page still open the
        # fixture then never exits (seen in about 1 run in 5 on CI; a kernel issue, reported separately). This
        # step is about what the page does when the kernel disappears, so take it away outright.
        kill_fixture(proc, tmp)
        banner = page.get_by_test_id('error-banner')
        expect(banner).to_have_attribute('role', 'alert', timeout=(UNDO_SECONDS + 8) * 1000)
        expect(page.get_by_test_id('error-banner-text')).to_have_text('删除对话失败：连不上本地服务')
        expect(page.get_by_test_id('error-banner-hint')).to_contain_text('没能确认是否已经删除')
        expect(row('断网时删的对话')).to_have_count(1)
        # History drawer top alignment with collapsed error banner (single/two-line) and expanded multi-line error banner.
        page.get_by_test_id('rail-history-button').click()
        expect(page.get_by_test_id('history-drawer')).to_be_visible()
        collapsed_box = assert_drawer_top('error_collapsed', '[data-testid="error-banner"]')
        assert collapsed_box['drawerTop'] > s5a_metrics['drawer']['no_error']['drawerTop'] + 10, (collapsed_box, s5a_metrics['drawer']['no_error'])
        snap_trio('history-drawer-error-collapsed')
        set_theme('light')

        banner.get_by_test_id('error-banner-toggle').click()
        expect(banner.get_by_test_id('error-banner-toggle')).to_have_attribute('aria-expanded', 'true')
        expect(banner.get_by_test_id('error-banner-detail')).to_contain_text('TypeError')
        expanded_box = assert_drawer_top('error_expanded', '[data-testid="error-banner"]')
        assert expanded_box['drawerTop'] > collapsed_box['drawerTop'] + 8, (expanded_box, collapsed_box)
        snap_trio('history-drawer-error-expanded')
        set_theme('light')
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('history-drawer')).to_have_count(0)

        (out / 's5a-metrics.json').write_text(json.dumps(s5a_metrics, indent=2, ensure_ascii=False), encoding='utf-8')
        print('S5A_METRICS', json.dumps(s5a_metrics, ensure_ascii=False), flush=True)
        page.screenshot(path=str(out / 'offline-error.png'))
        banner.get_by_role('button', name='关闭错误提示').click()
        expect(banner).to_have_count(0)
        print('PASS offline: Chinese error naming the action, row restored, detail on request, drawer tracks banner', flush=True)

        assert not errors, errors
    except Exception:
        page.screenshot(path=str(out / 'failed.png'))
        raise
    finally:
        page.close()
        browser.close()
        stop_fixture(proc, tmp)
