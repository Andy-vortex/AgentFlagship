"""Build first. Real local kernel/SQLite/Chrome, synthetic approval and merge evidence, no external models."""
from pathlib import Path
import os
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
with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as tmp, sync_playwright() as api:
    env = dict(HOME=tmp,TMPDIR=tmp,LANG='en_US.UTF-8',PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1')
    for key in ('AF_FIXTURE_KERNEL','AF_KERNEL_BIN'):
        if os.environ.get(key): env[key] = os.environ[key]
    is_ts = os.environ.get('AF_FIXTURE_KERNEL') == 'ts'
    browser = api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking'])
    errors = []
    for turn in range(2):
        with socket.socket() as sock:
            sock.bind(('127.0.0.1',0))
            port = sock.getsockname()[1]
        proc = subprocess.Popen([shutil.which('node'),'--import','./packages/kernel/node_modules/tsx/dist/loader.mjs',
            'scripts/delivery-fixture.mts',str(port),'WORKBENCH_RESTART' if turn else 'WORKBENCH'],cwd=root,env=env,stdout=subprocess.PIPE,text=True)
        try:
            assert any(line.startswith('AF_READY') for line in proc.stdout)
            url = f'http://127.0.0.1:{port}/'
            page = browser.new_page(viewport={'width':1280,'height':860},locale='zh-CN')
            page.set_default_timeout(12000)
            page.on('pageerror',lambda e: errors.append(str(e)))
            page.route('**/*',lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
            page.goto(url,wait_until='domcontentloaded')
            connect(page,tmp)
            tabs = page.get_by_test_id('project-tab')
            text = page.get_by_test_id('composer-textarea')
            menu = page.get_by_test_id('project-overview')
            dialog = page.get_by_test_id('project-dialog')
            expect(text).to_be_enabled()
            if not turn:
                expect(tabs).to_have_count(1)
                assert tabs.first.get_attribute('title').replace('\\','/').endswith('/last-seat') and '长项目' not in tabs.first.get_attribute('title')
                text.fill('A 的草稿')
                page.locator('input[type=file][multiple]').first.set_input_files({'name':'alpha.txt','mimeType':'text/plain','buffer':b'alpha'})
                expect(page.get_by_text('alpha.txt',exact=True).first).to_be_visible()
                menu.click()
                expect(dialog).to_contain_text('1 待确认 · 1 待合入')
                expect(dialog.get_by_test_id('project-card')).to_have_count(2)
                expect(dialog).to_contain_text('3,950 tokens')
                dialog.get_by_test_id('open-approval').click()
                expect(tabs).to_have_count(2)
                expect(page.locator('[id^=approval-]')).to_be_focused()
                expect(text).to_have_value('')
                expect(page.get_by_text('alpha.txt',exact=True)).to_have_count(0)
                text.fill('B 的草稿')
                expect(text).to_have_attribute('data-draft','saved')
                menu.click()
                dialog.get_by_test_id('open-merge').click()
                expect(text).to_have_value('A 的草稿')
                expect(page.get_by_text('alpha.txt',exact=True).first).to_be_visible()
                expect(page.locator('[data-reason="AWAITING_MERGE"]:visible').first).to_be_visible()
                tabs.nth(1).click()
                expect(text).to_have_value('B 的草稿')
                page.get_by_test_id('project-workbench').get_by_title('收起标签，任务继续运行').click()
                expect(tabs).to_have_count(1)
                menu.click()
                expect(dialog.get_by_test_id('open-merge')).to_have_count(1)
                dialog.get_by_test_id('open-merge').click()
                expect(tabs).to_have_count(2)
                expect(text).to_have_value('A 的草稿')
                expect(tabs.nth(1)).to_have_attribute('aria-pressed','true')
                print('PASS: same-name paths, scoped drafts and upload, approval focus, pending merge, close and reopen')
            else:
                if is_ts:
                    assert (Path(tmp)/'lab.db.pre-1.7.0.bak').stat().st_size > 0
                else:
                    # docs/kernel-contract/parity.md P17: Rust kernel takes a checked copy before every schema upgrade (`schema-v<N>.bak`).
                    assert (Path(tmp)/'.agenthub'/'history.db.schema-v0.bak').stat().st_size > 0
                expect(tabs).to_have_count(2)
                expect(tabs.nth(1)).to_have_attribute('aria-pressed','true')
                expect(text).to_have_value('A 的草稿')
                expect(page.get_by_text('alpha.txt',exact=True).first).to_be_visible()
                tabs.first.click()
                expect(text).to_have_value('B 的草稿')
                menu.click()
                expect(dialog).to_contain_text('1 待确认 · 1 待合入')
                for width in (1280,820):
                    page.set_viewport_size({'width':width,'height':820})
                    assert dialog.evaluate('(d) => d.scrollWidth <= d.clientWidth+1')
                    page.wait_for_timeout(220)
                    page.screenshot(path=out/f'workbench-{width}.png')
                page.keyboard.press('Escape')
                expect(dialog).not_to_be_visible()
                assert not errors, errors
                print('PASS: new kernel process and port, same tabs/order, active session, both drafts, attachment and both pending items; 1280/820')
            page.close()
        finally:
            proc.terminate()
            proc.wait(timeout=15)
            (Path(tmp)/'fixture-session').unlink(missing_ok=True)
    browser.close()
