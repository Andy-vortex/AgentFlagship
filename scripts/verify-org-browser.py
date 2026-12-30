"""Real Chrome, production UI, isolated in-memory kernel; no model calls. Usage: python3 scripts/verify-org-browser.py OUT

Importing an organization (settings, 组织架构): what the yes is bound to. In this order:
  1. Every preview starts unticked: another file chosen in the very moment the dialog closes (it is still fading
     out), or while it is open, brings none of the last one's ticks along.
  2. Closed, the dialog gives focus back to the button that opened it, never to the message box behind the settings.
  3. No key says yes by itself: focus starts on the text, and a key still held down does nothing on 「确认导入」
     (packages/ui/src/components/heldKeys.ts, for the whole page).
  4. Edits are never dropped in silence: made while a file is being checked, no preview opens; with unsaved edits both
     buttons wait, and a yes imports nothing.
  5. Changed elsewhere meanwhile (409): compared again, unticked again, focus goes to the list of changes.
     An import that fails otherwise keeps the preview and its ticks, and focus stays in the dialog, off every button.
  6. What lets somebody do more because of the two rules is marked, in words.
  7. While limits are in effect, the preview says that the import switches them off, also when nothing else changes.
  8. Salary multipliers are a group of their own, unticked: imported so, they stay; a tick changes its own row and no
     other; closed and opened again, no tick is left; a key held down makes none. Contrast in both themes, printed.
     The row of a position names everybody on it, the sentence above the button counts who really changes, and a
     member's own limits that go are said.
  9. A template is always asked about first, and never changes a salary multiplier by itself: the same rows, unticked,
     with both numbers; by keyboard alone, one tick changes one row. Who would lose a multiplier with a position stays.
 10. The position editor shows the multiplier and changes it; a number the kernel refuses is not sent.
 11. What is typed there is taken as it stands or refused with a reason, never made into another number.
 12. Steps that are not saved in between (one template on another, a template after deleting a position) are compared
     with what is saved: nothing ticked, the kernel has the multiplier it had.
 13. Changed elsewhere meanwhile: a multiplier that differs is a row of its own, unticked, and stays unless ticked.
 14. What a save tells the kernel as agreed is what was ticked, read from the request itself: with nothing ticked there is
     none, a refusal (409) stores nothing and shows the conflict or the number, and why saving is off is said beside it.
 15. A member who gets another multiplier because the position is deleted or changed is told so, from what to what.
 16. A file that is refused lists every fault by row and name; ticks that do not work out name whom to tick, and doing so is
     enough; an import that comes to what is stored says that nothing changed, not that it was imported.
 17. While limits hold, a save the service refuses for new serious findings asks for them one by one and is sent again with
     exactly those; no key says yes by itself; closed, nothing is stored and no tick is left. This kernel never switches the
     limits on (first checked here, with what the page says then), so the rest is on the page's own stand-in service.
     What cannot be pressed has a dashed edge, also in greys.
 18. A position that is gone from the stored data (an edit by hand) is said so beside who held it, in words and with an
     icon, never as "no position"; the finding names him, and the limits can be switched off although nothing can be saved.
     The chart tells it from "no position" too. When the kernel refuses to switch off, the page says that it did not, why, and
     that the limits still hold, until the user tries again.
 19. A save whose answer is lost on the way back: the page reads again and says that it is stored, that it is not, or, when
     nothing can be read, that nobody knows; then reading again is offered. The save is sent once each time.
 22. A broken page in the file of what the page needs beside the organization (the long text of a member, the members, their
     connections, the sessions): what cannot be read and why is said, and whether the limits hold; they go off by a button and
     a yes, never by Enter alone, and then the page says that they are off, also after a reload.
"""
import json, os, re, shutil, socket, sqlite3, subprocess, sys, tempfile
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

# Every word and icon of the salary group with its colour, what is painted behind it and their contrast.
CONTRAST = """() => {
  const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (text) => { c.clearRect(0, 0, 1, 1); c.fillStyle = text; c.fillRect(0, 0, 1, 1); const d = c.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const over = (a, b) => [0, 1, 2].map((i) => a[i] * a[3] + b[i] * (1 - a[3]));
  const lum = (v) => { const [r, g, b] = v.map((x) => { x /= 255; return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const found = {};
  for (const el of document.querySelectorAll('[data-testid=org-transfer-problem] *, [data-testid=org-import-problem] *, [data-testid=org-import-pay] *, [data-testid=org-import-pay-count], [data-testid=org-import-limits-lost] *, [data-testid=org-import-findings-note], [data-testid=org-preset-confirm] *, [data-testid=org-elsewhere] *, [data-testid=org-save-bar] p, [data-testid^=org-member-pay-], [data-testid^=org-member-pay-] *, [data-testid^=org-member-lost-], [data-testid^=org-member-lost-] *, [data-testid=org-position-remove-confirm] *, [data-testid=org-position-pay-note], [data-testid=org-position-pay-changed], [data-testid=org-position-pay-changed] *')) {
    const icon = el.localName === 'svg';
    if (!icon && ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
    const layers = [];
    for (let p = el; p; p = p.parentElement) { const bg = rgba(getComputedStyle(p).backgroundColor); if (bg[3]) layers.push(bg); if (bg[3] === 1) break; }
    let back = [255, 255, 255];
    for (const layer of layers.reverse()) back = over(layer, back);
    const front = over(rgba(getComputedStyle(el).color), back), [a, b] = [lum(front), lum(back)];
    const hex = (v) => '#' + v.map((x) => Math.round(x).toString(16).padStart(2, '0')).join('');
    const ratio = Math.round((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) * 100) / 100;
    const key = `${icon ? 'icon' : 'text'} ${hex(front)} on ${hex(back)}`;
    found[key] = [ratio, icon ? el.getAttribute('class').split(' ').find((n) => n.startsWith('lucide-')) : el.textContent.trim().slice(0, 14)];
  }
  return found;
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

        # 8. Salary multipliers.
        less = json.loads(json.dumps(ruled))
        next(p for p in less['positions'] if p['id'] == 'pos.gm')['payMultiplierPct'] = 80
        kernel('POST', '/import', {'revision': kernel('GET', '')['revision'], 'file': json.dumps(less),
                                   'acceptPay': [{'subject': 'position', 'id': 'pos.gm'}]})
        paid = json.loads(json.dumps(less))
        at = {p['id']: p for p in paid['positions']}
        at['pos.staff'].update(payMultiplierPct=150, name='组员')
        paid['positions'].append({**at['pos.director'], 'id': 'pos_00000000000000aa', 'name': '顾问', 'payMultiplierPct': 200, 'sortOrder': 9})
        paid['members'][0]['positionId'] = 'pos.gm'
        rows = ('pos.staff', 'pos_00000000000000aa', 'codex')

        def box(name):
            return tid('org-import-pay-' + name).locator('input')

        def ticked_pay():
            return [name for name in rows if box(name).is_checked()]

        def say_yes():
            for tick in ticks:
                if tick.count():
                    tick.check()

        def pays():
            org = kernel('GET', '/export')
            return ({p['name']: p['payMultiplierPct'] for p in org['positions'] if p['id'] in ('pos.gm', *rows)},
                    {m['agentId']: m['positionId'] for m in org['members']})

        held_before = pays()
        choose_by_button(paid)
        group = tid('org-import-pay')
        expect(group).to_contain_text('默认不改工资系数，要改请逐行勾选')
        expect(group.locator('input')).to_have_count(len(rows))
        for name, words in (('pos.staff', '从 100% 变成 150%'), ('pos_00000000000000aa', '从 100% 变成 200%'),
                            ('codex', '从 100% 变成 80%')):
            expect(tid('org-import-pay-' + name)).to_contain_text(words)
            expect(tid('org-import-pay-' + name)).to_contain_text('没勾选')
        assert ticked_pay() == [], 'a salary multiplier was accepted for the user'
        # A key held down from elsewhere makes no tick; one pressed on it makes one, however long it is held.
        for key in ('Space', 'Enter'):
            tid('org-import-changes').focus()
            page.keyboard.down(key)
            box('pos.staff').focus()
            page.keyboard.down(key); page.keyboard.down(key)
            page.keyboard.up(key)
        assert ticked_pay() == [], 'ticked by a key pressed elsewhere'
        box('pos.staff').focus()
        for _ in range(4):
            page.keyboard.down('Space')
        page.keyboard.up('Space')
        assert ticked_pay() == ['pos.staff']
        expect(tid('org-import-pay-pos.staff')).to_contain_text('已勾选：改成 150%')
        for theme in ('light', 'dark'):
            page.emulate_media(color_scheme=theme)
            page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
            page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
            tid('org-import-changes').evaluate('e => { e.scrollTop = 0; }')
            page.screenshot(path=str(out / f'org-import-pay-{theme}.png'))
            colours = page.evaluate(CONTRAST)
            for what, (ratio, sample) in colours.items():
                print(f'  contrast {theme}: {ratio} {what} ({sample})', flush=True)
                assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)
        page.emulate_media(color_scheme='light')
        close()
        choose_by_button(paid)
        expect(group).to_be_visible()
        assert ticked_pay() == [], 'a tick outlived its preview'
        assert pays() == held_before

        # Nothing ticked: everything else is imported, every multiplier stays, and codex with its own.
        say_yes()
        confirm.click()
        expect(dialog).to_have_count(0)
        assert pays() == ({'总经理': 80, '组员': 100, '顾问': 100}, {'codex': 'pos.staff', 'claude': 'pos.staff'}), pays()
        # One ticked: that row and no other.
        for name, wanted in (('pos_00000000000000aa', ({'总经理': 80, '组员': 100, '顾问': 200}, {'codex': 'pos.staff', 'claude': 'pos.staff'})),
                             ('codex', ({'总经理': 80, '组员': 100, '顾问': 200}, {'codex': 'pos.gm', 'claude': 'pos.staff'}))):
            choose_by_button(paid)
            expect(group).to_be_visible()
            box(name).check()
            if name == 'codex':
                page.screenshot(path=str(out / 'org-import-pay-member.png'))
            say_yes()
            confirm.click()
            expect(dialog).to_have_count(0)
            assert pays() == wanted, (name, pays())
        # Six on a position that gets another name and salary; one loses its row, its limits and its position.
        crowd = json.loads(json.dumps(kernel('GET', '/export')))
        six = ['codex', 'claude', 'gemini', 'm1', 'm2', 'm3']
        lead = {**at['pos.staff'], 'id': 'pos_00000000000000bb', 'name': '部门带头人', 'payMultiplierPct': 150, 'sortOrder': 8}
        next(p for p in crowd['positions'] if p['id'] == 'pos.staff').update(name='员工', payMultiplierPct=100)
        crowd['positions'].append(lead)
        crowd['members'] = [{**ruled['members'][0], 'agentId': name, 'positionId': 'pos.staff', 'reportsTo': None} for name in six]
        crowd['members'].append({**crowd['members'][0], 'agentId': 'm4', 'positionId': lead['id'], 'limits': {'writeScope': ['src/'], 'maxTasksPerRun': 1}})
        found = kernel('POST', '/check', {'file': json.dumps(crowd)})['pay']
        kernel('POST', '/import', {'revision': kernel('GET', '')['revision'], 'file': json.dumps(crowd),
                                   'acceptPay': [{'subject': r['subject'], 'id': r['id']} for r in found]})
        checked = kernel('POST', '/check', {'file': json.dumps(crowd)})
        assert (checked['changes'], checked['pay']) == ([], []), checked
        renamed = json.loads(json.dumps(crowd))
        next(p for p in renamed['positions'] if p['id'] == 'pos.staff').update(name='顾问二', payMultiplierPct=300)
        renamed['positions'] = [p for p in renamed['positions'] if p['id'] != lead['id']]
        renamed['members'] = [m for m in renamed['members'] if m['agentId'] != 'm4']
        choose_by_button(renamed)
        staff, count = tid('org-import-pay-pos.staff'), tid('org-import-pay-count')
        for words in ('现在叫「员工」，文件里改名为「顾问二」', '现在由 6 位成员担任', 'm1、m2、m3', '勾选后这 6 位的系数都从 100% 变成 300%'):
            expect(staff).to_contain_text(words)
        cleared = '他原来的个人限制（只收这些文件夹里的改动：src/；每一轮最多接几个任务：1 个）会被清掉。'
        for card in ('org-import-pay-m4', 'org-import-change-m4'):
            expect(tid(card)).to_contain_text(cleared)
        for name in six:  # another name and salary allow nobody more
            expect(tid('org-import-change-' + name).locator('[data-wider=true]')).to_have_count(0)
        expect(count).to_have_text('按现在的勾选：工资系数都不变。')
        staff.locator('input').check()
        expect(count).to_have_text('按现在的勾选：1 个职位、6 位成员的工资系数会变，其余不变。')
        for theme in ('light', 'dark', 'grey'):
            page.emulate_media(color_scheme='dark' if theme == 'dark' else 'light')
            page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='dark' if theme == 'dark' else 'light')
            page.evaluate("g => { document.documentElement.style.filter = g ? 'grayscale(1)' : ''; }", theme == 'grey')
            for name, card in (('crowd', staff), ('limits', tid('org-import-change-m4'))):
                card.evaluate("e => e.scrollIntoView({ block: 'center' })")
                page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
                page.screenshot(path=str(out / f'org-import-pay-{name}-{theme}.png'))
            if theme != 'grey':
                for what, (ratio, sample) in page.evaluate(CONTRAST).items():
                    print(f'  contrast {theme}: {ratio} {what} ({sample})', flush=True)
                    assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)
        page.evaluate("() => { document.documentElement.style.filter = ''; }")
        clipped = tid('org-import-dialog').evaluate("d => [...d.querySelectorAll('span, p')].filter((e) => getComputedStyle(e).display !== 'inline' && e.clientWidth && e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent.slice(0, 40))")
        assert clipped == [], clipped
        say_yes()
        confirm.click()
        expect(dialog).to_have_count(0)
        now = kernel('GET', '/export')
        pct = {p['id']: p['payMultiplierPct'] for p in now['positions']}
        assert {m['agentId']: (pct[m['positionId']], m['limits']) for m in now['members']} == {**{name: (300, {}) for name in six}, 'm4': (150, {})}, now['members']
        print('PASS a position row names who goes along, the count is what the kernel does, cleared limits are said', flush=True)

        print('PASS salary multipliers change only where ticked, row by row, and start unticked every time', flush=True)

        # 9. A template. Stored by now: 总经理 80%, 员工 (called 顾问二) 300% with six on it, 部门带头人 150% with m4.
        def salaries():
            org = kernel('GET', '/export')
            pct = {p['id']: p['payMultiplierPct'] for p in org['positions']}
            return pct, {m['agentId']: pct.get(m['positionId'], 100) for m in org['members']}

        def tab_to(target):
            for _ in range(80):
                if target.evaluate('e => e === document.activeElement'):
                    return
                page.keyboard.press('Tab')
            raise AssertionError('Tab does not get there')

        def saved(press):
            with page.expect_response(lambda r: r.url.endswith('/api/org') and r.request.method == 'PUT') as put:
                press()
            assert put.value.ok, put.value.text()
            expect(tid('org-save-bar')).to_contain_text('已保存。')

        stored, earned = salaries()
        assert (stored['pos.gm'], stored['pos.staff'], stored[lead['id']]) == (80, 300, 150), stored
        asked, yes, offered = tid('org-preset-confirm'), tid('org-preset-yes'), tid('org-preset-pay')
        for key in ('small', 'standard', 'strict'):
            tid('org-preset-' + key).click()
            expect(asked).to_be_visible()
            expect(tid('org-save-bar')).to_have_count(1)  # what was said of the import; no unsaved edit
            expect(tid('org-discard')).to_have_count(0)
            boxes = offered.locator('input')
            assert boxes.count() == 3 and not any(boxes.nth(i).is_checked() for i in range(3)), key
            tid('org-preset-no').click()
            expect(asked).to_have_count(0)
            expect(tid('org-preset-' + key)).to_be_focused()
        # Enter opens it; held on, it is no yes.
        page.keyboard.down('Enter')
        expect(asked).to_be_visible()
        yes.focus()
        page.keyboard.down('Enter'); page.keyboard.down('Enter')
        page.keyboard.up('Enter')
        expect(asked).to_be_visible()
        expect(tid('org-discard')).to_have_count(0)
        tid('org-preset-standard').focus()
        page.keyboard.press('Enter')
        for name, words in (('pos.gm', '现在 80% · 模板里 100%'), ('pos.staff', '现在 300% · 模板里 100%'), ('m4', '现在 150% · 模板里 100%')):
            expect(tid('org-preset-pay-' + name)).to_contain_text(words)
            expect(tid('org-preset-pay-' + name)).to_contain_text('没勾选')
        expect(tid('org-preset-kept')).to_contain_text('先不删「部门带头人」')
        # Nothing ticked, by keyboard alone: the template is stored, and everybody earns what they did.
        tab_to(yes)
        page.keyboard.press('Enter')
        expect(tid('org-preset-standard')).to_be_focused()
        tab_to(tid('org-save'))
        saved(lambda: page.keyboard.press('Enter'))
        now, still = salaries()
        assert still == earned, (earned, still)
        assert {k: now[k] for k in stored if k in now} == {k: v for k, v in stored.items() if k in now}, now
        assert next(p for p in kernel('GET', '')['positions'] if p['id'] == 'pos.staff')['name'] == '员工', 'the rest is the template\'s'
        # One ticked: that row and no other.
        tid('org-preset-standard').focus()
        page.keyboard.press('Enter')
        tab_to(tid('org-preset-pay-pos.staff').locator('input'))
        page.keyboard.press('Space')
        expect(tid('org-preset-pay-pos.staff')).to_contain_text('已勾选：改成 100%')
        expect(tid('org-preset-pay-count')).to_have_text('按现在的勾选：1 个职位、6 位成员的工资系数会变，其余不变。')
        for theme in ('light', 'dark', 'grey'):
            page.emulate_media(color_scheme='dark' if theme == 'dark' else 'light')
            page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='dark' if theme == 'dark' else 'light')
            page.evaluate("g => { document.documentElement.style.filter = g ? 'grayscale(1)' : ''; }", theme == 'grey')
            offered.evaluate("e => e.scrollIntoView({ block: 'start' })")
            page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
            page.screenshot(path=str(out / f'org-preset-pay-{theme}.png'))
            if theme != 'grey':
                for what, (ratio, sample) in page.evaluate(CONTRAST).items():
                    print(f'  contrast {theme}: {ratio} {what} ({sample})', flush=True)
                    assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)
        page.evaluate("() => { document.documentElement.style.filter = ''; }")
        tab_to(yes)
        page.keyboard.press('Enter')
        tab_to(tid('org-save'))
        saved(lambda: page.keyboard.press('Enter'))
        assert salaries() == ({**now, 'pos.staff': 100}, {**earned, **{name: 100 for name in six}}), salaries()
        print('PASS a template is always asked about, and changes a salary multiplier only where ticked', flush=True)

        # 10. The position editor.
        puts = []
        page.on('request', lambda r: puts.append(r.post_data) if r.url.endswith('/api/org') and r.method == 'PUT' else None)
        tid('org-position-pos.staff').click()
        pay = tid('org-position-pay')
        expect(pay).to_have_value('100')
        expect(tid('org-position-pay-note')).to_contain_text('从下一次发薪起生效，已发的不改')
        for bad in ('49', '301', ''):
            pay.fill(bad)
            expect(pay).to_have_attribute('aria-invalid', 'true')
            tid('org-save').click()
            expect(tid('org-save-bar')).to_contain_text('没有保存')
        assert puts == [] and salaries()[0]['pos.staff'] == 100, puts
        pay.fill('120')
        expect(tid('org-position-pay-changed')).to_have_text('已改动，还没有保存：现在是 100%。')
        expect(tid('org-import')).to_be_disabled()
        for theme in ('light', 'dark'):
            page.emulate_media(color_scheme=theme)
            page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
            page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
            pay.scroll_into_view_if_needed()
            page.screenshot(path=str(out / f'org-position-pay-{theme}.png'))
            for what, (ratio, sample) in page.evaluate(CONTRAST).items():
                assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)
        saved(lambda: tid('org-save').click())
        expect(tid('org-position-pay-changed')).to_have_count(0)
        assert salaries() == ({**now, 'pos.staff': 120}, {**earned, **{name: 120 for name in six}}), salaries()
        print('PASS the position editor changes the multiplier, and sends none the kernel refuses', flush=True)

        # 11. Typed as it stands or not at all.
        puts.clear()
        for bad in ('10.5', '-60', '+60', '1 20', '１２０', '120%', '0120'):
            pay.fill(bad)
            expect(pay).to_have_value(bad)
            expect(pay).to_have_attribute('aria-invalid', 'true')
            expect(tid('org-position-editor')).to_contain_text('只用 0-9，不要小数点、正负号、空格或百分号')
            tid('org-save').click()
            expect(tid('org-save-bar')).to_contain_text('没有保存')
        assert puts == [] and salaries()[0]['pos.staff'] == 120, puts
        tid('org-discard').click()
        print('PASS a multiplier that is no whole number of digits is refused as it was typed', flush=True)

        # 12. Steps that are not saved in between: every comparison is with what is saved, whatever the draft went through.
        def pct_of(name):
            return next(p['payMultiplierPct'] for p in kernel('GET', '')['positions'] if p['id'] == name)

        def store_pct(name, pct):
            org = kernel('GET', '')
            fields = ('id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder')
            positions = [{k: p[k] for k in fields} for p in org['positions']]
            row = next(p for p in positions if p['id'] == name)
            was, row['payMultiplierPct'] = row['payMultiplierPct'], pct
            body = {'revision': org['revision'], 'enforced': False, 'rules': org['rules'], 'positions': positions,
                    'departments': [{k: d[k] for k in ('id', 'name', 'sortOrder')} for d in org['departments']],
                    'members': [{k: m[k] for k in ('agentId', 'positionId', 'departmentId', 'reportsTo', 'personalDuty', 'limits')} for m in org['members']]}
            if was != pct:
                body['payChanges'] = [{'positionId': name, 'from': was, 'to': pct}]
            kernel('PUT', '', body)

        director = tid('org-preset-pay-pos.director')

        def two_templates():
            tid('org-preset-small').click()
            tid('org-preset-yes').click()

        def delete_it():
            tid('org-position-pos.director').click()
            tid('org-position-remove').click()

        for step in (two_templates, delete_it):
            for ticked in (False, True):
                store_pct('pos.director', 150)
                open_org()
                expect(tid('org-position-pos.director')).to_have_count(1)
                step()
                expect(tid('org-position-pos.director')).to_have_count(0)
                tid('org-preset-standard').click()
                expect(director).to_contain_text('现在 150% · 模板里 100%')
                expect(director.locator('input')).not_to_be_checked()
                if ticked:
                    director.locator('input').check()
                tid('org-preset-yes').click()
                expect(tid('org-position-pos.director')).to_have_count(1)
                saved(lambda: tid('org-save').click())
                assert pct_of('pos.director') == (100 if ticked else 150), (step.__name__, ticked, pct_of('pos.director'))
        print('PASS two templates, or a template after deleting a position, change a saved multiplier only where ticked', flush=True)

        # 13. Saved elsewhere meanwhile.
        clash = tid('org-elsewhere-pay-pos.director')
        for ticked, name in ((False, '主任'), (True, '主管')):
            store_pct('pos.director', 100)
            open_org()
            tid('org-position-pos.director').click()
            tid('org-position-name').fill(name)
            store_pct('pos.director', 200)
            expect(clash).to_contain_text('现在 200% · 我的 100%')
            expect(clash.locator('input')).not_to_be_checked()
            expect(tid('org-save')).to_be_disabled()
            if ticked:
                clash.locator('input').check()
            for theme in ('light', 'dark') if not ticked else ():
                page.emulate_media(color_scheme=theme)
                page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
                page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
                clash.scroll_into_view_if_needed()
                page.screenshot(path=str(out / f'org-conflict-pay-{theme}.png'))
                for what, (ratio, sample) in page.evaluate(CONTRAST).items():
                    assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)
            tid('org-keep-mine').click()
            expect(tid('org-elsewhere')).to_have_count(0)
            saved(lambda: tid('org-save').click())
            assert pct_of('pos.director') == (100 if ticked else 200), (ticked, pct_of('pos.director'))
            now = next(p for p in kernel('GET', '')['positions'] if p['id'] == 'pos.director')
            assert now['name'] == name, 'the rest of the edits is stored'
        print('PASS a multiplier saved elsewhere meanwhile is a row of the conflict, and stays unless ticked', flush=True)

        # 14. Nothing is told to the kernel as agreed that was not ticked: the request itself, as the kernel gets it.
        def both_themes(name, at):
            for theme in ('light', 'dark'):
                page.emulate_media(color_scheme=theme)
                page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
                page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
                at.scroll_into_view_if_needed()
                page.screenshot(path=str(out / f'{name}-{theme}.png'))
                for what, (ratio, sample) in page.evaluate(CONTRAST).items():
                    assert ratio >= (3 if what.startswith('icon') else 4.5), (theme, what, ratio, sample)

        sent = []

        def on_the_way(change):
            def handle(route):
                body = json.loads(route.request.post_data)
                sent.append(body.get('payChanges'))
                route.continue_(post_data=json.dumps(change(body)))
            page.route('**/api/org', lambda r: handle(r) if r.request.method == 'PUT' else r.fallback())

        def saved_meanwhile(body):
            store_pct('pos.director', 200)
            return body

        store_pct('pos.director', 150)
        open_org()
        tid('org-preset-small').click()
        tid('org-preset-yes').click()
        tid('org-preset-standard').click()
        expect(director.locator('input')).not_to_be_checked()
        tid('org-preset-yes').click()
        on_the_way(saved_meanwhile)
        with page.expect_response(lambda r: r.url.endswith('/api/org') and r.request.method == 'PUT') as answer:
            tid('org-save').click()
        assert answer.value.status == 409 and answer.value.json()['code'] == 'REVISION_CONFLICT', answer.value.text()
        assert sent == [None], sent
        expect(clash).to_contain_text('现在 200% · 我的 150%')
        expect(clash.locator('input')).not_to_be_checked()
        page.unroute('**/api/org')
        assert pct_of('pos.director') == 200
        # Why saving is off is said beside it.
        expect(tid('org-save')).to_be_disabled()
        expect(tid('org-save')).to_have_accessible_description(re.compile('有冲突没处理，现在不能保存：先在页面上方逐行选好工资系数'))
        both_themes('org-save-off', tid('org-save'))
        tid('org-keep-mine').click()
        expect(tid('org-save')).to_be_enabled()

        # Should the page ever send another number without a yes, the kernel refuses and the page says which.
        def another_number(body):
            next(p for p in body['positions'] if p['id'] == 'pos.director')['payMultiplierPct'] = 80
            return body

        on_the_way(another_number)
        with page.expect_response(lambda r: r.url.endswith('/api/org') and r.request.method == 'PUT') as answer:
            tid('org-save').click()
        assert answer.value.status == 409 and answer.value.json()['code'] == 'ORG_PAY_NOT_CONFIRMED', answer.value.text()
        assert sent == [None, None], sent
        expect(tid('org-save-bar')).to_contain_text('现在是 200%，会变成 80%')
        assert pct_of('pos.director') == 200
        page.unroute('**/api/org')
        tid('org-discard').click()
        print('PASS a save names only what was ticked: refused, it is a conflict to choose in and nothing is stored', flush=True)

        # 15. Members moved by hand: from what to what, said and not asked.
        store_pct('pos.director', 150)
        open_org()
        member = 'codex'
        tid(f'org-member-{member}').select_option('pos.director')
        saved(lambda: tid('org-save').click())
        tid('org-position-pos.director').click()
        tid('org-position-remove').click()
        expect(tid(f'org-position-remove-pay-{member}')).to_contain_text('工资系数从 150% 变成 100%')
        both_themes('org-remove-pay', tid(f'org-position-remove-pay-{member}'))
        tid('org-position-remove-yes').click()
        tid('org-position-add').click()
        tid('org-position-name').fill('总监2')
        tid(f'org-member-{member}').select_option(label='总监2')
        expect(tid(f'org-member-{member}')).to_have_accessible_description('保存后工资系数从 150% 变成 100%')
        both_themes('org-member-pay', tid(f'org-member-{member}'))
        saved(lambda: tid('org-save').click())
        expect(tid(f'org-member-pay-{member}')).to_have_count(0)
        print('PASS a member moved to another multiplier by hand is told from what to what', flush=True)

        # 16. What the page says of an import.
        now = kernel('GET', '/export')
        twice = json.loads(json.dumps(now))
        first, second, third = twice['positions'][:3]
        second['name'], third['rank'] = first['name'], 0
        choose(twice)
        problem = tid('org-transfer-problem')
        expect(problem.locator('li')).to_have_text([
            '第 3 个职位的“职级”：应在 1 到 9 之间。', f'第 2 个职位「{first["name"]}」和第 1 个职位重名了。'])
        expect(problem).to_contain_text('没有改动任何内容')
        both_themes('org-import-faults', problem)
        # codex stays on a position whose name another one has in the file.
        held = next(m for m in now['members'] if m['agentId'] == member)['positionId']
        name = next(p for p in now['positions'] if p['id'] == held)['name']
        for p in now['positions']:
            if p['id'] == held:
                p['payMultiplierPct'] = 150
        kernel('POST', '/import', {'revision': kernel('GET', '')['revision'], 'file': json.dumps(now),
                                   'acceptPay': [{'subject': 'position', 'id': held}]})
        moved = json.loads(json.dumps(now))
        moved['positions'] = [p for p in moved['positions'] if p['id'] != held]
        other = next(p for p in moved['positions'] if p['payMultiplierPct'] == 100)
        other['name'] = name
        for m in moved['members']:
            if m['positionId'] == held:
                m['positionId'] = other['id']
        open_org()
        revision = kernel('GET', '')['revision']
        choose_by_button(moved)
        expect(group).to_be_visible()
        say_yes()
        confirm.click()
        expect(tid('org-import-problem')).to_contain_text(f'成员 Codex CLI 的工资系数没勾，要留在现在的职位「{name}」上，但文件里另有一个职位也叫「{name}」，重名了')
        both_themes('org-import-refused', tid('org-import-problem'))
        assert kernel('GET', '')['revision'] == revision
        for m in now['members']:
            if m['positionId'] == held:
                box(m['agentId']).check()
        confirm.click()
        expect(dialog).to_have_count(0)
        expect(tid('org-save-bar')).to_contain_text('已导入。')
        # The file takes a position away, and who has it is not ticked: position and member stay as they are.
        same = kernel('GET', '/export')
        held = next(m for m in same['members'] if m['agentId'] == member)['positionId']
        next(p for p in same['positions'] if p['id'] == held)['payMultiplierPct'] = 150
        kernel('POST', '/import', {'revision': kernel('GET', '')['revision'], 'file': json.dumps(same),
                                   'acceptPay': [{'subject': 'position', 'id': held}]})
        same['positions'] = [p for p in same['positions'] if p['id'] != held]
        for m in same['members']:
            if m['positionId'] == held:
                m['positionId'] = None
        open_org()
        revision = kernel('GET', '')['revision']
        choose_by_button(same)
        expect(group).to_be_visible()
        say_yes()
        confirm.click()
        expect(dialog).to_have_count(0)
        expect(tid('org-save-bar')).to_contain_text('没有变化')
        expect(tid('org-save-bar')).not_to_contain_text('已导入')
        assert kernel('GET', '')['revision'] == revision
        both_themes('org-import-nothing', tid('org-save-bar'))
        print('PASS an import says every fault by name, and that nothing changed when nothing did', flush=True)

        # 17. New serious findings while the limits hold.
        now = kernel('GET', '')
        assert now['enforced'] is False
        res = page.request.fetch(url + 'api/org', method='PUT', headers=auth, data=json.dumps({
            **{k: now[k] for k in ('revision', 'rules')}, 'enforced': True, 'departments': [], 'members': [],
            'acknowledge': [{'code': d['code'], 'digest': d['digest']} for d in now['diagnostics'] if d['severity'] == 'error'],
            'positions': [{k: p[k] for k in ('id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder')} for p in now['positions']]}))
        assert (res.status, res.json()['code']) == (409, 'ORG_NOT_READY'), res.text()
        open_org()
        expect(tid('org-enforcement')).to_contain_text('职位限制：未生效')
        expect(tid('org-enforcement')).to_contain_text('这一版还不能让职位限制生效')
        expect(tid('org-enforce-toggle')).to_be_disabled()
        page.screenshot(path=str(out / 'org-not-in-effect.png'))

        held = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
        held.set_default_timeout(12000)
        held.on('pageerror', lambda e: errors.append(str(e)))
        held.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
        # The stand-in answers inside the page, so what it is asked is read where the page writes it.
        held.add_init_script("""window.__AO_ORG_FIXTURE__ = 'demo'; window.__puts = [];
          const text = JSON.stringify;
          JSON.stringify = (value, ...more) => { if (value && value.revision !== undefined && value.positions && 'enforced' in value && value.revision > 0) window.__puts.push(value.acknowledge ?? null); return text(value, ...more); };""")
        held.goto(url, wait_until='domcontentloaded'); connect(held, tmp)
        held.locator('[data-kernel-status=connected]').wait_for()
        held.keyboard.press('Control+,')
        at = held.get_by_test_id
        at('settings-tab-org').click()

        def sent():
            return held.evaluate('window.__puts.length')

        def edge(name):
            return at(name).evaluate('e => getComputedStyle(e).borderTopStyle')

        def shots(name):
            for scheme in ('light', 'dark'):
                held.emulate_media(color_scheme=scheme)
                expect(held.locator('html')).to_have_css('color-scheme', scheme)
                held.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")  # the colours fade over
                held.screenshot(path=str(out / f'{name}-{scheme}.png'))
                held.evaluate("document.documentElement.style.filter = 'grayscale(1)'")
                held.screenshot(path=str(out / f'{name}-{scheme}-grey.png'))
                held.evaluate("document.documentElement.style.filter = ''")
            held.emulate_media(color_scheme='light')
            expect(held.locator('html')).to_have_css('color-scheme', 'light')

        def press_confirm(target_page, button):
            """Presses an agreesTo confirm button as a user would: after SEEN, with real pointer movement onto the button."""
            target_page.mouse.move(3, 3)
            target_page.wait_for_timeout(650)
            button.hover()
            button.click()

        ask, yes, back = at('org-enforce-dialog'), at('org-enforce-confirm'), at('org-enforce-cancel')
        at('org-enforce-toggle').click()
        expect(ask).to_contain_text('正在做的任务从下一步起也受限制')
        expect(at('org-enforce-unplaced')).to_contain_text('没有职位的成员不受职位权限限制')
        expect(back).to_be_focused()
        shots('org-switch-on')
        for box in held.locator('[data-testid^=org-ack-]').all():
            box.check()
        press_confirm(held, yes)
        expect(at('org-enforcement')).to_contain_text('职位限制：已生效')
        expect(ask).to_have_count(0)
        for member in ('claude', 'codex', 'gemini'):
            at(f'org-member-{member}').select_option('pos.staff')
        expect(at('org-enforce-toggle')).to_be_disabled()
        assert (edge('org-enforce-toggle'), edge('org-discard'), edge('org-save')) == ('dashed', 'solid', 'solid')
        at('org-enforcement').scroll_into_view_if_needed()
        shots('org-buttons')
        codes = ('NO_SUPERVISOR_ELIGIBLE', 'NO_REVIEWER_PATH')
        at('org-save').focus()
        first = sent()
        held.keyboard.down('Enter')
        expect(ask).to_contain_text('现在还没有保存')
        held.keyboard.down('Enter')  # held: a repeat
        held.keyboard.down('Enter')
        expect(back).to_be_focused()
        held.keyboard.up('Enter')
        expect(yes).to_be_disabled()
        assert (edge('org-enforce-confirm'), edge('org-enforce-cancel')) == ('dashed', 'solid')
        shots('org-save-findings')
        at('org-ack-' + codes[0]).check()
        expect(yes).to_be_disabled()
        at('org-ack-' + codes[1]).check()
        expect(yes).to_be_enabled()
        assert edge('org-enforce-confirm') == 'solid'
        held.keyboard.press('Enter')  # on a tick
        expect(ask).to_have_count(1)
        shots('org-save-ticked')
        back.focus()
        held.keyboard.press('Enter')
        expect(ask).to_have_count(0)
        expect(at('org-save')).to_be_focused()
        expect(at('org-save-bar')).to_contain_text('没有保存')
        expect(at('org-member-claude')).to_have_value('pos.staff')
        shots('org-save-gone-back')
        at('org-save').click()
        expect(ask).to_have_count(1)
        expect(yes).to_be_disabled()
        for code in codes:
            expect(at('org-ack-' + code)).not_to_be_checked()
            at('org-ack-' + code).check()
        # Asked again while the last question is still fading out: the same panel comes back, with nothing ticked.
        same = held.evaluate('''async () => {
          const at = id => document.querySelector(`[data-testid=${id}]`), panel = at('org-enforce-dialog');
          at('org-enforce-cancel').click();
          await new Promise(requestAnimationFrame);
          at('org-save').click();
          while (panel.isConnected && panel.inert) await new Promise(requestAnimationFrame);
          return panel.isConnected;
        }''')
        assert same, 'the last question was gone already: this did not test the moment it fades out'
        expect(yes).to_be_disabled()
        for code in codes:
            expect(at('org-ack-' + code)).not_to_be_checked()
            at('org-ack-' + code).check()
        assert not any(held.evaluate('window.__puts')[first:]), 'something was accepted before the yes'
        held.wait_for_timeout(650)
        for _ in range(10):
            if yes.evaluate('e => e === document.activeElement'):
                break
            held.keyboard.press('Tab')
        expect(yes).to_be_focused()
        held.keyboard.press('Enter')
        expect(ask).to_have_count(0)
        expect(at('org-save-bar')).to_contain_text('已保存')
        sent_acks = [ack for ack in held.evaluate('window.__puts')[first:] if ack]
        assert len(sent_acks) == 1 and [item['code'] for item in sent_acks[0]] == list(codes) and all(item.get('digest') for item in sent_acks[0]), sent_acks
        expect(at('org-enforcement')).to_contain_text('职位限制：已生效')
        at('org-position-pos.staff').click()
        at('org-position-remove').click()
        expect(at('org-position-remove-confirm')).to_contain_text('也就不受职位权限限制。单独给他们设的上限和全公司规则照样有效')
        at('org-position-remove-confirm').scroll_into_view_if_needed()
        shots('org-remove-held')
        at('org-position-remove-confirm').get_by_text('不删了').click()
        at('org-enforce-toggle').click()
        expect(ask).to_contain_text('正在做的任务也立刻不受限制')
        expect(back).to_be_focused()
        shots('org-switch-off')
        held.close()
        print('PASS new findings while the limits hold are ticked one by one, no key says yes, and what is off has a dashed edge', flush=True)

        # 18. A position that is gone.
        def shots_of(name, at):
            for scheme in ('light', 'dark'):
                page.emulate_media(color_scheme=scheme)
                expect(page.locator('html')).to_have_css('color-scheme', scheme)
                page.wait_for_function("() => document.getAnimations().every((a) => a.playState !== 'running')")
                at.scroll_into_view_if_needed()
                page.screenshot(path=str(out / f'{name}-{scheme}.png'))
                page.evaluate("document.documentElement.style.filter = 'grayscale(1)'")
                page.screenshot(path=str(out / f'{name}-{scheme}-grey.png'))
                page.evaluate("document.documentElement.style.filter = ''")
            page.emulate_media(color_scheme='light')

        db = sqlite3.connect(next(Path(tmp).rglob('history.db')), timeout=10)
        with db:
            db.execute("INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES ('codex', 'pos.gone', '{}', 1, 1)"
                       " ON CONFLICT (agent_id) DO UPDATE SET position_id = 'pos.gone'")
            db.execute('UPDATE org_settings SET enforced = 1')
        db.close()

        def as_stored(route):
            # This build enforces nothing and says so; the page is asked about one that would.
            if route.request.method != 'GET':
                return route.fallback()
            answer = route.fetch()
            db = sqlite3.connect(next(Path(tmp).rglob('history.db')), timeout=10)
            on = db.execute('SELECT enforced FROM org_settings').fetchone()[0] == 1
            db.close()
            route.fulfill(response=answer, json={**answer.json(), 'enforced': on})
        page.route('**/api/org', as_stored)
        open_org()
        held, note = tid('org-member-codex'), tid('org-member-lost-codex')
        expect(held).to_have_value('pos.gone')
        expect(held.locator('option:checked')).to_have_text('原来的职位（已找不到）')
        expect(note).to_contain_text('原来的职位已经找不到了')
        expect(note.locator('svg')).to_have_count(1)
        expect(page.get_by_text('找不到职位的是：Codex', exact=False)).to_have_count(1)
        both_themes('org-position-lost', note)
        for width, height in ((1280, 900), (390, 844)):
            page.set_viewport_size({'width': width, 'height': height})
            note.scroll_into_view_if_needed()
            box = note.bounding_box()
            assert box['x'] >= 0 and box['x'] + box['width'] <= width, (width, box)
            page.screenshot(path=str(out / f'org-position-lost-{width}.png'))
        page.set_viewport_size({'width': 1440, 'height': 900})
        card = tid('org-chart-codex')
        expect(card).to_contain_text('职位已找不到')
        expect(card.locator('svg.lucide-triangle-alert')).to_have_count(1)
        expect(card).not_to_contain_text('没有职位')
        shots_of('org-refused-chart', card)
        before = kernel('GET', '')
        # Refused by the kernel itself: somebody else is writing its database. What the page says then is what is stored.
        writing = sqlite3.connect(next(Path(tmp).rglob('history.db')), timeout=10, isolation_level=None)
        writing.execute('BEGIN IMMEDIATE')
        tid('org-enforce-toggle').click()
        with page.expect_response(lambda r: r.url.endswith('/api/org/switch-off'), timeout=30000) as refused:
            press_confirm(page, tid('org-enforce-confirm'))
        assert (refused.value.status, refused.value.json()['code']) == (409, 'ORG_NOT_READ'), refused.value.text()
        why = tid('org-enforce-problem')
        expect(why).to_contain_text('没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：组织架构的数据这一刻没有读到')
        expect(tid('org-enforcement')).to_have_attribute('data-enforced', 'true')
        expect(page.get_by_text('职位限制已经关掉')).to_have_count(0)
        shots_of('org-refused-dialog', why)
        tid('org-enforce-cancel').click()
        expect(tid('org-switch-problem')).to_contain_text('没有关掉')
        shots_of('org-refused-page', tid('org-switch-problem'))
        writing.execute('ROLLBACK')
        writing.close()
        assert kernel('GET', '')['revision'] == before['revision']
        print('PASS switching off that the kernel refuses is said to have failed, with why and what holds now', flush=True)
        tid('org-enforce-toggle').click()
        press_confirm(page, tid('org-enforce-confirm'))
        expect(tid('org-switch-problem')).to_have_count(0)
        expect(tid('org-enforcement')).to_have_attribute('data-enforced', 'false')
        after = kernel('GET', '')
        assert (after['revision'], after['members']) == (before['revision'] + 1, before['members']), after
        page.unroute('**/api/org')
        held.select_option('')
        expect(note).to_have_count(0)
        print('PASS a position that is gone is said so, by name, and its limits can be switched off', flush=True)

        # 19. The answer is lost.
        tid('org-save').click()
        expect(tid('org-save-bar')).to_have_text('已保存。')
        rule, bar, doubt = tid('org-rule-reviewerOutranks'), tid('org-save-bar'), tid('org-doubt')
        lose = {'arrives': True, 'reads': True}
        unanswered = []

        def lost(route):
            if route.request.method == 'GET':
                return route.fallback() if lose['reads'] else route.abort('connectionreset')
            unanswered.append(route.request.method)
            if lose['arrives']:
                assert route.fetch().ok
            route.abort('connectionreset')
        page.route('**/api/org', lost)

        def outranks():
            return kernel('GET', '')['rules']['reviewerOutranks']
        first = outranks()
        rule.click()
        tid('org-save').click()
        expect(bar).to_have_text('已保存。刚才没有收到答复，重新读过，确实存上了。')
        assert (outranks(), len(unanswered)) == (not first, 1), (first, outranks(), unanswered)
        shots_of('org-unanswered-saved', bar)
        lose['arrives'] = False
        rule.click()
        tid('org-save').click()
        expect(doubt).to_contain_text('没有保存：刚刚重新读过，存着的还是原来的。')
        assert (outranks(), len(unanswered)) == (not first, 2), (first, outranks(), unanswered)
        shots_of('org-unanswered-not', doubt)
        lose['reads'] = False
        tid('org-save').click()
        expect(doubt).to_contain_text('不知道有没有存上：没有收到答复，重新读也没有读到。')
        expect(tid('org-save')).to_be_disabled()
        shots_of('org-unanswered-unknown', doubt)
        lose['reads'] = True
        tid('org-doubt-read').click()
        expect(doubt).to_contain_text('没有保存：刚刚重新读过，存着的还是原来的。')
        assert (outranks(), len(unanswered)) == (not first, 3), (first, outranks(), unanswered)
        # It is stored and nothing can be read, but the kernel told every page of it.
        lose.update(arrives=True, reads=False)
        tid('org-save').click()
        expect(bar).to_contain_text('已保存。')
        assert (outranks(), len(unanswered)) == (first, 4), (first, outranks(), unanswered)
        page.unroute('**/api/org')
        print('PASS a save whose answer is lost is told by what is read afterwards, and never sent twice', flush=True)

        # 20. It was stored, its answer is lost, and another window changed something else before the page read again.
        def beside(route):
            if route.request.method == 'GET':
                return route.fallback()
            assert route.fetch().ok
            other = kernel('GET', '')
            row = lambda what, keys: {key: what[key] for key in keys}
            kernel('PUT', '', {
                'revision': other['revision'], 'enforced': False, 'rules': {**other['rules'], 'subtreeDispatch': not other['rules']['subtreeDispatch']},
                'positions': [row(p, ('id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder')) for p in other['positions']],
                'departments': [row(d, ('id', 'name', 'sortOrder')) for d in other['departments']],
                'members': [row(m, ('agentId', 'positionId', 'departmentId', 'reportsTo', 'personalDuty', 'limits')) for m in other['members']],
            })
            route.abort('connectionreset')
        page.route('**/api/org', beside)
        rule.click()
        tid('org-save').click()
        expect(doubt).to_contain_text('你这次的改动在里面，别的地方又被别处改了')
        expect(doubt).to_contain_text('这次存上的不会丢')
        shots_of('org-unanswered-beside', doubt)
        page.unroute('**/api/org')
        mine = outranks()
        tid('org-take-latest').click()
        assert outranks() == mine
        expect(rule).to_be_checked(checked=mine)
        print('PASS a save that is stored beside a change from elsewhere is told as stored', flush=True)

        # 21. The switch reads on and takes no writing, and members whose ids differ in case.
        def by_hand(sql):
            db = sqlite3.connect(next(Path(tmp).rglob('history.db')), timeout=10)
            db.executescript(sql)
            db.close()
        by_hand("""
            DELETE FROM org_members;
            INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES
              ('codex', 'pos.gone', '{}', 1, 1), ('CLAUDE', 'pos.staff', '{}', 1, 1), ('claude', NULL, '{}', 1, 1);
            UPDATE org_positions SET pay_multiplier_pct = 300 WHERE id = 'pos.staff';
            INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p-org', 'P', 'openai-compatible', 'http://127.0.0.1:9', '', 1);
            INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('Codex', 'mine', '我的成员', 'p-org', 'm', 1);
            UPDATE org_settings SET enforced = 1;
            CREATE TRIGGER stuck BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(ABORT, 'x'); END;
        """)
        page.route('**/api/org', as_stored)
        open_org()
        findings = tid('org-diagnostics')
        expect(findings).to_contain_text('请改“Codex”：把这位成员删掉，再重新添加一次，就会有新的编号')
        expect(findings).to_contain_text('“codex”是 Codex CLI，“Codex”是 我的成员。')
        expect(findings).to_contain_text('认的是“CLAUDE”那一行（职位“员工”）')
        expect(findings).to_contain_text('以前按 100% 发，从这一版起按 300% 发')
        both_themes('org-old-rows', findings)
        tid('org-enforce-toggle').click()
        with page.expect_response(lambda r: r.url.endswith('/api/org/switch-off'), timeout=30000) as refused:
            press_confirm(page, tid('org-enforce-confirm'))
        assert (refused.value.status, refused.value.json()['code']) == (409, 'ORG_SWITCH_DAMAGED'), refused.value.text()
        expect(tid('org-enforce-dialog')).to_have_count(0)
        stuck = tid('org-switch-problem')
        expect(stuck).to_contain_text('没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：存总开关的那张表坏了，写不进去')
        expect(tid('org-enforcement')).to_have_attribute('data-enforced', 'true')
        shots_of('org-switch-stuck', stuck)
        tid('org-switch-repair').click()
        expect(tid('org-enforce-cancel')).to_be_focused()
        expect(tid('org-enforce-dialog')).to_contain_text('还是写不进，才把那张表改个名字留着')
        shots_of('org-switch-repair', tid('org-enforce-dialog'))
        press_confirm(page, tid('org-enforce-confirm'))
        expect(stuck).to_have_count(0)
        expect(tid('org-enforcement')).to_have_attribute('data-enforced', 'false')
        expect(tid('org-save-bar')).to_contain_text('职位限制已经关掉。')
        db = sqlite3.connect(next(Path(tmp).rglob('history.db')), timeout=10)
        kept = db.execute("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'org_settings_damaged_%'").fetchone()[0]
        assert (kept, db.execute('SELECT enforced FROM org_settings').fetchone()[0]) == (1, 0)
        db.close()
        page.unroute('**/api/org')
        # What went off stays told: over a reload, on a narrow window, and until it is seen.
        told = tid('org-switched-off')
        expect(told).to_contain_text('全公司的两条规则没有因此改变')
        by_hand("DROP TRIGGER IF EXISTS stuck; UPDATE org_settings SET enforced = 1; DELETE FROM org_settings")
        assert page.request.fetch(url + 'api/org/switch-off', method='POST', headers=auth).status == 204
        open_org()
        expect(told).to_contain_text('职位限制现在是关着的')
        expect(told).to_contain_text('当时读不出来，已经记成关着；原来是开是关，不知道')
        expect(told.locator('svg.lucide-triangle-alert')).to_have_count(1)
        expect(tid('org-switched-off-seen')).not_to_be_focused()
        shots_of('org-switched-off', told)
        page.set_viewport_size({'width': 390, 'height': 844})
        box = told.bounding_box()
        assert box['x'] >= 0 and box['x'] + box['width'] <= 390, box
        page.set_viewport_size({'width': 1440, 'height': 900})
        # Seen, it is one line that opens it again, by keyboard too, and it is still there after a reload.
        again = tid('org-switched-off-again')
        tid('org-switched-off-seen').focus()
        page.keyboard.press('Enter')
        expect(told).to_have_count(0)
        expect(again).to_be_focused()
        open_org()
        expect(told).to_have_count(0)
        expect(again).to_contain_text('有 2 条全公司规则没读出来，要重新核对')
        expect(again.locator('svg')).to_have_count(2)
        shots_of('org-switched-off-again', again)
        again.click()
        expect(told).to_contain_text('当时读不出来，已经记成关着')
        tid('org-switched-off-seen').click()
        print('PASS a switch that takes no writing is told as still on, and goes off once its repair is confirmed', flush=True)

        # 22. Something else the page needs is broken in the file, a page of it each time: the page says what and why, and how
        # the limits are; they go off by a button and a yes, and then it says that they are off. Open meanwhile, and loaded anew.
        history = next(Path(tmp).rglob('history.db'))
        # Nobody's position is gone any more, and no two ids are alike: the page switches the limits by its save.
        by_hand("DELETE FROM org_members; UPDATE custom_agents SET id = 'mine', system_prompt = '" + 'Q' * 40000 + "' WHERE id = 'Codex'")

        def is_on():
            db = sqlite3.connect(history, timeout=10)
            on = db.execute('SELECT enforced FROM org_settings').fetchone()[0] == 1
            db.close()
            return on

        def broken(what):
            by_hand('PRAGMA wal_checkpoint(TRUNCATE)')
            db = sqlite3.connect(history, timeout=10)
            size = db.execute('PRAGMA page_size').fetchone()[0]
            root_page = None if what == 'prompt' else db.execute('SELECT rootpage FROM sqlite_master WHERE name = ?', (what,)).fetchone()[0]
            db.close()
            whole = {}
            with open(history, 'r+b') as file:
                data = file.read()
                for at in range(0, len(data), size):
                    if at == (root_page - 1) * size if root_page else data[at + 4:at + 64] == b'Q' * 60:
                        whole[at] = data[at:at + size]
                        file.seek(at)
                        file.write(b'\xff' * (4 if what == 'prompt' else size))
            assert whole, what
            # Another connection writes, so the kernel reads the file anew.
            by_hand('UPDATE org_settings SET enforced = 1')
            return whole

        def mended(whole):
            by_hand('PRAGMA wal_checkpoint(TRUNCATE)')
            with open(history, 'r+b') as file:
                for at, data in whole.items():
                    file.seek(at)
                    file.write(data)
            by_hand('UPDATE org_settings SET revision = revision + 1')

        def as_it_would(route):
            # This build enforces nothing: what the kernel says of what cannot be read is its own, `limits` is that of one that would.
            if route.request.method == 'PUT':
                return route.fulfill(status=409, json={'error': '限制没有关掉，仍在生效：自建成员的资料读不出来。', 'code': 'ORG_SWITCH_NOT_REACHED'})
            answer = route.fetch()
            body = answer.json()
            route.fulfill(response=answer, json={**body, 'enforced': is_on()} if answer.ok else {**body, 'limits': 'on' if is_on() else 'off'})

        def look_again():
            page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
            page.wait_for_timeout(1500)
            page.keyboard.press('Control+,')
            tid('settings-tab-org').click()

        unread, limits, posts = tid('org-unreadable'), tid('org-unreadable-limits'), []
        page.on('request', lambda r: posts.append(r.url.split('/api/')[1]) if '/api/org' in r.url and r.method != 'GET' else None)
        page.route('**/api/org', as_it_would)
        for what, name, opened in (('prompt', '自建成员的资料', True), ('prompt', '自建成员的资料', False), ('custom_agents', '自建成员的名单', False),
                                   ('providers', '接入商的设置', False), ('sessions', '对话列表', False)):
            by_hand('UPDATE org_settings SET enforced = 1')
            if opened:
                open_org()
            whole = broken(what)
            posts.clear()
            if opened:
                tid('org-enforce-toggle').click()
                press_confirm(page, tid('org-enforce-confirm'))
                expect(stuck).to_contain_text('没有关掉：刚刚重新读过，职位限制现在仍然开着')
            else:
                look_again()
            expect(unread).to_contain_text(name)
            expect(unread).to_contain_text('错误码 SQLITE_CORRUPT')
            expect(limits).to_contain_text('限制正开着，仍在生效')
            way = tid('org-switch-repair' if opened else 'org-unreadable-off')
            expect(way).to_have_text('单独关掉限制…')
            if not opened:
                shots_of(f'org-needs-{what}', unread)
            way.click()
            expect(tid('org-enforce-cancel')).to_be_focused()
            page.keyboard.press('Enter')
            expect(tid('org-enforce-dialog')).to_have_count(0)
            assert is_on() and posts == (['org'] if opened else []), (what, posts)
            way.click()
            press_confirm(page, tid('org-enforce-confirm'))
            expect(limits).to_contain_text('限制没有生效')
            expect(told).to_contain_text('职位限制现在是关着的')
            expect(stuck).to_have_count(0)
            assert not is_on() and posts[-1] == 'org/switch-off?repair=true', (what, posts)
            if opened:
                shots_of('org-needs-off', told)
            look_again()
            expect(limits).to_contain_text('限制没有生效')
            expect(told).to_have_count(1)
            mended(whole)
        page.unroute('**/api/org')
        open_org()
        print('PASS with a broken page of a member, a connection or a session the page says what, why and how the limits are, and they go off', flush=True)

        assert not errors, errors
    except Exception:
        page.screenshot(path=str(out / 'failed.png'))
        for i, other in enumerate(p for c in browser.contexts for p in c.pages if p is not page):
            other.screenshot(path=str(out / f'failed-{i}.png'))
        raise
    finally:
        page.close()
        browser.close()
        stop_fixture(proc, tmp)
