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
import subprocess
import sys
import tempfile
from playwright.sync_api import expect, sync_playwright
from browser_session import connect

root = Path(__file__).resolve().parents[1]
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
                .map(e => { const { x, y, width, height } = e.getBoundingClientRect(); return [x, y, width, height, getComputedStyle(e).opacity]; }));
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
            page.get_by_test_id('local-folder-refresh').click()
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
            page.get_by_test_id(button).click()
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
        page.get_by_test_id('local-folder-agree').click()
        step('report')
        expect(body).to_contain_text('已纳入 2 个文件')
        shot('report')
        box('my-secret-notes.txt').check()
        page.get_by_test_id('local-folder-refresh').click()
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
        page.get_by_test_id('local-folder-agree').focus()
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
        page.get_by_test_id('local-folder-refresh').click()
        step('ask')
        expect(body).to_contain_text('6 个文件')
        page.get_by_role('button', name='先不刷新').click()
        step('report')
        page.get_by_test_id('local-folder-close').click()
        print('PASS: a large folder asks, and asks again only once it is larger')

        pick(huge)
        to_the_end()
        page.get_by_test_id('local-folder-agree').click()
        step('tooLarge')
        expect(page.get_by_test_id('local-folder-answer')).to_have_count(0)
        expect(body).to_contain_text('这个文件夹有 9 个文件')
        box('旧素材/').check()
        expect(page.get_by_test_id('local-folder-left-after')).to_have_text(re.compile('还剩 1 个文件'))
        shot('too-large')
        page.get_by_test_id('local-folder-again').click()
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
        # name: (step, inspection, project, report, volume)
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
            'offline': ('checking', None, None, None, None),
        }
        now = {}

        def answer(route):
            step_, inspection, shown, shown_report, disk = now['state']
            if route.request.url.endswith('/inspect'):
                if inspection is None:
                    return route.abort()
                # A folder with a copy opens at once; its report is asked for from the overview instead.
                return route.fulfill(json={**look, **inspection, 'project': shown if shown and not shown['hasCopy'] else None})
            if route.request.url.endswith('/api/local-projects') and route.request.method == 'POST':
                return route.fulfill(status=202, json=dict(project=shown))
            return route.fulfill(json=dict(project=shown, report=shown_report, volume=disk or volume, defaultRules=skipped))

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
        assert not errors, errors
        print('PASS: title bar with names of 20 and 60 characters: a question, a failure and a success differ in words and icon')
        print(f'PASS: {len(states)} states of the panel in both themes at 1024 and 1440: no overflow, contrast, names, focus, Escape, no first, keys held down')
        page.close()
    finally:
        proc.stdin.close()
        proc.wait(timeout=30)
        (Path(tmp) / 'fixture-session').unlink(missing_ok=True)
        browser.close()
