"""Build first. Opening folders through the real kernel in Chrome: Git at once, a plain folder after consent, import
progress, the report and its ticks, a large folder's question, one past the limits, and the tab icons. No models."""
from pathlib import Path
import hashlib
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
    before = {p: snapshot(p) for p in (git, small, large, huge)}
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
        page.add_init_script("window.agentOfficeDesktop = { platform: 'windows', selectWorkspaceDirectory: async () => window.__picked };")
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        dialog = page.get_by_test_id('local-folder-dialog')
        body = page.get_by_test_id('local-folder-body')
        tabs = page.get_by_test_id('project-tab')
        expect(page.get_by_test_id('composer-textarea')).to_be_enabled()

        def pick(path):
            page.evaluate('p => { window.__picked = p; }', str(path))
            page.get_by_test_id('topbar-open-workspace-button').click()

        def step(name):
            expect(body).to_have_attribute('data-step', name, timeout=60000)

        def shot(name):
            page.wait_for_timeout(250)
            assert body.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), name + ' scrolls sideways'
            page.screenshot(path=out / f'local-folder-{name}.png')

        def tab(path):
            return tabs.filter(has_text=path.name)

        pick(git)
        expect(tab(git).locator('[data-project-kind=git]')).to_have_count(1)
        expect(dialog).to_have_count(0)
        print('PASS: a Git folder opens at once')

        pick(small)
        step('consent')
        expect(body).to_contain_text('内部副本')
        assert not (Path(tmp) / '.agenthub' / 'local').exists(), 'nothing is written before the user agrees'
        shot('consent')
        page.get_by_test_id('local-folder-close').click()
        expect(dialog).to_have_count(0)
        assert page.kernel_get(url + 'api/local-projects').json() == {'projects': []}
        pick(small)
        step('consent')
        page.get_by_test_id('local-folder-agree').click()
        step('report')
        expect(body).to_contain_text('已纳入 2 个文件')
        shot('report')
        page.get_by_label('my-secret-notes.txt').check()
        page.get_by_test_id('local-folder-refresh').click()
        expect(body).to_contain_text('已纳入 3 个文件', timeout=60000)
        expect(page.get_by_label('my-secret-notes.txt')).to_be_checked()
        expect(page.get_by_label('.env')).not_to_be_checked()
        page.get_by_test_id('local-folder-open').click()
        expect(dialog).to_have_count(0)
        expect(tab(small).locator('[data-project-kind=local]')).to_have_count(1)
        expect(tab(small)).to_have_attribute('title', re.compile('本地文件夹（内部副本）'))
        print('PASS: consent, import, report, one ticked file, project tab with the folder icon')

        pick(large)
        step('consent')
        page.get_by_test_id('local-folder-agree').click()
        step('ask')
        expect(body).to_contain_text('5 个文件')
        shot('ask')
        page.get_by_test_id('local-folder-answer').click()
        step('report')
        page.get_by_test_id('local-folder-refresh').click()
        step('ask')
        page.get_by_role('button', name='先不刷新').click()
        step('report')
        page.get_by_test_id('local-folder-close').click()
        print('PASS: a large folder asks, and asks again at the next refresh')

        pick(huge)
        step('consent')
        page.get_by_test_id('local-folder-agree').click()
        step('tooLarge')
        expect(page.get_by_test_id('local-folder-answer')).to_have_count(0)
        expect(page.get_by_test_id('local-folder-again')).to_be_disabled()
        shot('too-large')
        page.get_by_label('旧素材/').check()
        page.get_by_test_id('local-folder-again').click()
        step('report')
        expect(body).to_contain_text('已纳入 1 个文件')
        page.get_by_test_id('local-folder-close').click()
        print('PASS: past the limits there is no "import anyway"; leaving out the largest folder lets it in')

        pick(Path(tmp) / '.agenthub')
        step('unsupported')
        page.get_by_test_id('local-folder-close').click()

        # Opened again: straight to the project; the overview leads back to the report.
        pick(small)
        expect(dialog).to_have_count(0)
        expect(tab(small)).to_have_attribute('aria-pressed', 'true')
        page.get_by_test_id('project-overview').click()
        overview = page.get_by_test_id('project-dialog')
        overview.get_by_test_id('project-card').filter(has_text=small.name).get_by_test_id('open-local-report').click()
        step('report')
        page.set_viewport_size({'width': 420, 'height': 800})
        shot('report-narrow')
        page.keyboard.press('Escape')
        expect(dialog).to_have_count(0)
        assert {p: snapshot(p) for p in before} == before, 'the folders of the user changed'
        assert not errors, errors
        print('PASS: reopened without asking; report from the overview; every folder untouched')
        page.close()
    finally:
        proc.stdin.close()
        proc.wait(timeout=30)
        (Path(tmp) / 'fixture-session').unlink(missing_ok=True)
        browser.close()
