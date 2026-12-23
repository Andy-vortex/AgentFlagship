"""Real Chrome, production UI, isolated in-memory kernel; no model calls. Usage: python3 scripts/verify-org-browser.py OUT

Importing an organization (settings, 组织架构): what the yes is bound to. In this order:
  1. Every preview starts unticked: another file chosen in the very moment the dialog closes (it is still fading
     out), or while it is open, brings none of the last one's ticks along.
  2. Closed, the dialog gives focus back to the button that opened it, never to the message box behind the settings.
  3. No key says yes by itself: focus starts on the text, and a key still held down does nothing on 「确认导入」.
  4. Edits are never dropped in silence: made while a file is being checked, no preview opens; with unsaved edits both
     buttons wait, and a yes imports nothing.
  5. Changed elsewhere meanwhile (409): compared again, unticked again, focus goes to the list of changes.
     An import that fails otherwise keeps the preview and its ticks, and focus stays in the dialog, off every button.
  6. What lets somebody do more because of the two rules is marked, in words.
  7. While limits are in effect, the preview says that the import switches them off, also when nothing else changes.
"""
import json, os, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, stop_fixture
from playwright.sync_api import expect, sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)

# Closes the dialog and chooses a file in one go, as no hand and no driver could: 0 ms between the two.
CLOSE_AND_CHOOSE = """([how, text]) => {
  const at = (id) => document.querySelector(`[data-testid=${id}]`);
  if (how === 'Escape') document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  else at('org-import-cancel').click();
  return new Promise((done) => setTimeout(() => {
    const files = new DataTransfer(), input = at('org-import-file');
    files.items.add(new File([text], 'b.json', { type: 'application/json' }));
    input.files = files.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
    done(!!at('org-import-dialog')?.inert);
  }, 0));
}"""

with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                             'scripts/delivery-fixture.mts', str(port), 'ADVICE', STOP_ON_STDIN], cwd=root, env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    errors, imports = [], []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.on('request', lambda r: imports.append(r.url) if r.url.endswith('/api/org/import') else None)
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    tid = page.get_by_test_id
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        auth = {'Authorization': 'Bearer ' + (Path(tmp) / 'fixture-session').read_text()}

        def kernel(method, path, data=None):
            res = page.request.fetch(url + 'api/org' + path, method=method, headers=auth, max_redirects=0,
                                     data=None if data is None else json.dumps(data))
            assert res.ok, res.text()
            return res.json()

        def staff_name():
            return next(p for p in kernel('GET', '')['positions'] if p['id'] == 'pos.staff')['name']

        def open_org():
            page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
            page.locator('[data-kernel-status=connected]').wait_for()
            page.keyboard.press('Control+,')
            tid('settings-tab-org').click()
            expect(tid('org-import')).to_be_enabled()

        def variant(name, **grants):
            file = json.loads(json.dumps(base))
            staff = next(p for p in file['positions'] if p['id'] == 'pos.staff')
            staff['name'] = name
            staff['duties']['summary'] = name + '的职责'
            staff['grants'].update(grants)
            file['members'] = [{'agentId': 'codex', 'positionId': 'pos.staff', 'departmentId': None, 'reportsTo': '~user',
                                'personalDuty': '', 'limits': {}}]
            return file

        def choose(file):
            tid('org-import-file').set_input_files({'name': 'x.json', 'mimeType': 'application/json',
                                                    'buffer': json.dumps(file, ensure_ascii=False).encode()})

        def choose_by_button(file):
            with page.expect_file_chooser() as chooser:
                tid('org-import').click()
            chooser.value.set_files({'name': 'x.json', 'mimeType': 'application/json',
                                     'buffer': json.dumps(file, ensure_ascii=False).encode()})

        dialog, confirm = tid('org-import-dialog'), tid('org-import-confirm')
        ticks = [tid('org-import-seen-duties'), tid('org-import-seen-permissions')]

        def tick_all():
            expect(confirm).to_be_disabled()
            for tick in ticks:
                tick.check()
            expect(confirm).to_be_enabled()

        def unticked(what):
            state = [tick.is_checked() for tick in ticks] + [confirm.is_enabled()]
            assert state == [False, False, False], f'{what}: ticks and confirm of the last preview are still there: {state}'

        def close():
            page.keyboard.press('Escape')
            expect(dialog).to_have_count(0)

        open_org()
        base = kernel('GET', '/export')
        a, b = variant('甲'), variant('乙', canReview=True, canSupervise=True)

        # 1. Each preview is ticked on its own.
        for how in ('Escape', 'button'):
            choose(a)
            expect(dialog).to_contain_text('甲的职责')
            tick_all()
            fading = page.evaluate(CLOSE_AND_CHOOSE, [how, json.dumps(b, ensure_ascii=False)])
            assert fading, 'the last preview was gone already: this did not test the moment it fades out'
            expect(dialog).to_contain_text('乙的职责')
            unticked('closed by ' + how)
            close()
        choose(a)
        expect(dialog).to_contain_text('甲的职责')
        tick_all()
        choose(b)
        expect(dialog).to_contain_text('乙的职责')
        unticked('chosen while open')
        ticks[0].check()
        expect(confirm).to_be_disabled()
        page.screenshot(path=str(out / 'org-import-unticked.png'))
        close()
        assert not imports and staff_name() == '员工'
        print('PASS each preview starts unticked: 0 ms after closing the last one, and in its place', flush=True)

        # 2. Focus goes back to the button.
        for leave in ('Escape', 'button'):
            choose_by_button(a)
            expect(tid('org-import-changes')).to_be_focused()
            if leave == 'Escape':
                page.keyboard.press('Escape')
            else:
                tid('org-import-cancel').click()
            expect(dialog).to_have_count(0)
            expect(tid('org-import')).to_be_focused()
        print('PASS focus goes back to the import button', flush=True)

        # 3. Keys.
        choose_by_button(b)
        tick_all()
        tid('org-import-changes').focus()
        for key in ('Enter', 'Space'):
            page.keyboard.press(key)
        for key in ('Enter', 'Space'):
            tid('org-import-changes').focus()
            page.keyboard.down(key)
            confirm.focus()
            page.keyboard.down(key)  # held: this one is a repeat
            page.keyboard.down(key)
            page.keyboard.up(key)
        expect(confirm).to_be_enabled()
        assert not imports and staff_name() == '员工', f'imported by a key nobody pressed on the button: {imports}'
        page.keyboard.press('Enter')
        expect(dialog).to_have_count(0)
        expect(tid('org-save-bar')).to_contain_text('已导入。职位限制：未生效。')
        assert len(imports) == 1 and staff_name() == '乙'
        assert kernel('GET', '/export') == b and kernel('GET', '')['enforced'] is False
        print('PASS a held key does not confirm; a fresh one does, and stores the file that was shown', flush=True)

        # 4. Edited while the file is being checked.
        waiting = []
        page.route('**/api/org/check', waiting.append)
        with page.expect_request('**/api/org/check'):
            choose(a)
        tid('org-position-pos.staff').click()
        tid('org-position-name').fill('没保存的')
        expect(tid('org-import')).to_be_disabled()
        page.unroute('**/api/org/check')
        waiting.pop().continue_()
        expect(tid('org-transfer-problem')).to_contain_text('没保存的改动')
        expect(dialog).to_have_count(0)
        expect(tid('org-position-name')).to_have_value('没保存的')
        expect(tid('org-export')).to_be_disabled()
        expect(tid('org-import')).to_be_disabled()
        tid('org-discard').click()
        expect(tid('org-import')).to_be_enabled()
        # The draft became one with unsaved edits after the preview opened: typed back to what was stored, then stored anew.
        tid('org-position-pos.staff').click()
        tid('org-position-name').fill('乙乙')
        tid('org-position-name').fill('乙')
        choose_by_button(a)
        tick_all()
        elsewhere = {k: b[k] for k in ('rules', 'positions', 'departments', 'members')}
        elsewhere['departments'] = [{'id': 'dept_0123456789abcdef', 'name': '前端部', 'sortOrder': 0}]
        kernel('PUT', '', {**elsewhere, 'revision': kernel('GET', '')['revision'], 'enforced': False})
        expect(tid('org-elsewhere')).to_have_count(1)
        confirm.click()
        expect(tid('org-import-problem')).to_contain_text('没保存的改动')
        close()
        tid('org-take-latest').click()
        expect(tid('org-import')).to_be_enabled()
        assert len(imports) == 1 and staff_name() == '乙'
        print('PASS edits made during the check are kept', flush=True)

        # 5. Changed elsewhere between the check and the yes.
        choose_by_button(a)
        expect(dialog).to_contain_text('甲的职责')
        tick_all()
        now = kernel('GET', '')
        kernel('POST', '/import', {'revision': now['revision'], 'file': json.dumps(variant('别处改的'))})
        with page.expect_response('**/api/org/import') as refused:
            confirm.click()
        assert refused.value.status == 409
        expect(tid('org-import-problem')).to_contain_text('请再看一遍')
        expect(dialog).to_contain_text('别处改的')
        unticked('compared again')
        expect(tid('org-import-changes')).to_be_focused()
        page.keyboard.press('Enter')
        assert staff_name() == '别处改的'
        tick_all()
        confirm.click()
        expect(dialog).to_have_count(0)
        expect(tid('org-import')).to_be_focused()
        assert kernel('GET', '/export') == a
        print('PASS a conflict is compared and ticked again, focus is on the list', flush=True)

        page.route('**/api/org/import', lambda r: r.fulfill(status=500, json={'error': 'x', 'code': 'INTERNAL'}))
        choose_by_button(b)
        expect(dialog).to_contain_text('乙的职责')
        tick_all()
        confirm.focus()
        page.keyboard.press('Enter')
        expect(tid('org-import-problem')).to_contain_text('没有导入')
        expect(confirm).to_be_enabled()
        expect(dialog).to_be_focused()  # the dialog itself, none of its buttons
        page.unroute('**/api/org/import')
        close()
        expect(tid('org-import')).to_be_focused()
        assert kernel('GET', '/export') == a
        print('PASS a failed import keeps the preview, focus stays in the dialog', flush=True)

        # 6. Marks that hang on the two rules.
        ruled = json.loads(json.dumps(a))
        ruled['rules'] = {'subtreeDispatch': True, 'reviewerOutranks': True}
        ruled['members'].append({**a['members'][0], 'agentId': 'claude'})
        kernel('POST', '/import', {'revision': kernel('GET', '')['revision'], 'file': json.dumps(ruled)})
        below = json.loads(json.dumps(ruled))
        staff = next(p for p in below['positions'] if p['id'] == 'pos.staff')
        staff['rank'] += 1
        below['members'][0]['reportsTo'] = 'claude'
        choose(below)
        for card, field, words in (('pos.staff', 'rank', '能复核他们的人可能变多'), ('codex', 'reportsTo', '能给他派活的主控可能变多')):
            row = tid('org-import-change-' + card).get_by_test_id('org-import-field-' + field)
            expect(row).to_have_attribute('data-wider', 'true')
            expect(row).to_contain_text(words)
        expect(dialog).to_contain_text('包括标出的 2 处')
        page.screenshot(path=str(out / 'org-import-marked.png'))
        fields = tid('org-import-changes').locator('[data-wider]')
        expect(fields).to_have_count(2)
        close()
        choose(b)  # also changes names, duties and what is not marked
        expect(dialog).to_contain_text('乙的职责')
        everything = fields.count()
        tid('org-import-marked-only').check()
        expect(tid('org-import-changes').locator('[data-wider=false]')).to_have_count(0)
        assert 0 < fields.count() < everything
        expect(dialog).to_contain_text('其余改动没有显示，导入时一样会改')
        expect(confirm).to_be_disabled()
        page.screenshot(path=str(out / 'org-import-marked-only.png'))
        close()
        print('PASS a lower rank and a new superior are marked while the rules are on', flush=True)

        # An export too long to come back is still saved, and says so.
        def huge(route):
            answer = route.fetch()
            many = [{'id': f'dept_{i:016x}', 'name': '部' * 14, 'sortOrder': i} for i in range(30000)]
            route.fulfill(response=answer, json={**answer.json(), 'departments': many})
        page.route('**/api/org/export*', huge)
        with page.expect_download():
            tid('org-export').click()
        expect(tid('org-transfer-problem')).to_contain_text('导不回来')
        page.unroute('**/api/org/export*')

        # 7. Limits in effect, as a later version will say (this kernel never switches them on).
        def enforced(route):
            answer = route.fetch()
            route.fulfill(response=answer, json={**answer.json(), 'enforced': True})
        page.route('**/api/org', enforced)
        open_org()
        expect(tid('org-enforcement')).to_contain_text('职位限制：已生效')
        for file, same in ((below, False), (ruled, True)):
            choose(file)
            expect(tid('org-import-enforcement')).to_contain_text('职位限制现在是已生效；导入后会关掉')
            if same:
                expect(dialog).to_contain_text('没有要改的')
                expect(confirm).to_be_enabled()
                page.screenshot(path=str(out / 'org-import-turns-off.png'))
            else:
                expect(confirm).to_be_disabled()
            close()
        page.unroute('**/api/org')
        open_org()
        choose(ruled)
        expect(tid('org-import-enforcement')).to_contain_text('还是关着的')
        expect(confirm).to_be_disabled()
        close()
        print('PASS the preview says when an import switches the limits off', flush=True)

        assert not errors, errors
    except Exception:
        page.screenshot(path=str(out / 'failed.png'))
        raise
    finally:
        page.close()
        browser.close()
        stop_fixture(proc, tmp)
