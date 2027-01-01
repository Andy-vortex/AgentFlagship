"""Build first. Opening folders through the real kernel in Chrome: Git at once, a plain folder after consent, import
progress, the report and its ticks, a large folder's question, one past the limits, and the tab icons. Then every state
of the panel, answered by the script, in both themes at 1024 and 1440 wide. No models."""
from pathlib import Path
import hashlib
import itertools
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from playwright.sync_api import expect, sync_playwright
from browser_session import _press_origin_seen_ms, connect, press_agrees, press_agrees_key, wait_press_ready, press_meant

root = Path(__file__).resolve().parents[1]
# The smallest window of the desktop app is 960 x 620; in a browser it may be narrower.
SIZES = ((960, 620), (1024, 720), (1280, 860), (1920, 1080), (640, 700), (420, 800))
out = Path(sys.argv[1]).resolve()
out.mkdir(exist_ok=True, parents=True)


def make(base, files):
    for rel, text in files.items():
        (base / rel).parent.mkdir(parents=True, exist_ok=True)
        (base / rel).write_bytes(text.encode())
    return base


def snapshot(base):
    return {str(p.relative_to(base)): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).hexdigest() if p.is_file() else '')
            for p in base.rglob('*')}


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    folders = Path(tmp) / '我的 文件夹'
    git = make(folders / '代码仓库', {'.git/HEAD': 'ref: refs/heads/main\n', 'a.txt': 'a'})
    small = make(folders / '读书笔记', {'说明.txt': '你好', '章节/一.md': '# 一', '.env': 'KEY=1', 'my-secret-notes.txt': '随笔'})
    large = make(folders / '照片说明', {f'{n}.txt': n for n in '12345'})
    huge = make(folders / '素材库', {'说明.txt': 'x', **{f'旧素材/{n}.txt': str(n) for n in range(8)}})
    # Two spaces in a row: what is on the screen has to be what is hashed, name by name.
    photos = make(folders / '活动  照片', {f'{n}.txt': n for n in '12345'})
    minutes = make(folders / '会议  记录', {'一.txt': '1', 'build/a.txt': 'x'})
    before = {p: snapshot(p) for p in (git, small, large, huge, photos, minutes)}
    # At most 3 files import directly, 6 after a yes.
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1', AGENTHUB_LOCAL_TEST_FILE_LIMITS='3,6')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    errors = []
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'EMPTY',
                             '--exit-when-stdin-closes'], cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        url = f'http://127.0.0.1:{port}/'
        page = browser.new_page(viewport={'width': 1280, 'height': 860}, locale='zh-CN')
        # For presses that are to come too soon after another one. How soon the mouse of this script comes depends on the
        # machine; so while __pressJustBefore is set, every press has another one, on nothing, right before it. Here, before
        # the page's own scripts: its listener on the window is the first to hear.
        page.add_init_script("""(() => {
          let own = false;
          for (const type of ['pointerdown', 'keydown']) window.addEventListener(type, () => {
            if (own || !window.__pressJustBefore) return;
            own = true;
            document.body.dispatchEvent(new PointerEvent('pointerdown', { pointerType: 'touch', clientX: 1, clientY: 1, bubbles: true }));
            own = false;
            window.__pressJustBefore += 1;
          }, true);
        })()""")
        page.set_default_timeout(30000)
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
        # The desktop shell's folder picker, answered by the script.
        page.add_init_script("window.agentOfficeDesktop = { platform: 'windows', selectWorkspaceDirectory: async () => { window.__picks = (window.__picks ?? 0) + 1; return window.__picked; }, onMenuAction: (act) => { window.__menu = act; return () => {}; } };")
        # While `held['on']`, the end of an import does not reach the page: time to put its panel away first.
        held = dict(on=False, kept=[], ids=set())

        sockets = []
        # What the kernel told the page about its folders, in order.
        told = []

        def socket_route(ws):
            sockets.append(ws)
            server = ws.connect_to_server()

            def on_message(text):
                event = json.loads(text) if isinstance(text, str) and '"LOCAL_PROJECT_UPDATED"' in text else None
                if event:
                    told.append(event)
                if event and held['on'] and (event['id'] in held['ids'] or not (event['project'] or {}).get('progress')):
                    held['ids'].add(event['id'])
                    held['kept'].append((ws, text))
                else:
                    ws.send(text)
            server.on_message(on_message)

        def release():
            held['on'] = False
            for ws, text in held['kept']:
                ws.send(text)
            held['kept'].clear()
            held['ids'].clear()
        page.route_web_socket(re.compile('.*'), socket_route)
        agreed = []
        page.on('request', lambda r: agreed.append(r) if r.method == 'POST' and re.search(r'/api/local-projects(/[^/]+/answer)?$', r.url) else None)
        # Everything that starts, answers, changes or takes back an import, and every click, however it was made.
        writes = []
        page.on('request', lambda r: writes.append(f'{r.method} {r.url}') if r.method != 'GET' and '/api/local-projects' in r.url else None)
        page.add_init_script("window.__clicks = []; addEventListener('click', e => window.__clicks.push(e.target.textContent), true);")
        # The page's own record, in order: each request about a folder and its answer, and each step the panel went to.
        page.add_init_script("""(() => {
          const log = window.__log = [], ask = window.fetch;
          window.fetch = async (url, how) => {
            const what = `${how?.method ?? 'GET'} ${url}`, ours = String(url).startsWith('/api/local-projects/');
            if (ours) log.push(what);
            const answer = await ask(url, how);
            if (ours) log.push(`${answer.status} ${what}`);
            return answer;
          };
          new MutationObserver(all => { for (const m of all) if (m.target.dataset.testid === 'local-folder-body') log.push('step ' + m.target.dataset.step); })
            .observe(document, { subtree: true, attributes: true, attributeFilter: ['data-step'] });
        })();""")
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        dialog = page.get_by_test_id('local-folder-dialog')
        body = page.get_by_test_id('local-folder-body')
        tabs = page.get_by_test_id('project-tab')
        expect(page.get_by_test_id('composer-textarea')).to_be_enabled()

        def pick(path):
            page.evaluate('p => { window.__picked = p; }', str(path))
            page.get_by_test_id('topbar-open-workspace-button').click()

        def box(file, within=page, **how):
            """The tick of one file or folder: its label is the user's own file name, not a text of the UI."""
            return within.get_by_label(file, **how)

        def step(name):
            expect(body).to_have_attribute('data-step', name, timeout=60000)

        def still():
            """The page has come to rest: its fonts are there, no transition or animation that ends is still going, and
            what is drawn has stayed where it is for three frames. The limit only guards against a hang."""
            page.evaluate("""async () => {
              const frame = () => new Promise(done => requestAnimationFrame(done));
              const going = () => document.getAnimations().some(a => a.playState === 'running' && a.effect?.getComputedTiming().endTime !== Infinity);
              // What only turns (a waiting icon) never rests, and has no place of its own to compare.
              const turning = new Set(document.getAnimations().filter(a => a.effect?.getComputedTiming().endTime === Infinity).map(a => a.effect.target));
              const places = () => JSON.stringify([...document.querySelectorAll('body *')].filter(e => { for (let n = e; n; n = n.parentElement) if (turning.has(n)) return false; return true; })
                .map(e => { const { x, y, width, height } = e.getBoundingClientRect(); const cs = getComputedStyle(e); return [x, y, width, height, cs.opacity, cs.color, cs.backgroundColor]; }));
              const end = performance.now() + 30000;
              await document.fonts.ready;
              for (let same = 0, last = ''; same < 3;) {
                if (performance.now() > end) throw new Error('the page never came to rest');
                await frame();
                const now = going() ? '' : places();
                same = now && now === last ? same + 1 : 0;
                last = now;
              }
            }""")

        marks = itertools.count(1)
        page.route('**/af-mark-*', lambda route: route.fulfill(status=204))

        def settled():
            """All that the keys and clicks so far set going is in the records of this script. The page works in turns: it has
            drawn twice since, it has worked out a digest, which is what an agreement waits for before it is sent, and a
            request it made after all that has arrived here, behind whatever it sent before."""
            mark = f'{url}af-mark-{next(marks)}'
            with page.expect_request(mark):
                page.evaluate("""async mark => {
                  for (let n = 0; n < 2; n++) await new Promise(done => requestAnimationFrame(done));
                  await crypto.subtle.digest('SHA-256', new Uint8Array(4096));
                  await new Promise(done => setTimeout(done));
                  await fetch(mark);
                }""", mark)

        def shot(name):
            still()
            assert body.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), name + ' scrolls sideways'
            page.screenshot(path=out / f'local-folder-{name}.png')

        def tab(path):
            return tabs.filter(has_text=path.name)

        def at_title(name):
            """The panel opens, or goes on to a question, with the focus on its title: Enter agrees to nothing."""
            expect(dialog.locator('h2')).to_be_focused()
            count = len(agreed)
            page.keyboard.press('Enter')
            settled()
            assert len(agreed) == count, f'{name}: Enter agreed for the user'

        def held_down(name):
            """A key already down when the focus comes to a button only repeats there: no button does anything."""
            for index in range(dialog.locator('button').count()):
                button = dialog.locator('button').nth(index)
                if not button.is_enabled():
                    continue
                label = button.inner_text()
                for key in ('Enter', 'Space'):
                    dialog.locator('h2').focus()
                    writes.clear()
                    page.evaluate('window.__clicks = []')
                    page.keyboard.down(key)
                    button.focus()
                    for _ in range(3):
                        page.keyboard.down(key)
                    page.keyboard.up(key)
                    settled()
                    clicks = page.evaluate('window.__clicks')
                    assert not writes and not clicks, f'{name}: {key} held down pressed {label}: {writes} {clicks}'
            dialog.locator('h2').focus()

        def no_comes_first(name):
            """From the title, the first button of the bottom row that Tab reaches is the one that closes."""
            for _ in range(60):
                page.keyboard.press('Tab')
                if dialog.evaluate("e => e.querySelector('footer').contains(document.activeElement)"):
                    break
            expect(page.get_by_test_id('local-folder-close')).to_be_focused()
            dialog.locator('h2').focus()

        def held_close(button, landing, opened, name):
            """Enter held down on what closes the panel: the focus goes back to `landing`, where the key only repeats."""
            count = opened()
            button.focus()
            page.keyboard.down('Enter')
            expect(landing).to_be_focused()
            for _ in range(5):
                page.keyboard.down('Enter')
            settled()
            assert opened() == count, f'{name}: the key held down went on to the button that got the focus back'
            page.keyboard.up('Enter')

        def clicks_on(test_id):
            page.evaluate("""id => { window.__on = 0; document.querySelector(`[data-testid=${id}]`).addEventListener('click', () => { window.__on++; }); }""", test_id)

        def ended_in_kernel(*paths):
            """The kernel is done with these imports. How long that takes is not what is checked here; the limit only guards against a hang."""
            for _ in range(600):
                listed_now = {p['path']: p for p in page.kernel_get(url + 'api/local-projects').json()['projects']}
                if all(str(p) in listed_now and not listed_now[str(p)]['progress'] for p in paths):
                    return
                page.wait_for_timeout(100)
            raise AssertionError(f'the kernel is still importing: {listed_now}')

        def reads_again(path):
            """From its report, the folder is read again and the panel is back at the report. The proof is in the records of
            the page and of the kernel; what the panel shows while it reads is looked at as well."""
            step('report')
            here = next(p['id'] for p in page.kernel_get(url + 'api/local-projects').json()['projects'] if p['path'] == str(path))
            own = '/api/local-projects/' + here
            scanned = lambda: page.kernel_get(url + own[1:]).json()['report']['scannedAt']
            before_it = scanned()
            told.clear()
            page.evaluate('window.__log.length = 0')
            # Its end is held until the page has shown that it runs: five files are read faster than a page is looked at.
            held['on'] = True
            press_agrees(page, page.get_by_test_id('local-folder-refresh'))
            # The request leaves within the click itself: what is not in the record now was never sent.
            log = page.evaluate('window.__log')
            assert log.count(f'POST {own}/refresh') == 1, f'the click did not ask for one reading: {log}'
            step('running')
            release()
            # Told of the end, the page goes to its next step and asks for the new report in one go. The limit only guards against a hang.
            for _ in range(600):
                news = [e['project'] for e in told if e['id'] == here]
                log = page.evaluate('window.__log')
                if news and not news[-1]['progress'] and f'GET {own}' in log:
                    break
                page.wait_for_timeout(100)
            assert news and news[0]['progress'], f'the kernel told of no reading: {news} {log}'
            assert not news[-1]['progress'], f'the kernel never told that the reading ended: {news} {log}'
            assert f'GET {own}' in log, f'told that the reading ended, the page did not ask for its report: {log}'
            last = news[-1]
            assert (last['status'], last['hasCopy'], last['problem'], last['ask']) == ('READY', True, None, None), f'the reading did not go through: {last}'
            assert scanned() > before_it, 'the report is still the one from before the click'
            steps = [x.removeprefix('step ') for x in log if x.startswith('step ')]
            assert steps == ['running', 'report'], f'the panel went through {steps}, not through the reading and back to the report'

        def to_the_end():
            """「开始导入」 waits for the last line of a consent that does not fit; whether this one fits depends on the fonts."""
            step('consent')
            body.evaluate('e => { e.scrollTop = e.scrollHeight; }')
            expect(page.get_by_test_id('local-folder-agree')).to_be_enabled()

        def agree(button):
            """Clicks it; the hash that is sent is of the very text on the screen."""
            seen = '\n'.join([dialog.locator('h2').inner_text(), *body.locator('ul').first.locator('li').all_inner_texts()])
            count = len(agreed)
            if button == 'local-folder-agree':
                to_the_end()
            press_agrees(page, page.get_by_test_id(button))
            for _ in range(100):
                if len(agreed) > count:
                    break
                page.wait_for_timeout(50)
            assert len(agreed) == count + 1, f'{button}: {len(agreed) - count} requests'
            sent = agreed[-1].post_data_json
            assert sent.get('consent', sent)['textHash'] == hashlib.sha256(seen.encode()).hexdigest(), 'the text agreed to is not the text shown:\n' + seen

        pick(git)
        expect(tab(git).locator('[data-project-kind=git]')).to_have_count(1)
        expect(dialog).to_have_count(0)
        print('PASS: a Git folder opens at once')

        pick(small)
        step('consent')
        expect(body).to_contain_text('另存一份')
        at_title('consent')
        assert not (Path(tmp) / '.agenthub' / 'local').exists(), 'nothing is written before the user agrees'
        shot('consent')
        page.get_by_test_id('local-folder-close').click()
        expect(dialog).to_have_count(0)
        assert page.kernel_get(url + 'api/local-projects').json() == {'projects': []}
        pick(small)
        to_the_end()
        press_agrees(page, page.get_by_test_id('local-folder-agree'))
        step('report')
        expect(body).to_contain_text('已纳入 2 个文件')
        shot('report')
        box('my-secret-notes.txt').check()
        press_agrees(page, page.get_by_test_id('local-folder-refresh'))
        expect(body).to_contain_text('已纳入 3 个文件', timeout=60000)
        expect(box('my-secret-notes.txt')).to_be_checked()
        expect(box('.env')).not_to_be_checked()
        page.get_by_test_id('local-folder-open').click()
        expect(dialog).to_have_count(0)
        expect(tab(small).locator('[data-project-kind=local]')).to_have_count(1)
        expect(tab(small)).to_have_attribute('title', re.compile('普通文件夹，成员在另存的一份上改'))
        expect(tab(small).locator('span.truncate')).to_have_text(small.name)
        # In the conversation of the folder, named after it, ready to type.
        expect(tab(small)).to_have_attribute('aria-pressed', 'true')
        expect(page.get_by_test_id('composer-textarea')).to_be_enabled()
        assert [x['workspacePath'] for x in page.kernel_get(url + 'api/sessions').json()['sessions'] if x['title'] == small.name + ' · 协同会话'] == [str(small)]
        still()
        page.screenshot(path=out / 'local-folder-conversation.png')
        print('PASS: consent, import, report, one ticked file, project tab with the folder icon')

        pick(large)
        step('consent')
        # One press agrees once; held down until the question is there, it does not answer that as well.
        to_the_end()
        writes.clear()
        agree_btn = page.get_by_test_id('local-folder-agree')
        for _ in range(40):
            if agree_btn.evaluate('e => e === document.activeElement'):
                break
            page.keyboard.press('Tab')
        expect(agree_btn).to_be_focused()
        wait_press_ready(page, agree_btn)
        page.keyboard.down('Enter')
        step('ask')
        page.get_by_test_id('local-folder-answer').focus()
        for _ in range(5):
            page.keyboard.down('Enter')
        settled()
        assert [w.split('/api/')[1] for w in writes if not w.endswith('/inspect')] == ['local-projects'], f'one press, held down: {writes}'
        page.keyboard.up('Enter')
        dialog.locator('h2').focus()
        expect(body).to_contain_text('5 个文件')
        at_title('ask')
        shot('ask')
        agree('local-folder-answer')
        step('report')
        # The yes holds up to that size; one file more asks again.
        reads_again(large)
        (large / '6.txt').write_bytes(b'6')
        before[large] = snapshot(large)
        press_agrees(page, page.get_by_test_id('local-folder-refresh'))
        step('ask')
        expect(body).to_contain_text('6 个文件')
        page.get_by_role('button', name='先不刷新').click()
        step('report')
        page.get_by_test_id('local-folder-close').click()
        print('PASS: a large folder asks, and asks again only once it is larger')

        pick(huge)
        to_the_end()
        press_agrees(page, page.get_by_test_id('local-folder-agree'))
        step('tooLarge')
        expect(page.get_by_test_id('local-folder-answer')).to_have_count(0)
        expect(body).to_contain_text('这个文件夹有 9 个文件')
        box('旧素材/').check()
        expect(page.get_by_test_id('local-folder-left-after')).to_have_text(re.compile('还剩 1 个文件'))
        shot('too-large')
        press_agrees(page, page.get_by_test_id('local-folder-again'))
        step('report')
        expect(body).to_contain_text('已纳入 1 个文件')
        # A folder left out by mistake is still listed, by its own name.
        expect(page.get_by_test_id('local-ignored')).to_have_count(1)
        page.get_by_test_id('local-ignored').locator('summary').click()
        expect(box('旧素材/', page.get_by_test_id('local-ignored'))).to_be_checked()
        page.get_by_test_id('local-folder-close').click()
        print('PASS: past the limits there is no "import anyway"; leaving out the largest folder lets it in')

        # Put away, an import never comes back by itself: the title bar tells, and typing goes on.
        pill = page.get_by_test_id('local-import-pill')
        news = page.get_by_test_id('local-import-news')
        composer = page.get_by_test_id('composer-textarea')
        held['on'] = True
        for folder in (photos, minutes):
            pick(folder)
            step('consent')
            agree('local-folder-agree')
            step('running')
            page.get_by_test_id('local-folder-close').click()
            expect(dialog).to_have_count(0)
            expect(pill).to_have_attribute('data-state', 'running')
        expect(pill).to_contain_text('共 2 个')
        expect(news).to_have_text('')
        composer.click()
        page.keyboard.type('写到一半')
        count = len(agreed)
        ended_in_kernel(photos, minutes)
        release()
        expect(pill).to_have_attribute('data-state', 'ask')
        expect(news).to_contain_text('需要你确认')
        expect(news).to_contain_text('导入好了')
        expect(news).to_have_attribute('role', 'status')
        expect(page.get_by_test_id('local-import-unread')).to_have_count(1)
        page.keyboard.press('Enter')
        page.keyboard.type('接着写')
        settled()
        expect(dialog).to_have_count(0)
        expect(composer).to_be_focused()
        expect(composer).to_have_value('写到一半\n接着写')
        assert len(agreed) == count, 'Enter in the message box agreed for the user'
        page.screenshot(path=out / 'local-folder-put-away.png')
        composer.fill('')
        pill.click()
        step('ask')
        at_title('ask, opened from the title bar')
        agree('local-folder-answer')
        step('report')
        page.get_by_test_id('local-folder-close').click()
        expect(pill).to_have_attribute('data-state', 'done')
        pill.click()
        step('report')
        expect(pill).to_have_count(0)
        expect(page.get_by_test_id('local-skipped-names')).to_have_count(1)
        page.get_by_test_id('local-skipped-names').locator('summary').click()
        expect(page.get_by_test_id('local-skipped-names')).to_contain_text('、build、')
        page.get_by_test_id('local-folder-close').click()
        expect(dialog).to_have_count(0)
        print('PASS: put away, an import only tells in the title bar; focus and text stay, Enter agrees to nothing')

        pick(Path(tmp) / '.agenthub')
        step('unsupported')
        page.get_by_test_id('local-folder-close').click()

        # Opened again: straight to the project; the overview leads back to the report.
        pick(small)
        expect(dialog).to_have_count(0)
        expect(tab(small)).to_have_attribute('aria-pressed', 'true')
        page.get_by_test_id('project-overview').click()
        overview = page.get_by_test_id('project-dialog')
        still()
        page.screenshot(path=out / 'local-folder-overview.png')
        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
        step('report')
        page.set_viewport_size({'width': 420, 'height': 800})
        shot('report-narrow')
        page.keyboard.press('Escape')
        expect(dialog).to_have_count(0)
        assert {p: snapshot(p) for p in before} == before, 'the folders of the user changed'
        assert not errors, errors
        print('PASS: reopened without asking; report from the overview; every folder untouched')

        # Every state of the panel. The kernel's answers are made up here: no Git, a dying disk or a scan cut short
        # cannot be had on demand. The shapes are LocalFolderInspection and LocalProjectDetail in packages/shared.
        gib = 1 << 30
        where = 'D:\\我的资料\\2026 年活动策划与素材整理（含历年照片、合同扫描件和往来邮件备份）'
        volume = dict(fileSystem='NTFS', writeBack='yes', freeBytes=120 * gib, neededBytes=None, enough=None)
        look = dict(kind='localFolder', reason=None, gitAvailable=True, gitState='ready', gitVersion='2.47.0', gitReason=None, project=None,
                    dataDir='C:\\Users\\me\\.agenthub', volume=volume)
        base = dict(id='0123456789ab', path=where, status='READY', hasCopy=True, problem=None, progress=None, ask=None, ignore=[], include=[],
                    disabledRules=[], singleFileBytes=50 << 20, lastSyncAt=1, createdAt=1)
        none = dict(total=0, items=[], include='no')

        def listed(*items, include='no', total=None):
            return dict(total=total or len(items), items=[i if isinstance(i, dict) else dict(path=i) for i in items], include=include)
        dirs = [dict(path=f'{n}/', files=f, bytes=b) for n, f, b in (
            ('历年照片', 31200, 9 * gib), ('视频素材（原始文件，未压缩）', 420, 4 * gib), ('合同扫描件', 6100, gib), ('邮件备份', 4100, gib // 3), ('网站旧版', 2950, gib // 9))]
        plain = dict(scannedAt=1, tier='direct', totalFiles=1284, totalBytes=812 << 20, truncated=False, largestDirs=dirs, ignored=5310,
                     leftOut={k: none for k in ('sensitive', 'tooLarge', 'cloudOnly', 'unreadable', 'links', 'unsupportedNames')},
                     notes={k: none for k in ('nestedRepos', 'readOnly', 'hardLinks', 'longPaths', 'kept')})
        full = {**plain, 'ignoredFolders': listed('网站旧版/node_modules/', '策划/旧稿\u202e/', '一层很深的文件夹/' * 30, total=1204), 'leftOut': dict(
            sensitive=listed('.env', '网站旧版/config/credentials.json', '策划/客户 secret 清单（第三版，含各地分公司联系人的完整名单）.xlsx', include='tick'),
            tooLarge=listed(dict(path='视频素材/开场.mp4', bytes=180 << 20), dict(path='视频素材/全程.mp4', bytes=3 * gib), include='raiseLimit'),
            cloudOnly=listed('历年照片/2019/'), unreadable=listed(dict(path='预算.xlsx', reason='正被别的程序占用')),
            links=listed('旧资料（指向移动硬盘）'), unsupportedNames=none),
            'notes': {**plain['notes'], 'nestedRepos': listed('网站旧版/'), 'kept': listed('预算.xlsx'), 'longPaths': listed('a/b')}}
        many = {**plain, 'leftOut': {**plain['leftOut'], 'sensitive': listed(*[f'客户/{n:03}/secret.txt' for n in range(200)], include='tick', total=1340)}}
        skipped = [dict(rule=r) for r in ('.git', 'node_modules/', '.venv/', '__pycache__/', 'dist/', 'build/', 'out/', 'target/', 'Thumbs.db', '*.tmp')]
        going = dict(files=8450, bytes=430 << 20, totalFiles=18200, totalBytes=820 << 20, startedAt=0)
        huge_report = {**plain, 'tier': 'refused', 'totalFiles': 44770, 'totalBytes': 15 * gib}
        project = lambda **over: {**base, **over}
        first = lambda **over: project(hasCopy=False, lastSyncAt=None, **over)
        trouble = lambda code, message='': dict(code=code, message=message)
        gone = dict(state='notThere', message='原来的位置找不到这个文件夹了：可能被移动、改名或删除，也可能是它所在的磁盘没挂上，或者换了盘符。')
        unplugged = dict(state='diskAway', message='文件夹所在的磁盘或网络位置（E:）现在没连上：可能没插好、没挂上，或者换了盘符。文件夹不一定有问题，接好后再重新读取就行。')
        place = 'D:\\资料\\.agenthub\\local\\0123456789ab'
        renamed = f'上次移除这个项目停在了半路：程序里保存的那一份现在叫 0123456789ab.deleting，在 {place}.deleting，里面的文件都还在'
        half = f'上次移除这个项目时删到一半停下了：程序里保存的那一份只剩一部分，现在叫 0123456789ab.deleting，在 {place}.deleting'
        aside = dict(path=place + '\\set-aside\\20261228-070000-1a2b', files=7, names=['草稿.txt', '章节/一.md', '说明.txt'])
        # name: (step, inspection, project, report, volume[, folder[, set aside]])
        states = {
            'no-git': ('noGit', dict(gitAvailable=False, gitState='missing', gitVersion=None), None, None, None),
            'old-git': ('noGit', dict(gitAvailable=False, gitState='tooOld', gitVersion='2.17.1'), None, None, None),
            'silent-git': ('gitSilent', dict(gitAvailable=False, gitState='noAnswer', gitVersion=None, gitReason='Git 没有在 8 秒内回应，可能是电脑正忙'), None, None, None),
            'unsupported': ('unsupported', dict(kind='unsupported', reason='不能把本程序的数据目录（或包含它的文件夹）当作项目'), None, None, None),
            'consent': ('consent', {}, None, None, None),
            'consent-usb': ('consent', dict(volume={**volume, 'fileSystem': 'exFAT', 'writeBack': 'no', 'freeBytes': 3 * gib}), None, None, None),
            'reading': ('running', {}, first(status='SCANNING', progress={**going, 'totalFiles': None, 'totalBytes': None}), None, None),
            'copying': ('running', {}, first(status='COPYING', progress=going), None, None),
            'ask': ('ask', {}, first(status='NEEDS_APPROVAL', ask=dict(id='q', files=15200, bytes=gib + (300 << 20))), {**plain, 'tier': 'confirm'}, None),
            'too-large': ('tooLarge', {}, first(status='TOO_LARGE', problem=trouble('LOCAL_PROJECT_TOO_LARGE')), huge_report, None),
            'too-large-flat': ('tooLarge', {}, first(status='TOO_LARGE', problem=trouble('LOCAL_PROJECT_TOO_LARGE')),
                               {**huge_report, 'largestDirs': [], 'truncated': True}, None),
            'failed-disk': ('failed', {}, first(status='FAILED', problem=trouble('LOCAL_PROJECT_DISK_FULL')), plain,
                            {**volume, 'freeBytes': gib, 'neededBytes': 4 * gib, 'enough': False}),
            'failed-moved': ('failed', {}, first(status='FAILED', problem=trouble('LOCAL_FOLDER_MISSING')), None, None),
            'now-git': ('failed', {}, first(status='FAILED', problem=trouble('LOCAL_FOLDER_IS_GIT')), None, None),
            'report-clean': ('report', {}, project(), plain, None),
            'report-full': ('report', {}, project(include=['网站旧版/keys.pem'], ignore=['/历年照片/']), full, None),
            'report-many': ('report', {}, project(), many, None),
            'report-stale': ('report', {}, project(problem=trouble('LOCAL_FOLDER_UNREADABLE')), full, {**volume, 'writeBack': 'no', 'fileSystem': 'exFAT'}),
            'report-gone': ('report', {}, project(problem=trouble('LOCAL_FOLDER_MISSING')), plain, None, gone),
            'report-unplugged': ('report', {}, project(), plain, None, unplugged),
            'report-half-deleted': ('report', {}, project(status='FAILED', problem=trouble('LOCAL_PROJECT_DELETE_FAILED', half)), None, None),
            'report-renamed': ('report', {}, project(problem=trouble('LOCAL_PROJECT_REMOVAL_STOPPED', renamed)), plain, None),
            'report-aside': ('report', {}, project(), plain, None, dict(state='there', message=None), [aside]),
            'offline': ('checking', None, None, None, None),
        }
        now = {}
        stored = 'D:\\\\资料\\\\.agenthub\\\\local\\\\0123456789ab'.replace('\\\\', '\\')
        branch = dict(kind='branches', text='有 1 个分支上的改动没有并进主线：agentoffice/run-x')
        kept = dict(kind='kept', text='有写回时替你留下的 2 个文件，是你自己的版本：说明.txt、章节/一.md', detail=stored)
        member = dict(kind='workTree', text='还有成员的工作目录连着这一份，里面有 1 个没提交的文件：草稿.txt。删了这一份以后就没人认这个工作目录了；程序自己不会删它，它会留在原来的地方',
                      detail='C:\\Temp\\agentoffice-run-0001\\checkout')
        older = '每个文件以前导入过的旧版本也在这一份里，没有逐个列出来，删除时会一起删掉。'
        last_one = f'这可能是这些文件的最后一份：里面有 18 个文件，存在 {stored}。'

        def refusal(folder, found=(branch, kept, member), digest='d1', changed=False):
            """`LocalCopyCheck` with its refusal; `folder` is None for a copy without a project."""
            said = [] if found else ['没有查到只在这一份里才有的东西。']
            if folder is None:
                said.append('程序已经不知道它当初是从哪个文件夹导入的，没法拿它和你的文件夹比。如果那个文件夹已经不在了，' + last_one)
            else:
                said.append('你自己的文件夹还在原来的位置，这次删除不会动它。' if folder['state'] == 'there' else folder['message'] + last_one)
            check = dict(digest=digest, path=stored, files=18, bytes=3 << 20, found=list(found), about=[*said, older], folder=folder, changed=changed)
            return dict(code='LOCAL_PROJECT_UNMERGED', error='还没有删，请先看清楚。', check=check)

        def answer(route):
            step_, inspection, shown, shown_report, disk = now['state'][:5]
            folder = now['state'][5] if len(now['state']) > 5 else dict(state='there', message=None)
            if route.request.method == 'DELETE':
                return route.fulfill(status=409, json=refusal(folder))
            if route.request.url.endswith('/inspect'):
                if inspection is None:
                    return route.abort()
                # A folder with a copy opens at once; its report is asked for from the overview instead.
                return route.fulfill(json={**look, **inspection, 'project': shown if shown and not shown['hasCopy'] else None})
            if route.request.url.endswith('/api/local-projects') and route.request.method == 'POST':
                return route.fulfill(status=202, json=dict(project=shown))
            return route.fulfill(json=dict(project=shown, report=shown_report, volume=disk or volume, defaultRules=skipped, folder=folder,
                                           setAside=now['state'][6] if len(now['state']) > 6 else []))

        page.route(re.compile(r'/api/local-projects(/inspect|/0123456789ab)?$'), answer)
        LUMA = """el => {
          const parse = c => { const m = c.match(/[\\d.]+/g).map(Number); return [m[0], m[1], m[2], m[3] ?? 1]; };
          const over = (a, b) => a.slice(0, 3).map((v, i) => v * a[3] + b[i] * (1 - a[3]));
          const lum = c => { const f = c.map(v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
          const bad = [];
          const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          while (walk.nextNode()) {
            const host = walk.currentNode.parentElement;
            if (!walk.currentNode.data.trim() || !host.getClientRects().length || host.closest('.sr-only, :disabled')) continue;
            const chain = []; for (let n = host; n; n = n.parentElement) chain.unshift(parse(getComputedStyle(n).backgroundColor));
            const back = chain.reduce((b, c) => over(c, b), [255, 255, 255]);
            const text = over(parse(getComputedStyle(host).color), back);
            const [hi, lo] = [lum(text), lum(back)].sort((a, b) => b - a);
            const ratio = (hi + .05) / (lo + .05);
            if (ratio < 4.5) bad.push(walk.currentNode.data.trim().slice(0, 20) + ' ' + ratio.toFixed(2));
          }
          return bad;
        }"""
        for width, height in ((1024, 720), (1440, 900)):
            page.set_viewport_size({'width': width, 'height': height})
            for theme in ('light', 'dark'):
                page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
                for name, state in states.items():
                    now['state'] = state
                    shown = state[2]
                    going['startedAt'] = int(page.evaluate('Date.now()')) - 95000
                    if shown and shown['hasCopy']:
                        # The report of a folder already imported, for the first folder of the overview.
                        real = next(p for p in page.kernel_get(url + 'api/local-projects').json()['projects'] if p['path'] == str(small))
                        now['state'] = (*state[:2], {**shown, 'id': real['id'], 'path': real['path']}, *state[3:])
                        page.route('**/api/local-projects/' + real['id'], answer)
                        page.get_by_test_id('project-overview').click()
                        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
                    else:
                        pick(where)
                        if state[0] == 'running':
                            step('running')
                    step(state[0])
                    if state[0] == 'checking':
                        expect(page.get_by_test_id('local-folder-error')).to_be_visible()
                    # Nothing that agrees to something, or starts something, has the focus to begin with.
                    expect(dialog.locator('h2')).to_be_focused()
                    if name == 'report-many':
                        rows = body.locator('ul').first
                        expect(rows.locator('input')).to_have_count(200)
                        expect(rows.locator('input:checked')).to_have_count(0)
                        assert rows.evaluate('e => e.scrollHeight > e.clientHeight'), 'a list of 200 does not scroll'
                        expect(body).to_contain_text('共 1,340 个，这里列出前 200 个')
                    if name == 'consent':
                        expect(body).to_contain_text('exFAT 或 FAT32 格式的 U 盘、移动硬盘一般能写回')
                        expect(body).to_contain_text('就会接着写完，或者把内容恢复成写回之前的')
                    if state[0] == 'consent':
                        expect(body.locator('li', has_text='默认不会另存：').locator('+ li')).to_have_text(re.compile('^导入过的内容会留在这个项目的内部历史里。.*现在没有办法单独清掉。'))
                    if name == 'consent-usb':
                        expect(body).to_contain_text('（exFAT 格式）不支持安全写回：可以导入，但成员的改动写不回去')
                        expect(body).not_to_contain_text('一般能写回')
                    if state[0] == 'noGit':
                        expect(page.get_by_test_id('git-install-guide')).to_be_visible()
                        expect(page.get_by_test_id('git-recheck')).to_be_enabled()
                    if state[0] == 'gitSilent':
                        expect(body).to_contain_text('Git 没有在 8 秒内回应，可能是电脑正忙。')
                        expect(page.get_by_test_id('git-install-guide')).to_have_count(0)
                        expect(page.get_by_test_id('git-ask-again')).to_be_enabled()
                    if name == 'report-full':
                        named = page.get_by_test_id('local-ignored-folders')
                        named.locator('summary').click()
                        expect(named.locator('li').nth(1)).to_have_text('策划/旧稿\\u202E/')
                        expect(named).to_contain_text('还有 1,201 个没有列出')
                        assert body.evaluate('e => e.scrollWidth <= e.clientWidth'), 'a long name widens the panel'
                    if name == 'report-clean':
                        page.get_by_test_id('local-skipped-names').locator('summary').click()
                    if name in ('report-gone', 'report-unplugged'):
                        expect(page.get_by_test_id('local-folder-away')).to_contain_text(state[5]['message'])
                        expect(page.get_by_test_id('local-folder-away').locator('svg')).to_have_count(1)
                        expect(page.get_by_test_id('local-folder-elsewhere')).to_be_visible()
                        expect(page.get_by_test_id('local-folder-refresh')).to_be_enabled()
                    if name == 'report-unplugged':
                        expect(body).not_to_contain_text('删除')
                    if name == 'report-aside':
                        told = page.get_by_test_id('local-set-aside')
                        expect(told).to_contain_text(aside['path'])
                        expect(told.locator('svg')).to_have_count(1)
                    if name in ('report-half-deleted', 'report-renamed'):
                        told = page.get_by_test_id('local-folder-problem')
                        expect(told).to_contain_text(state[2]['problem']['message'])
                        expect(told.locator('svg')).to_have_count(1)
                        expect(page.get_by_test_id('local-folder-refresh')).to_have_text('重新读取文件夹')
                        expect(page.get_by_test_id('local-folder-remove')).to_have_text('移除这个项目')
                        expect(body).not_to_contain_text('成员看到的还是之前的内容')
                    if name == 'report-half-deleted':
                        # The user agreed to it before: nothing goes on by that, they are asked about what is left.
                        expect(body).to_contain_text('软件不会自己接着删')
                        page.get_by_test_id('local-folder-remove').click()
                        expect(dialog.locator('h2')).to_have_text('移除这个项目？')
                        expect(page.get_by_test_id('local-folder-keep')).to_be_focused()
                        expect(page.get_by_test_id('local-folder-remove-lines')).to_contain_text(branch['text'])
                        page.get_by_test_id('local-folder-keep').click()
                        expect(page.get_by_test_id('local-folder-remove')).to_be_visible()
                    elif name in ('report-gone', 'report-unplugged'):
                        # What is in the copy is told before the yes, and it is left without one.
                        page.get_by_test_id('local-folder-remove').click()
                        expect(dialog.locator('h2')).to_have_text('移除这个项目？')
                        expect(page.get_by_test_id('local-folder-keep')).to_be_focused()
                        question = page.get_by_test_id('local-folder-remove-lines')
                        expect(question).to_contain_text('这可能是这些文件的最后一份')
                        expect(question).to_contain_text(branch['text'])
                        expect(question).not_to_contain_text('不会动')
                        still()
                        assert not (faint := question.evaluate(LUMA)), f'{name} {theme}: too faint: {faint}'
                        page.screenshot(path=out / f'state-{name}-remove-{theme}-{width}.png')
                        page.get_by_test_id('local-folder-keep').click()
                        expect(page.get_by_test_id('local-folder-remove')).to_be_visible()
                    if name == 'too-large':
                        box('历年照片/').check()
                    if name == 'report-full':
                        box('.env', exact=True).check()
                    if (width, theme) == (1024, 'light'):
                        if name in ('consent', 'ask', 'too-large', 'failed-disk', 'report-full'):
                            no_comes_first(name)
                        held_down(name)
                        if state[0] == 'consent':
                            to_the_end()
                            held_down(name + ', read to its end')
                            body.evaluate('e => { e.scrollTop = 0; }')
                        if name == 'ask':
                            box('历年照片/').check()
                            expect(dialog.get_by_role('button', name='去掉勾选的，重新导入')).to_be_visible()
                            held_down('ask, one folder left out')
                            box('历年照片/').uncheck()
                    still()
                    label = f'{name}-{theme}-{width}'
                    assert body.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), label + ' scrolls sideways'
                    area = dialog.bounding_box()
                    assert area['x'] >= 0 and area['y'] >= 0 and area['x'] + area['width'] <= width and area['y'] + area['height'] <= height, label + ' leaves the window'
                    low = dialog.evaluate(LUMA)
                    assert not low, f'{label}: contrast below 4.5: {low}'
                    unnamed = dialog.evaluate("e => [...e.querySelectorAll('button, input')].filter(b => !(b.labels?.length || b.textContent.trim() || b.ariaLabel)).length")
                    assert not unnamed, label + ' has a control without a name'
                    page.screenshot(path=out / f'state-{label}.png')
                    # Reached by the keyboard alone, and closed by it.
                    assert dialog.evaluate('e => e.contains(document.activeElement)'), label + ': focus is outside the panel'
                    if name == 'consent-usb':
                        agree('local-folder-agree')
                        expect(page.get_by_test_id('local-folder-error')).to_be_visible()
                    page.keyboard.press('Escape')
                    expect(dialog).to_have_count(0)
        assert not errors, errors
        # A consent that does not fit says so, and is agreed to only after its last line was in sight: by the wheel, by keys
        # alone, or in a window made larger. 1440 x 900 shows all of it.
        now['state'] = states['consent']
        yes, below = page.get_by_test_id('local-folder-agree'), page.get_by_test_id('local-folder-below')
        unread = '下面还有内容，请往下看。看到最后一项，才能点「开始导入」。'
        last = body.locator('li').last
        last_in_sight = lambda: last.evaluate("e => e.getBoundingClientRect().bottom <= e.closest('[data-testid=local-folder-body]').getBoundingClientRect().bottom + 1")
        top = lambda: body.evaluate('e => e.scrollTop')

        def looks(name):
            for theme in ('light', 'dark'):
                page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
                still()
                assert not dialog.evaluate(LUMA), name + ': contrast below 4.5'
                page.screenshot(path=out / f'more-{name}-{theme}.png')

        def is_unread(name):
            expect(below).to_have_text(unread)
            expect(below).to_be_in_viewport(ratio=1)
            expect(below.locator('svg')).to_be_visible()
            expect(yes).to_be_disabled()
            assert yes.evaluate('e => document.getElementById(e.getAttribute("aria-describedby")).textContent') == unread
            expect(page.get_by_test_id('local-folder-close')).to_be_enabled()
            assert not last_in_sight(), name + ': the last line is in sight and the button is still off'

        def is_read(name, said=''):
            expect(yes).to_be_enabled()
            expect(below).to_have_text(said)
            assert yes.evaluate('e => e !== document.activeElement'), name + ': the focus went to the button that agrees'

        for width in (1024, 1440):
            page.set_viewport_size({'width': width, 'height': 720})
            pick(where)
            step('consent')
            still()
            expect(dialog.locator('h2')).to_be_focused()
            is_unread(f'{width}')
            foot = dialog.locator('footer').bounding_box()
            looks(f'unread-{width}x720')
            body.hover()
            for _ in range(60):
                if last_in_sight():
                    break
                expect(yes).to_be_disabled()
                page.mouse.wheel(0, 10)
                still()
            is_read('wheel')
            expect(dialog.locator('h2')).to_be_focused()
            assert dialog.locator('footer').bounding_box() == foot, 'the line beside the buttons moves them'
            looks(f'read-{width}x720')
            page.mouse.wheel(0, -2000)
            still()
            assert top() == 0
            is_read('back at the top', '下面还有内容，请往下看。')
            looks(f'back-{width}x720')
            page.keyboard.press('Escape')
            expect(dialog).to_have_count(0)
        page.set_viewport_size({'width': 1024, 'height': 720})
        count = len(agreed)
        for key in ('ArrowDown', 'PageDown', 'Space', 'End'):
            pick(where)
            step('consent')
            still()
            page.keyboard.press('Tab')
            expect(body).to_be_focused()
            is_unread(key)
            for _ in range(60):
                if last_in_sight():
                    break
                page.keyboard.press(key)
                still()
            is_read(key)
            expect(body).to_be_focused()
            page.keyboard.press('Enter')
            page.keyboard.press('Tab')
            expect(page.get_by_test_id('local-folder-close')).to_be_focused()
            page.keyboard.press('Tab')
            expect(yes).to_be_focused()
            page.keyboard.press('Escape')
            expect(dialog).to_have_count(0)
        pick(where)
        step('consent')
        still()
        is_unread('before the window grows')
        page.set_viewport_size({'width': 1440, 'height': 900})
        still()
        assert last_in_sight(), 'the consent does not fit 1440 x 900'
        is_read('the window grew')
        looks('fits-1440x900')
        page.keyboard.press('Escape')
        expect(dialog).to_have_count(0)
        settled()
        assert len(agreed) == count, 'reading agreed for the user'
        assert not errors, errors
        print('PASS: a consent that does not fit says so in words, and is agreed to only once its last line was in sight')
        # Closed by a key that stays down, the panel gives the focus back to a button of the title bar: that one does nothing.
        page.set_viewport_size({'width': 1024, 'height': 720})
        opener = page.get_by_test_id('topbar-open-workspace-button')
        close = page.get_by_test_id('local-folder-close')
        picks = lambda: page.evaluate('window.__picks')
        for name, label in (('consent', '取消'), ('copying', '收起')):
            for by_key in (False, True):
                now['state'] = states[name]
                page.evaluate('p => { window.__picked = p; }', where)
                count = picks()
                if by_key:
                    opener.focus()
                    page.keyboard.press('Enter')
                else:
                    opener.click()
                step(states[name][0])
                assert picks() == count + 1, f'{name}: one press asks for a folder once'
                expect(close).to_have_text(label)
                held_close(close, opener, picks, f'{label}, opened by {"key" if by_key else "mouse"}')
                expect(dialog).to_have_count(0)
                if name == 'copying':
                    sockets[-1].send(json.dumps(dict(type='LOCAL_PROJECT_UPDATED', id=base['id'], project=None)))
                    expect(pill).to_have_count(0)
        # Opened from the menu of the desktop app (Ctrl+O is its shortcut), the focus goes back to whatever had it: a button
        # nobody thought of here, or the message box.
        now['state'] = states['consent']
        clicks_on('footer-agents-popover-trigger')
        composer = page.get_by_test_id('composer-textarea')
        composer.fill('草稿')
        for landing in (page.get_by_test_id('footer-agents-popover-trigger'), composer):
            count = picks()
            landing.focus()
            page.evaluate("window.__menu('open-workspace')")
            step('consent')
            held_close(close, landing, lambda: (picks(), page.evaluate('window.__on')), 'opened from the menu')
            expect(dialog).to_have_count(0)
            expect(landing).to_be_focused()
            assert picks() == count + 1, 'the menu asks for a folder once'
        expect(composer).to_have_value('草稿')
        composer.fill('')
        # As a screen reader presses it.
        now['state'] = states['consent']
        opener.evaluate('e => e.click()')
        step('consent')
        page.keyboard.press('Escape')
        expect(dialog).to_have_count(0)
        # Two imports put away: closing the one opened from the title bar does not open the other.
        second = '0123456789ac'
        page.route(re.compile(f'/api/local-projects/{second}$'), answer)
        imports = [{**states['copying'][2], 'id': i, 'path': f'D:\\{n}'} for i, n in ((base['id'], '甲'), (second, '乙'))]
        for shown in imports:
            now['state'] = ('running', {}, shown, None, None)
            pick(shown['path'])
            step('running')
            page.keyboard.press('Escape')
            expect(dialog).to_have_count(0)
        now['state'] = ('running', {}, imports[0], None, None)
        pill.focus()
        page.keyboard.press('Enter')
        step('running')
        expect(body).to_contain_text(imports[0]['path'])
        expect(pill).to_contain_text('乙')
        clicks_on('local-import-pill')
        held_close(close, pill, lambda: page.evaluate('window.__on'), 'title bar')
        expect(dialog).to_have_count(0)
        for shown in imports:
            sockets[-1].send(json.dumps(dict(type='LOCAL_PROJECT_UPDATED', id=shown['id'], project=None)))
        expect(pill).to_have_count(0)
        # A report opened from the overview gives the focus back to the button of the overview.
        page.unroute('**/api/local-projects/' + real['id'])
        page.get_by_test_id('project-overview').click()
        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
        step('report')
        clicks_on('project-overview')
        held_close(close, page.get_by_test_id('project-overview'), lambda: page.evaluate('window.__on'), 'overview')
        expect(overview).to_be_hidden()
        # Closed while its report is still on the way: the button that has the focus stays the same when the report comes.
        asked = []
        page.route('**/api/local-projects/' + real['id'], asked.append)
        page.get_by_test_id('project-overview').click()
        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
        step('report')
        expect(page.get_by_test_id('local-folder-report')).to_have_count(0)
        close.focus()
        page.wait_for_function('() => document.activeElement?.dataset.testid === "local-folder-close"')
        for request in asked:
            request.continue_()
        expect(page.get_by_test_id('local-folder-report')).to_be_visible()
        expect(close).to_be_focused()
        clicks_on('project-overview')
        held_close(close, page.get_by_test_id('project-overview'), lambda: page.evaluate('window.__on'), 'report on its way')
        expect(dialog).to_have_count(0)
        page.unroute('**/api/local-projects/' + real['id'])
        # The ledger, closed the same way, gives it back to the wallet.
        wallet = page.get_by_test_id('wallet-chip')
        wallet.click()
        page.get_by_test_id('wallet-open-ledger').click()
        clicks_on('wallet-chip')
        held_close(page.get_by_role('button', name='关闭账本'), wallet, lambda: page.evaluate('window.__on'), 'wallet')
        expect(page.get_by_test_id('wallet-popover')).to_have_count(0)
        assert not errors, errors
        print('PASS: a key held down closes the panel and does nothing on the button that gets the focus back')

        # The title bar with long names: how it went is always in sight, in words and in the shape of the icon.
        IN_SIGHT = """el => {
          const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          let text = '';
          while (walk.nextNode()) {
            const range = document.createRange();
            for (let i = 0; i < walk.currentNode.data.length; i++) {
              range.setStart(walk.currentNode, i); range.setEnd(walk.currentNode, i + 1);
              const r = range.getBoundingClientRect();
              let shown = r.width > 0;
              for (let n = walk.currentNode.parentElement; shown && n; n = n.parentElement)
                if (getComputedStyle(n).overflowX !== 'visible') { const b = n.getBoundingClientRect(); shown = r.left >= b.left - 1 && r.right <= b.right + 1; }
              if (shown) text += walk.currentNode.data[i];
            }
          }
          return text;
        }"""
        names = {20: '2026年活动策划与素材整理历年照片合同', 60: '2026年活动策划与素材整理含历年照片合同扫描件和往来邮件备份以及各地分公司联系人的完整名单第三版请勿外传仅供内部归档用'}
        ends = {'ask': states['ask'][2], 'failed': states['failed-disk'][2], 'done': project()}
        words = {'ask': '需要你确认', 'failed': '没有导入成功', 'done': '导入好了'}
        page.set_viewport_size({'width': 1024, 'height': 720})
        for length, long_name in names.items():
            path = 'D:\\' + long_name
            now['state'] = ('running', {}, {**states['copying'][2], 'path': path}, None, None)
            pick(path)
            step('running')
            page.keyboard.press('Escape')
            expect(pill).to_have_attribute('data-state', 'running')
            seen = {}
            for state, ended in ends.items():
                sockets[-1].send(json.dumps(dict(type='LOCAL_PROJECT_UPDATED', id=base['id'], project={**ended, 'path': path})))
                expect(pill).to_have_attribute('data-state', state)
                expect(dialog).to_have_count(0)
                seen[state] = (pill.evaluate(IN_SIGHT), pill.locator('svg').inner_html())
                for theme in ('light', 'dark'):
                    page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
                    still()
                    page.screenshot(path=out / f'pill-{length}-{state}-{theme}.png', clip=dict(x=0, y=0, width=1024, height=48))
            for state, word in words.items():
                assert word in seen[state][0], f'{length} characters, {state}: only this is in sight: {seen[state][0]}'
            assert len({text for text, _ in seen.values()}) == 3 == len({icon for _, icon in seen.values()}), f'{length} characters: outcomes look the same: {seen}'
            sockets[-1].send(json.dumps(dict(type='LOCAL_PROJECT_UPDATED', id=base['id'], project=None)))
            expect(pill).to_have_count(0)
        # A project whose folder is gone is removed by a yes to the list of what is in its copy, and by nothing else.
        now['state'] = (*states['report-gone'][:2], {**states['report-gone'][2], 'id': real['id'], 'path': real['path']}, *states['report-gone'][3:])
        removals, planning = [], [True]

        def removal(route):
            if route.request.method != 'DELETE':
                return answer(route)
            removals.append(route.request.url.split(real['id'])[1])
            if planning:
                return route.fulfill(status=409, json=dict(code='LOCAL_PROJECT_IN_USE', error='这个文件夹正在派工或规划，或者还有一轮任务没结束，或者程序正在整理保存的那一份。请等它结束或取消后再试，你的文件夹没有动过'))
            if removals[-1] == '':
                return route.fulfill(status=409, json=refusal(gone))
            if removals[-1] == '?seen=d1':
                return route.fulfill(status=409, json=refusal(gone, (branch, kept, member, dict(kind='files', text='有 1 个文件和主线上记录的不一样，或者没有记录过：论文.txt')), 'd2', True))
            return route.fulfill(json=dict(ok=True))

        def both(name, at=None):
            """Light, dark, and without any colour."""
            for theme in ('light', 'dark'):
                page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
                still()
                (at or page).screenshot(path=out / f'r2-{name}-{theme}.png')
            page.evaluate("document.documentElement.style.filter = 'grayscale(1)'")
            (at or page).screenshot(path=out / f'r2-{name}-grey.png')
            page.evaluate("document.documentElement.style.filter = ''")

        def twice(first, second, no, asked):
            """Two clicks at the place of `first`, 700 ms apart, with a hand that does not move."""
            spot = first.bounding_box()
            x, y = spot['x'] + spot['width'] / 2, spot['y'] + spot['height'] / 2
            page.mouse.move(x, y)
            page.mouse.click(x, y)
            expect(second).to_be_visible()
            expect(no).to_be_focused()
            page.wait_for_timeout(700)
            there = second.bounding_box()
            assert not (there['x'] <= x <= there['x'] + there['width'] and there['y'] <= y <= there['y'] + there['height']), 'the yes is where the user clicked'
            count = len(asked)
            page.mouse.click(x, y)
            page.wait_for_timeout(300)
            assert len(asked) == count, asked
        page.route(re.compile('/api/local-projects/' + real['id']), removal)
        page.get_by_test_id('project-overview').click()
        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
        step('report')
        assert removals == []
        yes = page.get_by_test_id('local-folder-remove-yes')
        page.get_by_test_id('local-folder-remove').click()
        expect(page.get_by_test_id('local-folder-error')).to_contain_text('正在派工或规划')
        expect(yes).to_have_count(0)
        both('in-use')
        page.get_by_test_id('local-folder-keep').click()
        planning.clear()
        twice(page.get_by_test_id('local-folder-remove'), yes, page.get_by_test_id('local-folder-keep'), removals)
        if not yes.count():
            # The second click was a no.
            page.get_by_test_id('local-folder-remove').click()
        expect(yes).to_have_text('里面的东西不要了，移除')
        both('project-gone')
        size = page.viewport_size
        for width, height in SIZES:
            page.set_viewport_size(dict(width=width, height=height))
            page.get_by_test_id('local-folder-keep').click()
            expect(page.get_by_test_id('local-folder-remove')).to_be_visible()
            still()
            spot = page.get_by_test_id('local-folder-remove').bounding_box()
            page.get_by_test_id('local-folder-remove').click()
            expect(yes).to_be_visible()
            there = yes.bounding_box()
            assert there['y'] + there['height'] <= height, (width, height, there)
            assert spot['x'] >= there['x'] + there['width'] + 8 or spot['x'] + spot['width'] + 8 <= there['x'], f'{width}x{height}: 移除 at {spot} and the yes at {there} are in one column'
        page.set_viewport_size(size)
        press_meant(page, yes)
        expect(page.get_by_test_id('copy-changed')).to_be_visible()
        both('project-changed')
        yes.click()
        expect(page.get_by_test_id('copy-not-moved')).to_be_visible()
        assert [one for one in removals if one] == ['?seen=d1'], removals
        page.mouse.move(5, 5)
        yes.click()
        expect(dialog).to_have_count(0)
        assert [one for one in removals if one] == ['?seen=d1', '?seen=d2'], removals
        # The copies no project uses, in the settings.
        asked = []
        leftover = dict(name='0123456789ab', path=stored, state='checked', since=1798000000000, why=None, found=[branch, member], files=18, bytes=3 << 20, checkedAt=1798000000000)
        half = {**leftover, 'name': '0123456789ac.deleting', 'state': 'half', 'why': '还有内容没删掉', 'found': []}
        unread = {**leftover, 'name': '0123456789ad', 'state': 'unchecked', 'why': '有程序正在用它', 'found': [], 'files': None, 'bytes': None, 'checkedAt': None}
        cleared = [dict(path=stored.replace('ab', 'ff'), bytes=1 << 20, why='你在设置里删除的；当时没有查到只在这一份里才有的东西', at=1798000000000)]

        def leftovers(route):
            if route.request.method == 'DELETE':
                asked.append(route.request.url.split('/leftovers/')[1])
                if '?seen=d1' in route.request.url:
                    return route.fulfill(json=dict(ok=True))
                return route.fulfill(status=409, json=refusal(None))
            gone_now = any('?seen=' in one for one in asked)
            return route.fulfill(json=dict(checkedAt=1798000000000, problem=None, copies=[half, unread] if gone_now else [leftover, half, unread], cleared=cleared))
        page.route(re.compile('/api/local-projects/leftovers'), leftovers)
        page.keyboard.press('Escape')
        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-update').click()
        listed = page.get_by_test_id('leftover-copies')
        expect(listed).to_contain_text(branch['text'])
        both('leftovers', listed)
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            assert not (faint := listed.evaluate(LUMA)), f'leftovers {theme}: too faint: {faint}'
        yes = page.get_by_test_id('leftover-remove-yes')
        delete = page.get_by_test_id('leftover-remove').first
        delete.scroll_into_view_if_needed()
        twice(delete, yes, page.get_by_test_id('leftover-keep'), asked)
        if not yes.count():
            delete.click()
        expect(yes).to_be_visible()
        question = page.get_by_test_id('leftover-question')
        both('leftover-question')
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            assert not (faint := question.evaluate(LUMA)), f'leftover question {theme}: too faint: {faint}'
        # The no comes first for the Tab key.
        expect(page.get_by_test_id('leftover-keep')).to_be_focused()
        page.keyboard.press('Tab')
        expect(yes).to_be_focused()
        assert all('seen' not in one for one in asked), asked
        page.mouse.move(5, 5)
        yes.click()
        expect(page.get_by_test_id('leftover-copy')).to_have_count(2)
        assert asked[-1] == '0123456789ab?seen=d1', asked
        page.unroute(re.compile('/api/local-projects/leftovers'))
        # Two copies one after the other: the click for the second one is no yes to the first, whenever it comes.
        draft = dict(kind='files', text='有 1 个文件和主线上记录的不一样，或者没有记录过：草稿.txt')
        shapes = [(draft,), (), (branch,), (draft, branch), (branch, kept, member)]
        inside, wanted = [draft], []

        def two_rows(route):
            if route.request.method == 'DELETE':
                wanted.append(route.request.url.split('/leftovers/')[1])
                return route.fulfill(json=dict(ok=True)) if '?seen=' in wanted[-1] else route.fulfill(status=409, json=refusal(None, inside))
            many = [{**leftover, 'name': f'0123456789{n:02x}', 'path': stored[:-2] + f'{n:02x}', 'found': inside} for n in range(12)]
            return route.fulfill(json=dict(checkedAt=1798000000000, problem=None, copies=many, cleared=[]))
        page.route(re.compile('/api/local-projects/leftovers'), two_rows)
        hit = []
        for inside, wait in [(shapes[0], ms) for ms in (300, 500, 700, 900, 1200)] + [(shape, 800) for shape in shapes[1:]]:
            page.keyboard.press('Escape')
            page.keyboard.press('Escape')
            page.keyboard.press('Control+,')
            page.get_by_test_id('settings-tab-update').click()
            rows = page.get_by_test_id('leftover-remove')
            expect(rows).to_have_count(12)
            rows.nth(1).scroll_into_view_if_needed()
            page.wait_for_timeout(200)
            one, two = (rows.nth(n).bounding_box() for n in (0, 1))
            page.mouse.move(one['x'] + one['width'] / 2, one['y'] + one['height'] / 2)
            page.mouse.click(one['x'] + one['width'] / 2, one['y'] + one['height'] / 2)
            page.mouse.move(two['x'] + two['width'] / 2, two['y'] + two['height'] / 2, steps=5)
            page.wait_for_timeout(wait)
            page.mouse.click(two['x'] + two['width'] / 2, two['y'] + two['height'] / 2)
            page.wait_for_timeout(300)
            assert wanted
            hit += [(len(inside), wait, one) for one in wanted if 'seen' in one]
            wanted.clear()
        assert not hit, f'after 删除… of the first copy, a click at 删除… of the second deleted the first (kinds found, ms between, what was sent): {hit}'
        # In a window of any size the yes is nowhere where a copy is asked about, and the no has the focus.
        size = page.viewport_size
        yes, no = page.get_by_test_id('leftover-remove-yes'), page.get_by_test_id('leftover-keep')
        for width, height in SIZES:
            page.set_viewport_size(dict(width=width, height=height))
            page.wait_for_timeout(200)
            if question.count():
                page.keyboard.press('Escape')
                expect(question).to_have_count(0)
            for nth in (0, 5, 11):
                rows.nth(nth).scroll_into_view_if_needed()
                page.wait_for_timeout(100)
                spots = [spot for n in range(12) if (spot := rows.nth(n).bounding_box())]
                rows.nth(nth).click()
                expect(yes).to_be_visible()
                expect(no).to_be_focused()
                page.wait_for_timeout(300)
                there, refuse = yes.bounding_box(), no.bounding_box()
                assert 0 <= there['x'] and there['y'] + there['height'] <= height and refuse['x'] + refuse['width'] <= width, (width, height, there, refuse)
                for spot in spots:
                    apart = spot['x'] >= there['x'] + there['width'] + 8 or spot['x'] + spot['width'] + 8 <= there['x']
                    assert apart, f'{width}x{height}: 删除… at {spot} and the yes at {there} are in one column'
                page.keyboard.press('Escape')
                expect(question).to_have_count(0)
            if width in (960, 420):
                rows.nth(0).click()
                expect(yes).to_be_visible()
                page.wait_for_timeout(300)
                page.screenshot(path=out / f'r3-question-{width}.png')
                page.keyboard.press('Escape')
                expect(question).to_have_count(0)
        page.set_viewport_size(size)
        assert not [one for one in wanted if 'seen' in one], wanted
        page.unroute(re.compile('/api/local-projects/leftovers'))
        # The look and the deletion tell how far they are; only the look can be stopped.
        held, stops = [], []
        renamed = {**leftover, 'name': '0123456789ae.deleting', 'state': 'renamed', 'why': '没删成，文件夹现在叫 0123456789ae.deleting，在 ' + stored[:-2] + 'ae.deleting'}

        def slow(route):
            if route.request.method == 'DELETE':
                return held.append(route)
            return route.fulfill(json=dict(checkedAt=1798000000000, problem=None, copies=[leftover, renamed], cleared=[]))

        def stop(route):
            stops.append(route.request.url)
            route.fulfill(json=dict(project=None))

        def wait_for(what):
            for _ in range(100):
                if what():
                    return
                page.wait_for_timeout(50)
            raise AssertionError(f'never came: {held} {stops}')

        def moved_on(step, files, total=None):
            sockets[-1].send(json.dumps(dict(type='LOCAL_COPY_PROGRESS', id=leftover['name'], step=step, files=files, total=total)))
        page.route(re.compile('/api/local-projects/leftovers'), slow)
        page.route(re.compile('/api/local-projects/' + leftover['name'] + '/cancel'), stop)
        page.keyboard.press('Escape')
        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-update').click()
        rows = page.get_by_test_id('leftover-remove')
        expect(rows).to_have_count(2)
        expect(listed).to_contain_text('没删成，文件夹现在叫 0123456789ae.deleting')
        both('leftover-renamed', listed)
        rows.first.click()
        wait_for(lambda: held)
        moved_on('looking', 23456)
        told = page.get_by_test_id('copy-progress')
        expect(told).to_contain_text('已经看了 23,456 个文件')
        expect(yes).to_have_count(0)
        both('leftover-looking')
        no.click()
        wait_for(lambda: stops)
        expect(no).to_have_text('正在取消…')
        held.pop().fulfill(status=409, json=dict(code='LOCAL_PROJECT_CANCELLED', error='已取消，这一份什么都没有动'))
        expect(question).to_have_count(0)
        expect(page.get_by_test_id('leftover-said')).to_have_text('已取消，什么都没有动。')
        rows.first.click()
        wait_for(lambda: held)
        held.pop().fulfill(status=409, json=refusal(None))
        expect(yes).to_be_visible()
        press_meant(page, yes)
        wait_for(lambda: held)
        assert held[0].request.url.endswith('?seen=d1'), held[0].request.url
        moved_on('deleting', 1234, 56789)
        expect(told).to_contain_text('现在不能中断')
        expect(told).to_contain_text('已经删掉 1,234 个文件，一共 56,789 个')
        expect(no).to_be_disabled()
        both('leftover-deleting')
        page.keyboard.press('Escape')
        page.wait_for_timeout(200)
        expect(told).to_be_visible()
        held.pop().fulfill(json=dict(ok=True))
        expect(question).to_have_count(0)
        page.unroute(re.compile('/api/local-projects/leftovers'))
        page.unroute(re.compile('/api/local-projects/' + leftover['name'] + '/cancel'))
        page.keyboard.press('Escape')
        print('PASS: asking about one copy and then clicking at another one deletes neither, in a window of any size; a look can be stopped, a deletion says that it cannot')
        print('PASS: two clicks at one place, 700 ms apart, delete nothing; a yes is for the list that was shown; leftover copies tell what is in them')
        print('PASS: a folder that is gone or unplugged is told as such; removing the project takes a yes of its own')
        assert not errors, errors
        print('PASS: title bar with names of 20 and 60 characters: a question, a failure and a success differ in words and icon')
        print(f'PASS: {len(states)} states of the panel in both themes at 1024 and 1440: no overflow, contrast, names, focus, Escape, no first, keys held down')

        # L9B: Settings -> Local Folders tab and WriteBack receipt file groups + conflict review.
        CONTRAST_REPORT = """el => {
          const parse = c => { const m = c.match(/[\\d.]+/g).map(Number); return [m[0], m[1], m[2], m[3] ?? 1]; };
          const over = (a, b) => a.slice(0, 3).map((v, i) => v * a[3] + b[i] * (1 - a[3]));
          const lum = c => { const f = c.map(v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
          const bgOf = host => { const chain = []; for (let n = host; n; n = n.parentElement) chain.unshift(parse(getComputedStyle(n).backgroundColor)); return chain.reduce((b, c) => over(c, b), [255, 255, 255]); };
          const ratioOf = (fg, bg) => { const [hi, lo] = [lum(fg), lum(bg)].sort((a, b) => b - a); return (hi + .05) / (lo + .05); };
          let minText = 21, minIcon = 21;
          const badText = [], badIcon = [];
          const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          while (walk.nextNode()) {
            const host = walk.currentNode.parentElement;
            if (!walk.currentNode.data.trim() || !host.getClientRects().length || host.closest('.sr-only, :disabled')) continue;
            const back = bgOf(host);
            const r = ratioOf(over(parse(getComputedStyle(host).color), back), back);
            if (r < minText) minText = r;
            if (r < 4.5) badText.push(walk.currentNode.data.trim().slice(0, 20) + ' ' + r.toFixed(2));
          }
          for (const svg of el.querySelectorAll('svg')) {
            if (!svg.getClientRects().length || svg.closest('.sr-only, :disabled')) continue;
            const back = bgOf(svg);
            const r = ratioOf(over(parse(getComputedStyle(svg).color), back), back);
            if (r < minIcon) minIcon = r;
            if (r < 3.0) badIcon.push(r.toFixed(2));
          }
          return { minText: Number(minText.toFixed(2)), minIcon: Number(minIcon.toFixed(2)), badText, badIcon };
        }"""

        # 1) Settings -> 本地文件夹
        page.set_viewport_size({'width': 1280, 'height': 860})
        page.unroute(re.compile('/api/local-projects/' + real['id']))
        l9b_refreshes = []
        l9b_removals = []
        real_now = next(p for p in page.kernel_get(url + 'api/local-projects').json()['projects'] if p['path'] == str(large))
        l9b_id = real_now['id']

        def l9b_refresh_route(route):
            l9b_refreshes.append(route.request.url)
            return route.fulfill(json=dict(project=real_now))

        def l9b_remove_route(route):
            if route.request.method != 'DELETE':
                return route.continue_()
            l9b_removals.append(route.request.url)
            return route.fulfill(status=409, json=refusal(dict(state='there', message=None)))

        page.route(re.compile(f'/api/local-projects/{l9b_id}/refresh$'), l9b_refresh_route)
        page.route(re.compile(f'/api/local-projects/{l9b_id}$'), l9b_remove_route)
        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-localFolders').click()
        sf = page.get_by_test_id('settings-local-folders')
        expect(sf).to_be_visible()
        row = sf.locator(f'[data-testid="settings-local-folder-item"][data-project-id="{l9b_id}"]')
        expect(row).to_be_visible()
        expect(row.get_by_test_id('settings-local-path')).to_contain_text(large.name)
        expect(row.get_by_test_id('settings-local-status')).to_contain_text('已就绪')
        expect(row.get_by_test_id('settings-local-status').locator('svg')).to_have_count(1)
        expect(row.get_by_test_id('settings-local-sync-time')).to_contain_text('上次同步：')
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            cr = sf.evaluate(CONTRAST_REPORT)
            assert not cr['badText'] and not cr['badIcon'], f'settings-local-folders {theme}: {cr}'
            print(f'L9B CONTRAST settings-local-folders {theme}: minText={cr["minText"]} minIcon={cr["minIcon"]}')
            page.screenshot(path=out / f'l9b-settings-local-folders-{theme}.png')
        row.get_by_test_id('settings-local-refresh').click()
        for _ in range(50):
            if l9b_refreshes:
                break
            page.wait_for_timeout(50)
        assert len(l9b_refreshes) == 1, l9b_refreshes
        row.get_by_test_id('settings-local-remove').click()
        rm_dlg = page.get_by_test_id('settings-local-remove-dialog')
        expect(rm_dlg).to_be_visible()
        expect(rm_dlg).to_contain_text('不碰用户自己的文件夹')
        expect(rm_dlg).to_contain_text(branch['text'])
        expect(page.get_by_test_id('settings-local-keep')).to_be_focused()
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            cr = rm_dlg.evaluate(CONTRAST_REPORT)
            assert not cr['badText'] and not cr['badIcon'], f'settings-remove-dialog {theme}: {cr}'
        page.screenshot(path=out / 'l9b-settings-remove-dialog-dark.png')
        page.get_by_test_id('settings-local-keep').click()
        expect(rm_dlg).to_have_count(0)
        assert all('seen=' not in u for u in l9b_removals), l9b_removals
        page.keyboard.press('Escape')
        page.unroute(re.compile(f'/api/local-projects/{l9b_id}/refresh$'))
        page.unroute(re.compile(f'/api/local-projects/{l9b_id}$'))
        print('PASS: L9B Settings local folders tab (path, status shape+text, sync time, refresh, L13b removal confirm)')

        # 2) DeliveryBoard WriteBack file groups + conflict review
        sessions_now = page.kernel_get(url + 'api/sessions').json()['sessions']
        small_session = next(s for s in sessions_now if s['workspacePath'] == str(small))
        l9b_wb_written = dict(
            id='wb-l9b-1',
            state='written',
            at=1798000000000,
            message='已写回你的文件夹：改了 6 个文件、新建 1 个、删除 1 个。',
            files=[dict(path=f'src/file-{i}.ts', kind='added' if i == 1 else 'deleted' if i == 8 else 'modified') for i in range(1, 9)],
            fileCount=8,
            userChangedElsewhere=['notes/mine.md'],
            kept=['docs/odd\u202ename.txt'],
            busy=['locked.xlsx'],
            notRestored=[],
            rescued=[stored + '\\history\\wb-l9b-1\\old.txt'],
        )
        l9b_wb_conflict = dict(
            id='wb-l9b-2',
            state='conflict',
            at=1798000000000,
            message='没有写回，你的文件夹保持原样。',
            conflicts=[
                dict(path='a.txt', text='你也改了它', canUseMember=True),
                dict(path='b.txt', text='你已经把它删掉或改名了', canUseMember=True),
            ],
            canOverwrite=True,
        )
        l9b_deliveries = [
            dict(
                sessionId=small_session['id'], runId='run-l9b-written', revision=1, reason='MERGED',
                execution='returned', review='passed', integration='merged', completed=1, total=1,
                authorized=[], verified=[], canCheck=False, attention=False, targetKind='localFolder',
                writeBack=l9b_wb_written,
            ),
            dict(
                sessionId=small_session['id'], runId='run-l9b-conflict', revision=2, reason='AWAITING_MERGE',
                execution='returned', review='passed', integration='pending', completed=1, total=1,
                authorized=[], verified=[], canCheck=False, attention=True, targetKind='localFolder',
                writeBack=l9b_wb_conflict,
            ),
        ]
        l9b_recoveries = [
            dict(
                sessionId=small_session['id'], workspace=str(small), runId='run-l9b-conflict',
                goal='冲突演示', phase='REVIEWED', revision=2, expectedSha='a' * 40,
                reason='写回遇到冲突', tasks=[], actions=['end', 'publish', 'overwrite'],
                targetKind='localFolder', writeBack=l9b_wb_conflict, shown='shown-digest-1',
            ),
        ]
        page.route(re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries$'),
                   lambda route: route.fulfill(json=dict(recoveries=l9b_recoveries, deliveries=l9b_deliveries)))
        tab(git).click()
        tab(small).click()
        wb_groups = page.get_by_test_id('wb-file-groups').first
        expect(wb_groups).to_be_visible()
        for key in ('files', 'elsewhere', 'kept', 'busy', 'rescued'):
            expect(wb_groups.get_by_test_id(f'wb-group-{key}')).to_be_visible()
        expect(wb_groups.get_by_test_id('wb-group-notRestored')).to_have_count(0)
        icon_shapes = [wb_groups.get_by_test_id(f'wb-group-{k}').locator('svg').first.inner_html() for k in ('files', 'elsewhere', 'kept', 'busy', 'rescued')]
        assert len(set(icon_shapes)) == 5, 'group icons must have distinct shapes'
        expect(wb_groups.get_by_test_id('wb-group-files')).to_contain_text('src/file-5.ts')
        expect(wb_groups.get_by_test_id('wb-group-files')).not_to_contain_text('src/file-6.ts')
        expect(wb_groups.get_by_test_id('wb-group-expand-files')).to_contain_text('还有 3 个')
        wb_groups.get_by_test_id('wb-group-expand-files').click()
        expect(wb_groups.get_by_test_id('wb-group-files')).to_contain_text('src/file-8.ts')
        expect(wb_groups.get_by_test_id('wb-group-kept')).to_contain_text('docs/odd\\u202Ename.txt')
        assert wb_groups.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), 'wb-file-groups overflows horizontally'
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            cr = wb_groups.evaluate(CONTRAST_REPORT)
            assert not cr['badText'] and not cr['badIcon'], f'wb-file-groups {theme}: {cr}'
            print(f'L9B CONTRAST wb-file-groups {theme}: minText={cr["minText"]} minIcon={cr["minIcon"]}')
            wb_groups.screenshot(path=out / f'l9b-writeback-groups-{theme}.png')
        page.unroute(re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries$'))
        assert not errors, errors
        print('PASS: L9B WriteBack receipt file groups, folding, safe names, and contrast')

        # L9D: WriteBack receipt with both denied and busy groups
        l9d_wb_denied_busy = dict(
            id='wb-l9d-1',
            state='failed',
            at=1798000000000,
            message='没有写回，你的文件夹保持原样。系统不让程序读取“sub/no-access.txt、locked-dir/doc.md”。“open-elsewhere.xlsx”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。',
            denied=['sub/no-access.txt', 'locked-dir/doc.md'],
            busy=['open-elsewhere.xlsx'],
        )
        l9d_deliveries = [
            dict(
                sessionId=small_session['id'], runId='run-l9d-denied-busy', revision=3, reason='AWAITING_MERGE',
                execution='returned', review='passed', integration='pending', completed=1, total=1,
                authorized=[], verified=[], canCheck=False, attention=True, targetKind='localFolder',
                writeBack=l9d_wb_denied_busy,
            ),
        ]
        page.route(re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries$'),
                   lambda route: route.fulfill(json=dict(recoveries=[], deliveries=l9d_deliveries)))
        tab(git).click()
        tab(small).click()
        wb_l9d = page.get_by_test_id('wb-file-groups').first
        expect(wb_l9d).to_be_visible()
        wb_denied = wb_l9d.get_by_test_id('wb-group-denied')
        wb_busy = wb_l9d.get_by_test_id('wb-group-busy')
        expect(wb_denied).to_be_visible()
        expect(wb_busy).to_be_visible()
        expect(wb_denied).to_contain_text('系统不让读写的文件（多半没有权限，或文件夹不可写）')
        expect(wb_denied.get_by_test_id('wb-group-count-denied')).to_contain_text('2 项')
        expect(wb_denied).to_contain_text('sub/no-access.txt')
        expect(wb_busy).to_contain_text('被占用的文件')
        expect(wb_busy.get_by_test_id('wb-group-count-busy')).to_contain_text('1 项')
        expect(wb_busy).to_contain_text('open-elsewhere.xlsx')
        denied_icon = wb_denied.locator('svg').first.get_attribute('data-icon')
        busy_icon = wb_busy.locator('svg').first.get_attribute('data-icon')
        assert denied_icon and busy_icon and denied_icon != busy_icon, f'data-icon must differ: denied={denied_icon} busy={busy_icon}'
        assert wb_denied.locator('svg').first.inner_html() != wb_busy.locator('svg').first.inner_html(), 'denied and busy svg shapes must differ'
        assert wb_l9d.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), 'l9d wb-file-groups overflows horizontally'
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            cr = wb_denied.evaluate(CONTRAST_REPORT)
            assert not cr['badText'] and not cr['badIcon'], f'wb-group-denied {theme}: {cr}'
            print(f'L9D CONTRAST wb-group-denied {theme}: minText={cr["minText"]} minIcon={cr["minIcon"]}')
            wb_l9d.screenshot(path=out / f'l9d-writeback-denied-busy-{theme}.png')
        page.unroute(re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries$'))
        assert not errors, errors
        print('PASS: L9D WriteBack denied + busy groups, distinct icons, and contrast')

        # CDSIGR: RecoveryPanel publish/write-back confirmation guard with PositionNotice (real kernel write-back + disk check).
        # Note: only local-folder write-back is tested here (no Git recovery-card write-back fixture in this script).
        token = (Path(tmp) / 'fixture-session').read_text()
        auth_headers = {'Authorization': 'Bearer ' + token}
        db_path = Path(tmp) / '.agenthub' / 'history.db'
        small_proj = next(p for p in page.kernel_get(url + 'api/local-projects').json()['projects'] if p['path'] == str(small))
        conn = sqlite3.connect(db_path, timeout=20)
        try:
            mirror_path = Path(conn.execute('SELECT mirror_path FROM local_projects WHERE id = ?', (small_proj['id'],)).fetchone()[0])
            sup_id = conn.execute('SELECT supervisor_agent_id FROM sessions WHERE id = ?', (small_session['id'],)).fetchone()[0]
        finally:
            conn.close()

        def run_git(cwd, *args):
            res = subprocess.run(['git', *args], cwd=cwd, capture_output=True, text=True, check=False)
            assert res.returncode == 0, f'git {args} failed: {res.stderr}'
            return res.stdout.strip()

        orig_sha = run_git(mirror_path, 'rev-parse', 'HEAD')
        orig_branch = run_git(mirror_path, 'symbolic-ref', 'HEAD')
        repo_common = str((mirror_path / '.git').resolve())
        pub_run_id = 'run_cdsig_pub'
        pub_plan_id = 'cdsig_pub'
        pub_tail = hashlib.sha256(pub_run_id.encode()).hexdigest()[:6]
        pub_branch = f'agentoffice/run-{pub_run_id}-{pub_tail}'
        pub_scratch = mirror_path.parent / f'agentoffice-run-{pub_run_id}-{pub_tail}'
        pub_cand = pub_scratch / 'checkout'
        if pub_scratch.exists():
            shutil.rmtree(pub_scratch)
        pub_scratch.mkdir(parents=True, exist_ok=True)
        run_git(mirror_path, 'worktree', 'add', '-q', '-b', pub_branch, str(pub_cand), orig_sha)
        (pub_cand / '说明.txt').write_bytes('member-writeback-cdsig\n'.encode('utf-8'))
        run_git(pub_cand, 'add', '-A')
        run_git(pub_cand, 'commit', '-q', '-m', 'member cdsigr writeback')
        pub_cand_sha = run_git(pub_cand, 'rev-parse', 'HEAD')

        policy = page.kernel_get(url + 'api/routing-policy').json()['policy']
        approved_map = dict(policy.get('approvedVerificationChecksByWorkspace') or {})
        approved_map[str(small)] = ['test']
        policy['approvedVerificationChecksByWorkspace'] = approved_map
        put_pol = page.request.put(url + 'api/routing-policy', headers={**auth_headers, 'Content-Type': 'application/json'}, data=json.dumps(policy))
        assert put_pol.ok, put_pol.text()
        policy = put_pol.json()['policy']

        pub_goal = 'CDSIGR 恢复面板写回测试'
        pub_task = {
            'id': 't1', 'agentId': 'codex', 'title': '更新说明',
            'executionSpec': '更新说明.txt', 'targetFiles': ['说明.txt'],
        }
        pub_plan_payload = {
            'planId': pub_plan_id, 'runId': pub_run_id, 'status': 'APPROVED', 'revisionCount': 0,
            'originalGoal': pub_goal, 'planMarkdown': pub_goal, 'proposedTasks': [pub_task],
            'attachmentIds': [], 'disablePrerequisites': True,
        }
        pub_now_ms = int(time.time() * 1000)
        pub_thread_id = f'thr_{pub_plan_id}_t1'
        pub_run_doc = {
            'runId': pub_run_id, 'planId': pub_plan_id, 'sessionId': small_session['id'],
            'revision': 1, 'revisionCount': 0, 'schemaVersion': 1, 'phase': 'REVIEWED', 'settled': True,
            'goal': pub_goal, 'workspace': str(mirror_path), 'repository': repo_common,
            'workspaceKey': str(small), 'userWorkspace': str(small), 'supervisorId': sup_id,
            'allowAutoPublish': True, 'policy': policy, 'targetKind': 'localFolder',
            'localProjectId': small_proj['id'], 'originalSha': orig_sha, 'originalBranch': orig_branch,
            'candidateSha': pub_cand_sha, 'candidateBranch': pub_branch, 'candidatePath': str(pub_cand),
            'publishIntent': pub_cand_sha, 'qualityRequired': False, 'disablePrerequisites': True,
            'attachmentIds': [], 'threadIds': [pub_thread_id], 'taskThreads': {'t1': pub_thread_id},
            'tasks': [pub_task],
            'review': {'sha': pub_cand_sha, 'passed': True, 'checks': ['test'], 'reasons': ['符合要求']},
            'attempts': [{
                'taskId': 't1', 'threadId': pub_thread_id, 'agentId': 'codex',
                'input': orig_sha, 'before': orig_sha, 'after': pub_cand_sha,
                'exitCode': 0, 'exitedAt': pub_now_ms, 'receipt': 'PASSED',
                'dependencies': {}, 'path': str(pub_cand), 'branch': pub_branch,
            }],
        }
        conn = sqlite3.connect(db_path, timeout=20)
        try:
            with conn:
                conn.execute(
                    '''INSERT OR REPLACE INTO thread_nodes
                       (id, session_id, agent_id, agent_name, title, status, progress, execution_spec,
                        target_files_json, attachments_json, latest_line, log_snapshot, receipt_json,
                        attempt, max_attempts, rework_reason, worktree_path, created_at, updated_at)
                       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)''',
                    (pub_thread_id, small_session['id'], 'codex', 'Codex', '更新说明', 'DONE', 100.0, '更新说明.txt',
                     json.dumps(['说明.txt']), '[]', '完成', '', json.dumps({'status': 'PASSED'}),
                     1, 3, None, str(pub_cand), pub_now_ms, pub_now_ms),
                )
                conn.execute(
                    'INSERT OR REPLACE INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
                    (f'msg_{pub_plan_id}', small_session['id'], sup_id, '主控', 'PLAN_PROPOSAL', pub_goal, '[]', json.dumps(pub_plan_payload, ensure_ascii=False), pub_now_ms),
                )
                conn.execute(
                    'INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)',
                    (f'orchestration_run:{pub_run_id}', json.dumps(pub_run_doc, ensure_ascii=False), pub_now_ms),
                )
        finally:
            conn.close()

        pub_state = {
            'mode': 'none', 'real_shown': None, 'reject_code': None, 'reject_status': 409,
            'reject_err': '职位限制已更新', 'branch_override': None, 'rev_override': None,
            'drop_publish': False, 'extra_card': False, 'fake_ok_once': False, 'files_rev': False,
            'pad_reason': False, 'v_seq': 1, 'after_press': False,
        }
        pub_notice_v1 = [{
            'taskId': 't1',
            'files': ['说明.txt', '章节/一.md'],
            'reason': '成员「Codex」现在的职位只允许修改 docs/**，不能改这些文件',
        }]
        pub_notice_v2 = [{
            'taskId': 't1',
            'files': ['说明.txt'],
            'reason': '成员「Codex」现在的职位已收窄为只读，不能改任何文件',
        }]
        pub_reqs = []

        def build_notice():
            if pub_state['mode'] == 'v1':
                n = dict(pub_notice_v1[0])
                n['files'] = list(reversed(n['files'])) if pub_state['files_rev'] else list(n['files'])
                if pub_state['pad_reason']:
                    n['reason'] = ' ' + n['reason'] + ' '
                return [n]
            if pub_state['mode'] == 'v2':
                n = dict(pub_notice_v2[0])
                n['reason'] = f"{n['reason']}（第 {pub_state['v_seq']} 次）" if pub_state['v_seq'] > 1 else n['reason']
                return [n]
            return None

        def handle_pub_recoveries(route):
            resp = route.fetch()
            data = resp.json()
            for rec in data.get('recoveries', []):
                if rec.get('runId') == pub_run_id:
                    pub_state['real_shown'] = rec.get('shown')
                    if pub_state['branch_override'] is not None:
                        rec['candidateBranch'] = pub_state['branch_override']
                    if pub_state['rev_override'] is not None:
                        rec['revision'] = pub_state['rev_override']
                    if pub_state['drop_publish']:
                        rec['actions'] = [a for a in rec.get('actions', []) if a != 'publish']
                    notice = build_notice()
                    if notice is not None:
                        rec['positionNotice'] = notice
                        rec['shown'] = f"{pub_state['real_shown']}-pub{1 if pub_state['mode'] == 'v1' else 2}-{pub_state['v_seq']}"
                    else:
                        rec.pop('positionNotice', None)
                        rec['shown'] = pub_state['real_shown'] if pub_state['fake_ok_once'] or pub_state['mode'] == 'none_plain' else f"{pub_state['real_shown']}-pub0"
            if pub_state['extra_card'] and data.get('recoveries'):
                base_rec = next((r for r in data['recoveries'] if r.get('runId') == pub_run_id), None)
                if base_rec:
                    second_rec = dict(base_rec)
                    second_rec['runId'] = 'run_cdsig_pub_2'
                    second_rec['goal'] = '第二张恢复卡'
                    second_rec['shown'] = 'shown-second-card'
                    second_rec['positionNotice'] = pub_notice_v1
                    data['recoveries'].append(second_rec)
            if pub_state['after_press']:
                page.wait_for_function('ms => window.__recheck.pressed !== null && performance.now() - window.__recheck.pressed > ms', arg=_press_origin_seen_ms())
            route.fulfill(response=resp, json=data)

        def handle_pub_confirm(route):
            if route.request.method == 'POST':
                body = json.loads(route.request.post_data or '{}')
                if body.get('action') == 'publish':
                    pub_reqs.append(body)
                    if pub_state['fake_ok_once']:
                        pub_state['fake_ok_once'] = False
                        route.fulfill(status=200, json={'ok': True, 'duplicate': False})
                        return
                    if pub_state['reject_code']:
                        code = pub_state['reject_code']
                        status = pub_state['reject_status']
                        err = pub_state['reject_err']
                        pub_state['reject_code'] = None
                        if code == 'SHOWN_CHANGED':
                            pub_state['mode'] = 'v2'
                            pub_state['v_seq'] += 1
                        route.fulfill(status=status, json={'code': code, 'error': err})
                        return
                    body['shown'] = pub_state['real_shown']
                    route.continue_(post_data=json.dumps(body))
                    return
            route.continue_()

        pub_rec_re = re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries$')
        pub_confirm_re = re.compile(f'/api/sessions/{re.escape(small_session["id"])}/recoveries/{re.escape(pub_run_id)}$')
        page.route(pub_rec_re, handle_pub_recoveries)
        page.route(pub_confirm_re, handle_pub_confirm)

        def recheck():
            """Presses 「重新核对」 while the confirmation is open, and answers what the answer alone did to its button.
            The press is one itself, and right after a press no button agrees (pressOrigin.ts, SEEN from the last press on the
            page): until then it cools whatever comes back. With a quick kernel that is all one sees, with a slow one it is
            long over. So the answer is handed to the page when that time is over by the page's own clock, and from the moment
            the button is on again every change and every frame is looked at, five at least and until the page has come to rest:
            `cooled`, `said` count those in which it was cooling, or the words about a press that was not taken were there."""
            page.evaluate("""() => {
              const r = window.__recheck = { pressed: null, off: false, frames: 0, cooled: 0, said: 0, stop: false };
              addEventListener('pointerdown', e => { r.pressed = e.timeStamp; }, { capture: true, once: true });
              const look = () => {
                const b = document.querySelector('[data-testid="recovery-confirm-submit"]');
                if (r.stop || !b) return false;
                if (b.disabled) { r.off = true; return false; }
                if (!r.off) return false;
                if (b.getAttribute('aria-disabled') === 'true') r.cooled += 1;
                if (document.querySelector('[data-testid="recovery-not-meant"]')) r.said += 1;
                return true;
              };
              const obs = new MutationObserver(look);
              obs.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true });
              const frame = () => {
                if (look()) r.frames += 1;
                if (r.stop) obs.disconnect(); else requestAnimationFrame(frame);
              };
              requestAnimationFrame(frame);
            }""")
            pub_state['after_press'] = True
            page.get_by_role('button', name='重新核对').first.click()
            page.wait_for_function('() => window.__recheck.frames >= 5', timeout=5000)
            pub_state['after_press'] = False
            still()
            return page.evaluate('() => { window.__recheck.stop = true; return window.__recheck; }')

        # ACCCDSIG Q8 (丁): 无职位提示时与基底 b3ac3d04 真页面行为逐项比对（无防误按、取消焦点、提交状态行与请求序列）
        pub_state['mode'] = 'none_plain'
        tab(git).click()
        tab(small).click()
        wb_open_btn = page.get_by_role('button', name='写回文件夹', exact=True).first
        wb_open_btn.wait_for(state='visible')
        # Zero-race check: observe the guarded confirm button the instant it mounts (0 ms into cooldown),
        # record aria-disabled, and dispatch click synchronously while still cooling.
        page.evaluate("""() => {
          window.__cdsigInitCoolingClick = { fired: false, ariaDisabled: null, agreesTo: null, notMeantBeforeClick: '' };
          const obs = new MutationObserver(() => {
            const btn = document.querySelector('section[aria-label="确认写回"] [data-testid="recovery-confirm-submit"]');
            if (!btn) return;
            obs.disconnect();
            const nm = document.querySelector('section[aria-label="确认写回"] [data-testid="recovery-not-meant"]');
            const notMeantBeforeClick = nm ? (nm.textContent || '') : '';
            const ariaDisabled = btn.getAttribute('aria-disabled');
            const agreesTo = btn.getAttribute('data-agrees-to');
            btn.click();
            window.__cdsigInitCoolingClick = { fired: true, ariaDisabled, agreesTo, notMeantBeforeClick };
          });
          obs.observe(document.body, { childList: true, subtree: true });
          window.__cdsigInitObs = obs;
        }""")
        wb_open_btn.click()
        confirm_sec = page.locator('section[aria-label="确认写回"]')
        expect(confirm_sec).to_be_visible()
        assert confirm_sec.get_by_test_id('recovery-confirm-submit').count() == 0, 'Q8: plain publish must not render guarded submit'
        assert confirm_sec.locator('[data-agrees-to], [data-seen-count], [data-room]').count() == 0, 'Q8: plain publish must not render guard attrs'
        assert confirm_sec.get_attribute('data-focus-place') is None, 'Q8: plain publish must not set data-focus-place'
        # Cancel in plain mode -> closes confirmation, focus goes to body
        confirm_sec.get_by_role('button', name='取消', exact=True).click()
        expect(confirm_sec).to_have_count(0)
        q8_cancel_focus = page.evaluate('() => document.activeElement?.tagName')
        # Re-open plain mode, click 确认写回 -> closes immediately, shows 正在提交确认…, sends real shown
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        pub_state['fake_ok_once'] = True
        page.evaluate("""() => {
          window.__sawPendingStatus = false;
          const obs = new MutationObserver(() => {
            for (const p of document.querySelectorAll('p[role="status"]')) {
              if ((p.textContent || '').includes('正在提交确认')) window.__sawPendingStatus = true;
            }
          });
          obs.observe(document.body, { childList: true, subtree: true, characterData: true });
        }""")
        confirm_sec.get_by_role('button', name='确认写回', exact=True).click()
        expect(confirm_sec).to_have_count(0)
        q8_confirm_focus = page.evaluate('() => document.activeElement?.tagName')
        q8_saw_status = page.evaluate('() => window.__sawPendingStatus')
        assert len(pub_reqs) == 1 and pub_reqs[-1].get('shown') == pub_state['real_shown'], f'Q8 req mismatch: {pub_reqs}'
        print(f'ACCCDSIG Q8 PLAIN: cancelFocus={q8_cancel_focus} confirmFocus={q8_confirm_focus} sawPendingStatus={q8_saw_status} reqs=1', flush=True)
        pub_reqs.clear()

        # ACCCDSIG Q3: 无 -> 有 转变（先在无提示打开，再刷新出现 v1）
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        assert confirm_sec.get_by_test_id('position-notice').count() == 0
        pub_state['mode'] = 'v1'
        page.get_by_role('button', name='重新核对').first.click()
        pub_pos = confirm_sec.get_by_test_id('position-notice')
        expect(pub_pos).to_be_visible()
        expect(pub_pos).to_contain_text('职位限制提醒')
        expect(pub_pos).to_contain_text('说明.txt')
        assert pub_pos.locator('svg').count() >= 1, 'position-notice must render a shape icon'
        confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
        cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
        expect(confirm_btn).to_be_visible()
        expect(cancel_btn).to_be_visible()
        init_cooling = page.evaluate("() => { window.__cdsigInitObs?.disconnect(); return window.__cdsigInitCoolingClick; }")
        assert init_cooling and init_cooling['fired'], f'initial cooling click did not fire: {init_cooling}'
        assert init_cooling['ariaDisabled'] == 'true', f'confirm button must be cooling on mount: {init_cooling}'
        pub_not_meant = confirm_sec.get_by_test_id('recovery-not-meant')
        assert '要确认的内容变了' in init_cooling['notMeantBeforeClick'], f'Q3 none->has must announce change before click: {init_cooling}'
        assert '内容的内容' not in init_cooling['notMeantBeforeClick'], f'duplicate wording in not-meant: {init_cooling}'
        expect(pub_not_meant).to_be_visible()
        assert len(pub_reqs) == 0, f'Q3 none->has & initial cooling click must send 0 reqs: {pub_reqs}'
        print('ACCCDSIG Q3 NONE->HAS: stayed open, switched to guarded, announced change, 0 reqs', flush=True)

        # Disjoint check: cancel and confirm buttons must not overlap. What the notice made taller, the chat follows to its end a
        # moment later (followTail.ts); the presses below go to a place on the screen, so it is read once the page rests.
        still()
        c_box = cancel_btn.bounding_box()
        y_box_before = confirm_btn.bounding_box()
        assert c_box and y_box_before
        disjoint = (
            c_box['x'] + c_box['width'] <= y_box_before['x'] + 0.5
            or y_box_before['x'] + y_box_before['width'] <= c_box['x'] + 0.5
            or c_box['y'] + c_box['height'] <= y_box_before['y'] + 0.5
            or y_box_before['y'] + y_box_before['height'] <= c_box['y'] + 0.5
        )
        assert disjoint, f'cancel and confirm buttons overlap: cancel={c_box}, confirm={y_box_before}'

        # 6 rapid clicks at the same spot without pointer approach + keyboard Enter/Space + touch tap while cooling:
        # must not trigger publish, must show explanation with icon, and must not shift the confirm button position.
        cx = y_box_before['x'] + y_box_before['width'] / 2
        cy = y_box_before['y'] + y_box_before['height'] / 2
        page.evaluate('() => { window.__pressJustBefore = 1; }')
        for _ in range(6):
            page.mouse.click(cx, cy)
        confirm_btn.focus()
        page.keyboard.press('Enter')
        page.keyboard.press('Space')
        confirm_btn.evaluate("""el => {
          const r = el.getBoundingClientRect();
          const x = r.left + r.width / 2, y = r.top + r.height / 2;
          el.dispatchEvent(new PointerEvent('pointerdown', { pointerType: 'touch', clientX: x, clientY: y, bubbles: true }));
          el.dispatchEvent(new PointerEvent('pointerup', { pointerType: 'touch', clientX: x, clientY: y, bubbles: true }));
          el.dispatchEvent(new MouseEvent('click', { detail: 1, clientX: x, clientY: y, bubbles: true }));
        }""")
        just_before = page.evaluate('() => { const n = window.__pressJustBefore; window.__pressJustBefore = 0; return n - 1; }')
        assert just_before == 9, f'6 clicks, 2 keys and a touch must each have had a press right before them: {just_before}'
        expect(pub_not_meant).to_be_visible()
        assert pub_not_meant.locator('svg').count() >= 1, 'recovery-not-meant must render a shape icon'
        assert len(pub_reqs) == 0, f'cooling/rapid clicks/keys/touch must not submit publish: {pub_reqs}'
        y_box_after = confirm_btn.bounding_box()
        c_box_after = cancel_btn.bounding_box()
        assert y_box_after and abs(y_box_after['x'] - y_box_before['x']) <= 0.5 and abs(y_box_after['y'] - y_box_before['y']) <= 0.5, (
            f'explanation text shifted confirm button: before={y_box_before}, after={y_box_after}'
        )
        assert c_box_after and abs(c_box_after['x'] - c_box['x']) <= 0.5 and abs(c_box_after['y'] - c_box['y']) <= 0.5, (
            f'explanation text shifted cancel button: before={c_box}, after={c_box_after}'
        )
        print(f'ACCCDSIG Q5 COOLING-1280: mouse6+Enter+Space+touch=0reqs; cancelShift=({abs(c_box_after["x"]-c_box["x"]):.2f},{abs(c_box_after["y"]-c_box["y"]):.2f}) confirmShift=({abs(y_box_after["x"]-y_box_before["x"]):.2f},{abs(y_box_after["y"]-y_box_before["y"]):.2f})', flush=True)

        # ACCCDSIG Q5: narrow 375px viewport button shift measurement when explanation appears / changes
        page.set_viewport_size({'width': 375, 'height': 800})
        still()
        cancel_btn.click()
        expect(confirm_sec).to_have_count(0)
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
        cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
        expect(confirm_sec.get_by_test_id('recovery-not-meant')).to_have_count(0)
        # The confirmation made the chat taller, and it follows to its end a moment later: nearly 500 px here.
        still()
        c375_0 = cancel_btn.bounding_box()
        y375_0 = confirm_btn.bounding_box()
        # Trigger short/cooling explanation at 375px
        page.evaluate('() => { window.__pressJustBefore = 1; }')
        page.mouse.click(y375_0['x'] + y375_0['width'] / 2, y375_0['y'] + y375_0['height'] / 2)
        page.evaluate('() => { window.__pressJustBefore = 0; }')
        expect(confirm_sec.get_by_test_id('recovery-not-meant')).to_be_visible()
        c375_1 = cancel_btn.bounding_box()
        y375_1 = confirm_btn.bounding_box()
        # Trigger longer "elsewhere" or "changed" explanation at 375px
        pub_state['mode'] = 'v2'
        page.get_by_role('button', name='重新核对').first.click()
        expect(confirm_sec.get_by_test_id('recovery-not-meant')).to_contain_text('内容变了')
        still()
        c375_2 = cancel_btn.bounding_box()
        y375_2 = confirm_btn.bounding_box()
        d375_c1 = max(abs(c375_1['x'] - c375_0['x']), abs(c375_1['y'] - c375_0['y']))
        d375_y1 = max(abs(y375_1['x'] - y375_0['x']), abs(y375_1['y'] - y375_0['y']))
        d375_c2 = max(abs(c375_2['x'] - c375_0['x']), abs(c375_2['y'] - c375_0['y']))
        d375_y2 = max(abs(y375_2['x'] - y375_0['x']), abs(y375_2['y'] - y375_0['y']))
        print(f'ACCCDSIG Q5 SHIFT-375: appear(cancel={d375_c1:.2f}px,confirm={d375_y1:.2f}px) longer(cancel={d375_c2:.2f}px,confirm={d375_y2:.2f}px)', flush=True)
        page.set_viewport_size({'width': 1280, 'height': 860})
        still()
        pub_state['mode'] = 'v1'
        page.get_by_role('button', name='重新核对').first.click()
        expect(confirm_sec.get_by_test_id('position-notice')).to_contain_text('docs/**')

        # Light / dark / grayscale screenshots + contrast check (text >= 4.5, icons & borders >= 3.0).
        CONTRAST_WITH_BORDER = """el => {
          const parse = c => { const m = c.match(/[\\d.]+/g).map(Number); return [m[0], m[1], m[2], m[3] ?? 1]; };
          const over = (a, b) => a.slice(0, 3).map((v, i) => v * a[3] + b[i] * (1 - a[3]));
          const lum = c => { const f = c.map(v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
          const bgOf = host => { const chain = []; for (let n = host; n; n = n.parentElement) chain.unshift(parse(getComputedStyle(n).backgroundColor)); return chain.reduce((b, c) => over(c, b), [255, 255, 255]); };
          const ratioOf = (fg, bg) => { const [hi, lo] = [lum(fg), lum(bg)].sort((a, b) => b - a); return (hi + .05) / (lo + .05); };
          let minText = 21, minIcon = 21;
          const badText = [], badIcon = [];
          const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          while (walk.nextNode()) {
            const host = walk.currentNode.parentElement;
            if (!walk.currentNode.data.trim() || !host.getClientRects().length || host.closest('.sr-only, :disabled')) continue;
            const style = getComputedStyle(host);
            if (style.visibility === 'hidden' || style.display === 'none') continue;
            const back = bgOf(host);
            const r = ratioOf(over(parse(style.color), back), back);
            if (r < minText) minText = r;
            if (r < 4.5) badText.push(walk.currentNode.data.trim().slice(0, 20) + ' ' + r.toFixed(2));
          }
          for (const svg of el.querySelectorAll('svg')) {
            if (!svg.getClientRects().length || svg.closest('.sr-only, :disabled')) continue;
            const style = getComputedStyle(svg);
            if (style.visibility === 'hidden' || style.display === 'none') continue;
            const back = bgOf(svg);
            const r = ratioOf(over(parse(style.color), back), back);
            if (r < minIcon) minIcon = r;
            if (r < 3.0) badIcon.push(r.toFixed(2));
          }
          return { minText: Number(minText.toFixed(2)), minIcon: Number(minIcon.toFixed(2)), badText, badIcon };
        }"""
        acc_shots = out.parent / 'shots' if out.name == 'lf' else out
        acc_shots.mkdir(parents=True, exist_ok=True)
        for theme in ('light', 'dark'):
            page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
            still()
            cr = confirm_sec.evaluate(CONTRAST_WITH_BORDER)
            assert not cr['badText'] and not cr['badIcon'], f'cdsig-recovery-confirm {theme}: {cr}'
            print(f'CDSIGR CONTRAST recovery-confirm {theme}: minText={cr["minText"]} minIcon={cr["minIcon"]}', flush=True)
            confirm_sec.screenshot(path=out / f'cdsig-recovery-confirm-{theme}.png')
            confirm_sec.screenshot(path=acc_shots / f'recovery-confirm-{theme}.png')
        page.evaluate("""() => { const d = document.documentElement; d.dataset.theme = 'light'; d.classList.remove('dark'); d.style.filter = 'grayscale(1)'; }""")
        still()
        confirm_sec.screenshot(path=out / 'cdsig-recovery-confirm-gray.png')
        confirm_sec.screenshot(path=acc_shots / 'recovery-confirm-gray.png')
        page.evaluate("() => { document.documentElement.style.filter = ''; }")
        still()

        # ACCCDSIG Q2: 5x identical polls -> 0 "内容变了", 0 cooldown restarts; then reordered files & padded reason!
        cancel_btn.click()
        expect(confirm_sec).to_have_count(0)
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
        cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
        pub_not_meant = confirm_sec.get_by_test_id('recovery-not-meant')
        wait_press_ready(page, confirm_btn)
        expect(confirm_btn).not_to_have_attribute('aria-disabled', 'true')
        q2_poll_changed = 0
        q2_poll_cooled = 0
        for _ in range(5):
            q2_same = recheck()
            q2_poll_changed += q2_same['said'] > 0
            q2_poll_cooled += q2_same['cooled'] > 0
        assert q2_poll_changed == 0 and q2_poll_cooled == 0, f'Q2 5x identical poll false trigger: changed={q2_poll_changed} cooled={q2_poll_cooled}'
        # Reordered files array in positionNotice (same content, reversed order) -> 0 "内容变了", 0 cooldown restarts!
        pub_state['files_rev'] = True
        q2_reord = recheck()
        q2_reord_not_meant = q2_reord['said']
        q2_reord_cooled = q2_reord['cooled'] > 0
        assert q2_reord_not_meant == 0 and not q2_reord_cooled, (
            f'CDSIG3 Q2 reorder must cause 0 not-meant and 0 cooldown restarts: notMeant={q2_reord_not_meant} cooled={q2_reord_cooled}'
        )
        pub_state['files_rev'] = False
        # Leading/trailing whitespace in reason -> 0 "内容变了", 0 cooldown restarts!
        pub_state['pad_reason'] = True
        q2_pad = recheck()
        q2_pad_not_meant = q2_pad['said']
        q2_pad_cooled = q2_pad['cooled'] > 0
        assert q2_pad_not_meant == 0 and not q2_pad_cooled, (
            f'CDSIG3 Q2 padded reason must cause 0 not-meant and 0 cooldown restarts: notMeant={q2_pad_not_meant} cooled={q2_pad_cooled}'
        )
        pub_state['pad_reason'] = False
        page.get_by_role('button', name='重新核对').first.click()
        expect(page.get_by_role('button', name='重新核对').first).to_be_enabled()
        print(f'ACCCDSIG Q2: poll5=(changed={q2_poll_changed},cooled={q2_poll_cooled}) reorder=(notMeant={q2_reord_not_meant},cooled={q2_reord_cooled}) padReason=(notMeant={q2_pad_not_meant},cooled={q2_pad_cooled})', flush=True)

        # ACCCDSIG Q1: change ONLY candidateBranch while shown & notice unchanged -> guardName changes, announces change & cools!
        cancel_btn.click()
        expect(confirm_sec).to_have_count(0)
        pub_state['branch_override'] = 'agentoffice/branch-A'
        page.get_by_role('button', name='重新核对').first.click()
        expect(page.get_by_role('button', name='重新核对').first).to_be_enabled()
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
        cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
        pub_not_meant = confirm_sec.get_by_test_id('recovery-not-meant')
        wait_press_ready(page, confirm_btn)
        guard_br_a = confirm_btn.get_attribute('data-agrees-to')
        confirm_sec.evaluate("""sec => {
          window.__cdsigBranchCool = null;
          const obs = new MutationObserver(() => {
            if (!(sec.textContent || '').includes('agentoffice/branch-B')) return;
            const btn = sec.querySelector('[data-testid="recovery-confirm-submit"]');
            if (!btn) return;
            obs.disconnect();
            window.__cdsigBranchCool = { ariaDisabled: btn.getAttribute('aria-disabled'), agreesTo: btn.getAttribute('data-agrees-to') };
          });
          obs.observe(sec, { childList: true, subtree: true, characterData: true, attributes: true });
          window.__cdsigBranchObs = obs;
        }""")
        pub_state['branch_override'] = 'agentoffice/branch-B'
        br_seen = recheck()
        expect(confirm_sec).to_contain_text('agentoffice/branch-B')
        br_cool = page.evaluate("() => { window.__cdsigBranchObs?.disconnect(); return window.__cdsigBranchCool; }")
        guard_br_b = confirm_btn.get_attribute('data-agrees-to')
        q1_br_not_meant = pub_not_meant.count()
        q1_br_cooled = bool(br_cool and br_cool['ariaDisabled'] == 'true')
        pub_state['branch_override'] = None
        assert br_seen['cooled'] > 0 and br_seen['said'] > 0, f'CDSIG4 a changed branch must cool and say so by itself, long after the press on 重新核对: {br_seen}'
        assert guard_br_a != guard_br_b, f'CDSIG3 Q1 candidateBranch must change guardName: {guard_br_a} vs {guard_br_b}'
        assert q1_br_not_meant == 1 and q1_br_cooled, f'CDSIG3 Q1 candidateBranch must announce change & restart cooldown: notMeant={q1_br_not_meant} cool={br_cool}'
        print(f'ACCCDSIG Q1 BRANCH-ONLY: guardSame={guard_br_a == guard_br_b} notMeant={q1_br_not_meant} cooled={q1_br_cooled}', flush=True)

        # Wait for cooldown to finish (no race with timer), then change notice v1 -> v2 before pressing:
        # cooldown restarts, says "内容变了", and a click dispatched synchronously inside cooldown sends 0 publish requests.
        wait_press_ready(page, confirm_btn)
        expect(confirm_btn).not_to_have_attribute('aria-disabled', 'true')
        guard_v1 = confirm_btn.get_attribute('data-agrees-to')
        assert guard_v1 and 'pub1' in guard_v1, guard_v1
        confirm_sec.evaluate("""sec => {
          window.__cdsigV2CoolingClick = { fired: false, ariaDisabled: null, agreesTo: null, notMeantBeforeClick: '' };
          const obs = new MutationObserver(() => {
            const pos = sec.querySelector('[data-testid="position-notice"]');
            if (!pos || !(pos.textContent || '').includes('只读')) return;
            const btn = sec.querySelector('[data-testid="recovery-confirm-submit"]');
            if (!btn) return;
            obs.disconnect();
            const notMeantEl = sec.querySelector('[data-testid="recovery-not-meant"]');
            const notMeantBeforeClick = notMeantEl ? (notMeantEl.textContent || '') : '';
            const ariaDisabled = btn.getAttribute('aria-disabled');
            const agreesTo = btn.getAttribute('data-agrees-to');
            btn.click();
            window.__cdsigV2CoolingClick = { fired: true, ariaDisabled, agreesTo, notMeantBeforeClick };
          });
          obs.observe(sec, { childList: true, subtree: true, characterData: true, attributes: true });
          window.__cdsigV2Obs = obs;
        }""")
        pub_state['mode'] = 'v2'
        recheck()
        expect(pub_pos).to_contain_text('只读')
        page.wait_for_function("() => window.__cdsigV2CoolingClick?.fired === true")
        v2_click = page.evaluate("() => { window.__cdsigV2Obs?.disconnect(); return window.__cdsigV2CoolingClick; }")
        assert '内容变了' in v2_click['notMeantBeforeClick'], f'v1->v2 must announce change before click: {v2_click}'
        guard_v2 = v2_click['agreesTo']
        assert guard_v2 and guard_v2 != guard_v1 and 'pub2' in guard_v2, (guard_v1, guard_v2)
        assert v2_click['ariaDisabled'] == 'true', f'button must be cooling when v2 arrives: {v2_click}'
        assert len(pub_reqs) == 0, f'cooling after notice change must not submit: {pub_reqs}'

        # ACCCDSIG Q4: SHOWN_CHANGED 3 times in a row + SHOWN_MISSING 1 time -> check stays open, new notice, focus, role="alert", cooldown!
        pub_state['mode'] = 'v1'
        pub_state['v_seq'] = 1
        page.get_by_role('button', name='重新核对').first.click()
        expect(pub_pos).to_contain_text('docs/**')
        q4_focus_log = []
        for attempt_i in range(3):
            pub_state['reject_code'] = 'SHOWN_CHANGED'
            pub_state['reject_status'] = 409
            pub_state['reject_err'] = f'职位限制第 {attempt_i + 1} 次更新'
            confirm_sec.evaluate("""sec => {
              window.__cdsigRejCool = null;
              let sawCleared = !sec.querySelector('[data-testid="recovery-not-meant"]');
              const obs = new MutationObserver(() => {
                const nm = sec.querySelector('[data-testid="recovery-not-meant"]');
                if (!nm) { sawCleared = true; return; }
                if (!sawCleared) return;
                const btn = sec.querySelector('[data-testid="recovery-confirm-submit"]');
                if (!btn || !(nm.textContent || '').includes('内容变了')) return;
                obs.disconnect();
                window.__cdsigRejCool = btn.getAttribute('aria-disabled');
              });
              obs.observe(sec, { childList: true, subtree: true, characterData: true, attributes: true });
              window.__cdsigRejObs = obs;
            }""")
            cancel_btn.focus()
            press_agrees_key(page, confirm_btn, 'Enter')
            expect(confirm_sec).to_be_visible()
            expect(pub_pos).to_contain_text('只读')
            expect(pub_not_meant).to_contain_text('要确认的内容变了')
            rej_cool = page.evaluate("() => { window.__cdsigRejObs?.disconnect(); return window.__cdsigRejCool; }")
            assert rej_cool == 'true', f'SHOWN_CHANGED #{attempt_i + 1} must restart cooldown: {rej_cool}'
            q4_focus_log.append(page.evaluate('() => ({ tag: document.activeElement?.tagName, label: document.activeElement?.getAttribute("aria-label"), alerts: document.querySelectorAll("[role=alert]").length })'))
        # SHOWN_MISSING 1 time
        pub_state['reject_code'] = 'SHOWN_MISSING'
        pub_state['reject_status'] = 409
        pub_state['reject_err'] = '缺少 shown'
        # Here what the button agrees to stays the same, only the words around it change, and those are read once a frame:
        # the cooling may start a frame after the note is back. So it is held on to when it comes, not looked for at once.
        confirm_sec.evaluate("""sec => {
          window.__cdsigRejCool = null;
          let sawCleared = !sec.querySelector('[data-testid="recovery-not-meant"]');
          const obs = new MutationObserver(() => {
            const nm = sec.querySelector('[data-testid="recovery-not-meant"]');
            if (!nm) { sawCleared = true; return; }
            if (!sawCleared) return;
            const btn = sec.querySelector('[data-testid="recovery-confirm-submit"]');
            if (!btn || btn.disabled || !(nm.textContent || '').includes('内容变了') || btn.getAttribute('aria-disabled') !== 'true') return;
            obs.disconnect();
            window.__cdsigRejCool = btn.getAttribute('aria-disabled');
          });
          obs.observe(sec, { childList: true, subtree: true, characterData: true, attributes: true });
          window.__cdsigRejObs = obs;
        }""")
        cancel_btn.focus()
        press_agrees_key(page, confirm_btn, 'Enter')
        expect(confirm_sec).to_be_visible()
        expect(pub_not_meant).to_contain_text('要确认的内容变了')
        page.wait_for_function("() => window.__cdsigRejCool === 'true'")  # SHOWN_MISSING must restart the cooldown
        q4_missing_alert = page.locator('[role="alert"]').first.inner_text()
        print('ACCCDSIG Q4 REJECTIONS: ' + json.dumps({'focus3x': q4_focus_log, 'missingAlert': q4_missing_alert[:60]}, ensure_ascii=False), flush=True)

        # ACCCDSIG Q4: General failure 500 and 409 (non-SHOWN) -> confirmation closes, top alert shows error
        for st_code, err_code, err_msg in ((500, 'INTERNAL_ERROR', '模拟500内部故障'), (409, 'RECOVERY_CONFLICT', '模拟409一般冲突')):
            pub_state['reject_code'] = err_code
            pub_state['reject_status'] = st_code
            pub_state['reject_err'] = err_msg
            press_agrees(page, confirm_btn)
            expect(confirm_sec).to_have_count(0)
            top_alert = page.locator('[role="alert"]').first
            expect(top_alert).to_be_visible()
            # Measure contrast of error banner in light & dark for Q7
            if st_code == 500:
                for theme in ('light', 'dark'):
                    page.evaluate("""t => { const d = document.documentElement; d.dataset.theme = t; d.classList.toggle('dark', t === 'dark'); }""", theme)
                    still()
                    cr_err = top_alert.evaluate(CONTRAST_WITH_BORDER)
                    print(f'ACCCDSIG Q7 ERROR-BANNER {theme}: {cr_err}', flush=True)
                page.evaluate("() => { const d = document.documentElement; d.dataset.theme = 'light'; d.classList.remove('dark'); }")
                still()
            # Re-open confirmation for next step
            wb_open_btn.click()
            expect(confirm_sec).to_be_visible()
            confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
            cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
            pub_not_meant = confirm_sec.get_by_test_id('recovery-not-meant')
        print('ACCCDSIG Q4 GENERAL-FAIL: 500 and 409 closed confirmation and showed top alert', flush=True)

        # ACCCDSIG Q3: 有 -> 无 -> 有 (back to identical v1)
        pub_state['mode'] = 'v1'
        pub_state['v_seq'] = 1
        page.get_by_role('button', name='重新核对').first.click()
        expect(pub_pos).to_contain_text('docs/**')
        wait_press_ready(page, confirm_btn)
        pub_state['mode'] = 'none'
        page.get_by_role('button', name='重新核对').first.click()
        expect(pub_pos).to_have_count(0)
        expect(confirm_sec).to_be_visible()
        expect(pub_not_meant).to_contain_text('内容变了')
        wait_press_ready(page, confirm_btn)
        confirm_sec.evaluate("""sec => {
          window.__cdsigBackV1Cool = null;
          const obs = new MutationObserver(() => {
            const pos = sec.querySelector('[data-testid="position-notice"]');
            const btn = sec.querySelector('[data-testid="recovery-confirm-submit"]');
            if (!pos || !btn || !(pos.textContent || '').includes('docs/**')) return;
            obs.disconnect();
            window.__cdsigBackV1Cool = btn.getAttribute('aria-disabled');
          });
          obs.observe(sec, { childList: true, subtree: true, characterData: true, attributes: true });
          window.__cdsigBackV1Obs = obs;
        }""")
        pub_state['mode'] = 'v1'
        recheck()
        expect(pub_pos).to_contain_text('docs/**')
        expect(confirm_sec).to_be_visible()
        expect(pub_not_meant).to_contain_text('要确认的内容变了')
        back_v1_cool = page.evaluate("() => { window.__cdsigBackV1Obs?.disconnect(); return window.__cdsigBackV1Cool; }")
        assert back_v1_cool == 'true', f'Q3 HAS->NONE->HAS must restart cooldown: {back_v1_cool}'
        print('ACCCDSIG Q3 HAS->NONE->HAS: returned to v1, restarted cooldown & announced change', flush=True)

        # ACCCDSIG Q3: revision changed while open (1 -> 2) -> RecoveryCard remounts, confirmation closes
        pub_state['rev_override'] = 2
        page.get_by_role('button', name='重新核对').first.click()
        expect(confirm_sec).to_have_count(0)
        pub_state['rev_override'] = None
        page.get_by_role('button', name='重新核对').first.click()
        expect(wb_open_btn).to_be_visible()
        print('ACCCDSIG Q3 REV-CHANGE: confirmation closed cleanly on revision change', flush=True)

        # ACCCDSIG Q3: publish disappears from actions -> confirmation closes; when publish returns on same revision, MUST NOT ghost-reopen!
        wb_open_btn.click()
        expect(confirm_sec).to_be_visible()
        pub_state['drop_publish'] = True
        page.get_by_role('button', name='重新核对').first.click()
        expect(confirm_sec).to_have_count(0)
        pub_state['drop_publish'] = False
        page.get_by_role('button', name='重新核对').first.click()
        expect(page.get_by_role('button', name='重新核对').first).to_be_enabled()
        ghost_reopened = confirm_sec.count() > 0
        print(f'ACCCDSIG Q3 PUBLISH-GONE: closedWhenRemoved=True ghostReopenedWhenReturned={ghost_reopened}', flush=True)
        assert not ghost_reopened, 'CDSIG3 Q3 PUBLISH-GONE: confirmation must NOT ghost-reopen when publish returns'
        expect(wb_open_btn).to_be_visible()

        # ACCCDSIG Q3: Two recovery cards in same session, both open simultaneously
        pub_state['extra_card'] = True
        page.get_by_role('button', name='重新核对').first.click()
        expect(page.get_by_role('button', name='写回文件夹', exact=True)).to_have_count(2)
        page.get_by_role('button', name='写回文件夹', exact=True).nth(0).click()
        page.get_by_role('button', name='写回文件夹', exact=True).nth(0).click()
        expect(page.locator('section[aria-label="确认写回"]')).to_have_count(2)
        two_guards = page.locator('[data-testid="recovery-confirm-submit"]').evaluate_all('els => els.map(e => e.getAttribute("data-agrees-to"))')
        assert len(two_guards) == 2 and two_guards[0] != two_guards[1], f'two cards must have distinct guardNames: {two_guards}'
        pub_state['extra_card'] = False
        page.get_by_role('button', name='重新核对').first.click()
        expect(page.locator('section[aria-label="确认写回"]')).to_have_count(1)
        print('ACCCDSIG Q3 TWO-CARDS: both confirmation panels open simultaneously with distinct guardNames', flush=True)

        # Notice disappears (v1 -> none): confirmation stays open & guarded (guardedEver=true),
        # PositionNotice disappears, cooldown restarts, says "内容变了".
        confirm_sec = page.locator('section[aria-label="确认写回"]')
        confirm_btn = confirm_sec.get_by_test_id('recovery-confirm-submit')
        cancel_btn = confirm_sec.get_by_role('button', name='取消', exact=True)
        pub_not_meant = confirm_sec.get_by_test_id('recovery-not-meant')
        pub_state['mode'] = 'none'
        page.get_by_role('button', name='重新核对').first.click()
        expect(pub_pos).to_have_count(0)
        expect(confirm_sec).to_be_visible()
        expect(pub_not_meant).to_contain_text('内容变了')
        guard_none = confirm_btn.get_attribute('data-agrees-to')
        assert guard_none and 'pub0' in guard_none, guard_none

        # ACCCDSIG Q5: observe confirm/cancel button widths during 「正在提交…」
        page.evaluate("""() => {
          window.__rpSubmitMeasure = null;
          const sec = document.querySelector('section[aria-label="确认写回"]');
          const sub = sec?.querySelector('[data-testid="recovery-confirm-submit"]');
          const can = [...(sec?.querySelectorAll('button') || [])].find(b => b.textContent === '取消');
          if (!sub || !can) return;
          const beforeSub = sub.getBoundingClientRect();
          const beforeSubOw = sub.offsetWidth;
          const beforeCan = can.getBoundingClientRect();
          const obs = new MutationObserver(() => {
            if ((sub.textContent || '').includes('正在提交')) {
              const duringSub = sub.getBoundingClientRect();
              const duringSubOw = sub.offsetWidth;
              const duringCan = can.getBoundingClientRect();
              window.__rpSubmitMeasure = {
                beforeSub: { x: beforeSub.x, y: beforeSub.y, w: beforeSub.width, ow: beforeSubOw, h: beforeSub.height },
                duringSub: { x: duringSub.x, y: duringSub.y, w: duringSub.width, ow: duringSubOw, h: duringSub.height },
                beforeCan: { x: beforeCan.x, y: beforeCan.y, w: beforeCan.width, h: beforeCan.height },
                duringCan: { x: duringCan.x, y: duringCan.y, w: duringCan.width, h: duringCan.height },
              };
              obs.disconnect();
            }
          });
          obs.observe(sub, { childList: true, subtree: true, characterData: true });
        }""")

        # Keyboard walk (Tab from Cancel to confirm button + Enter after cooldown): succeeds in 1 press and real kernel writes to disk.
        reqs_before_final = len(pub_reqs)
        cancel_btn.focus()
        press_agrees_key(page, confirm_btn, 'Enter')
        confirm_sec.wait_for(state='detached')
        rp_sub_measure = page.evaluate('() => window.__rpSubmitMeasure')
        print('ACCCDSIG RP-SUBMIT-WIDTH: ' + json.dumps(rp_sub_measure, ensure_ascii=False), flush=True)
        assert rp_sub_measure, 'expected to observe RecoveryPanel submitting state width'
        rp_sub_dw = abs(rp_sub_measure['duringSub']['ow'] - rp_sub_measure['beforeSub']['ow'])
        rp_can_dx = abs(rp_sub_measure['duringCan']['x'] - rp_sub_measure['beforeCan']['x'])
        assert rp_sub_dw <= 0.5 and rp_can_dx <= 0.5, f'RecoveryPanel submit shifted buttons: {rp_sub_measure}'
        assert len(pub_reqs) == reqs_before_final + 1, f'expected 1 final real publish request, got {len(pub_reqs) - reqs_before_final}'
        assert (small / '说明.txt').read_bytes() == 'member-writeback-cdsig\n'.encode('utf-8'), (
            f'unexpected disk content: {(small / "说明.txt").read_bytes()!r}'
        )
        page.unroute(pub_rec_re, handle_pub_recoveries)
        page.unroute(pub_confirm_re, handle_pub_confirm)
        assert not errors, errors
        print('PASS: CDSIGR RecoveryPanel publish guard (cooling, rapid-6, disjoint, no-shift, v1->v2 change, SHOWN_CHANGED stays open with new notice, notice-gone stays guarded, keyboard Tab+Enter real write-back to disk)')
        page.close()
    finally:
        proc.stdin.close()
        proc.wait(timeout=30)
        (Path(tmp) / 'fixture-session').unlink(missing_ok=True)
        browser.close()
