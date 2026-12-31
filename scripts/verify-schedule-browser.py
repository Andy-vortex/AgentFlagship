"""Real Chrome, production UI, isolated kernel with scripted CLIs; no model calls. Usage: python3 scripts/verify-schedule-browser.py OUT

The scheduled tasks of a conversation (block O4f), against the kernel's own checks:
  1. The form: the user's yes to the cost is not given beforehand; a sentence that would approve a plan is refused by the
     kernel and the form says so; a good one is saved as written.
  2. While a plan waits no run is promised. 「立即运行」 then: skipped, the reason and what to do stand there, the plan still waits.
  3. A run that is sent: the sentence is marked 「定时发起」, never 「你」; its plan waits for the user like any other, with
     the same mark; the page sent no approval by itself; the user's click carries the digest of what the card showed.
  4. Plan approval off: the panel says that nothing will be sent and the kernel sends nothing.
  5. The badge: a number for what went wrong while nobody looked; it outlives a reload and goes once it was looked at.
  6. 停用 and 删除 ask first, with the focus on the button that changes nothing; Enter changes nothing. The sentence that
     was sent keeps its mark after the task is gone.
  7. Nothing overlaps or runs out of the header and the panel, from a wide window to a narrow one.
  8. A supervisor that cannot be held to reading: the sentence waits on a card that says so, nothing is called, the focus is
     not on its button, and one click says yes to that very card.
"""
import json, os, re, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, press_agrees, slowed, still, stop_fixture
from playwright.sync_api import expect, sync_playwright

GOAL = '请分别拆分两个并行任务交付：一边实现预约接口 api.txt，另一边编写帮助文档 docs.txt'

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
    # TEAM starts with a plan that waits for the user, and with the CLIs that a plan needs.
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                             'scripts/delivery-fixture.mts', str(port), 'TEAM', STOP_ON_STDIN], cwd=root, env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    page = None
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        browser = slowed(api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking']))
        page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
        page.set_default_timeout(20000)  # hang guard only
        errors, approvals = [], []
        page.on('pageerror', lambda e: errors.append(str(e)))

        def intercept(r):
            if not r.request.url.startswith(url):
                return r.abort()
            if r.request.url.endswith('/plan/approve'):
                # What the page would send; the members are not let loose here.
                approvals.append(r.request.post_data_json)
                return r.fulfill(json={'ok': True})
            r.continue_()
        page.route('**/*', intercept)
        auth = {'Authorization': 'Bearer ' + (Path(tmp) / 'fixture-session').read_text()}

        def kernel(method, path, body=None, status=200):
            res = page.request.fetch(url + path.lstrip('/'), method=method, headers=auth, max_redirects=0,
                                     **({'data': json.dumps(body)} if body is not None else {}))
            assert res.status == status, (method, path, res.status, res.text())
            return res.json()

        def start():
            page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
            page.locator('[data-kernel-status=connected]').wait_for()

        def detail():
            return kernel('GET', '/api/sessions/' + sid)['session']

        def pending():
            return [m for m in detail()['messages'] if (m.get('planPayload') or {}).get('status') == 'PENDING']

        def shot(name):
            still(page, '[data-testid=schedule-panel]', '[data-testid=schedule-confirm]')
            page.screenshot(path=str(out / f'{name}.png'))

        def start_guard_recorder(testid):
            page.evaluate('''id => {
              const key = '__afGuardRecorder';
              if (window[key]) window[key].cancel();
              const samples = [];
              let rafId = 0;
              let tailLeft = null;
              let done = null;
              const finish = () => {
                cancelAnimationFrame(rafId);
                delete window[key];
                if (done) done(samples);
              };
              const step = () => {
                const el = document.querySelector(`[data-testid="${id}"]`);
                if (el) {
                  samples.push({ ariaDisabled: el.getAttribute('aria-disabled'), offsetWidth: el.offsetWidth });
                }
                if (tailLeft !== null) {
                  tailLeft -= 1;
                  if (tailLeft <= 0) {
                    finish();
                    return;
                  }
                }
                rafId = requestAnimationFrame(step);
              };
              window[key] = {
                finishAfter(n) {
                  return new Promise(resolve => {
                    done = resolve;
                    tailLeft = n;
                  });
                },
                cancel() {
                  cancelAnimationFrame(rafId);
                  delete window[key];
                },
              };
              rafId = requestAnimationFrame(step);
            }''', testid)

        def assert_guard_stable(testid):
            btn = at(testid)
            expect(btn).not_to_have_attribute('aria-disabled', 'true')
            samples = page.evaluate('() => window.__afGuardRecorder.finishAfter(90)')
            first_ready = next((i for i, s in enumerate(samples) if s['ariaDisabled'] != 'true'), None)
            if first_ready is None:
                ctx = list(enumerate(samples[:6]))
            else:
                lo = max(0, first_ready - 3)
                hi = min(len(samples), first_ready + 4)
                ctx = list(enumerate(samples[lo:hi], start=lo))
            assert samples and samples[0]['ariaDisabled'] == 'true', (testid, 'no initial cooling frame', len(samples), ctx)
            assert first_ready is not None, (testid, 'never became ready', len(samples), ctx)
            ready_tail = samples[first_ready:]
            assert all(s['ariaDisabled'] != 'true' for s in ready_tail), (
                testid, 're-entered cooling', first_ready, ctx,
                [(i, s) for i, s in enumerate(samples) if i > first_ready and s['ariaDisabled'] == 'true'][:5],
            )
            assert len(ready_tail) >= 90, (testid, 'too few ready frames', len(ready_tail), ctx)
            widths = {s['offsetWidth'] for s in samples}
            assert len(widths) == 1 and next(iter(widths)) > 0, (testid, 'width changed', widths, 'around_flip=', ctx)

        start()
        sid = kernel('GET', '/api/bootstrap')['activeSession']['session']['id']
        at = page.get_by_test_id
        entry, panel, confirm = at('schedule-entry'), at('schedule-panel'), at('schedule-confirm')
        waiting = [m['id'] for m in pending()]
        assert len(waiting) == 1

        # 1. The form.
        expect(entry).to_have_accessible_name('定时任务')
        entry.click()
        expect(at('schedule-empty')).to_be_visible()
        expect(at('schedule-rules')).to_contain_text('没有“到点自动批准”')
        shot('1-empty')
        at('schedule-new').click()
        expect(panel.get_by_label('名字')).to_be_focused()
        expect(at('schedule-cost-ack')).not_to_be_checked()
        expect(at('schedule-missed-skip')).to_be_checked()
        panel.get_by_label('名字').fill('早会汇总')
        panel.get_by_label('到点发到对话里的话').fill('确认方案')
        at('schedule-form-save').click()
        expect(at('schedule-cost-ack')).to_be_focused()
        expect(at('schedule-problem')).to_contain_text('请先勾选')
        assert kernel('GET', f'/api/sessions/{sid}/schedules')['schedules'] == []
        at('schedule-cost-ack').check()
        at('schedule-form-save').click()
        expect(at('schedule-form-failed')).to_contain_text('等于替你确认方案')
        expect(panel.get_by_label('到点发到对话里的话')).to_be_focused()
        shot('1-refused')
        assert kernel('GET', f'/api/sessions/{sid}/schedules')['schedules'] == []
        assert [m['id'] for m in pending()] == waiting
        panel.get_by_label('到点发到对话里的话').fill(GOAL)
        at('schedule-kind-weekly').check()
        at('schedule-day-3').check()
        panel.get_by_label('几点几分').fill('08:30')
        at('schedule-form-save').click()
        expect(at('schedule-new')).to_be_focused()
        card = at('schedule-card')
        expect(card).to_contain_text('每周一、三 08:30')
        # A plan waits: no run is promised, and the panel says why.
        expect(at('schedule-standing')).to_have_text('到点会跳过')
        expect(at('schedule-next')).to_contain_text('照现在的情况会跳过')
        expect(at('schedule-plan-waits')).to_contain_text('有方案在等你确认')
        task = kernel('GET', f'/api/sessions/{sid}/schedules')['schedules'][0]
        assert (task['content'], task['spec'], task['enabled'], task['missedPolicy']) == (
            GOAL, {'kind': 'weekly', 'days': [1, 3], 'time': '08:30'}, True, 'skip') and task['costAckAt'], task
        # The next run as the page shows it is the kernel's, on this computer's clock.
        local = page.evaluate('t => { const d = new Date(t); return `${d.getHours()}`.padStart(2, "0") + ":" + `${d.getMinutes()}`.padStart(2, "0"); }', task['nextRunAt'])
        assert local == '08:30' and local in at('schedule-next').inner_text(), local
        print('PASS form: no yes beforehand, a sentence that approves is refused, a good one is saved', flush=True)

        # 2. Run now while a plan waits.
        at('schedule-run-now').click()
        expect(at('schedule-told')).to_contain_text('上次的方案还在等你确认，或有句没开始的话在等你，这次没有发送')
        expect(at('schedule-told')).to_contain_text('怎么办：到对话里确认、修改或取消那份方案')
        assert [m['id'] for m in pending()] == waiting
        assert not [m for m in detail()['messages'] if m.get('source')]
        shot('2-busy')
        print('PASS run now while a plan waits: skipped, and the page says why and what to do', flush=True)

        # 3. A run that is sent.
        page.keyboard.press('Escape')
        expect(panel).to_have_count(0)
        plan = pending()[0]['planPayload']['planId']
        threads = [t['id'] for t in detail()['threads']]
        kernel('POST', f'/api/sessions/{sid}/plan/cancel', {'planId': plan, 'messageId': waiting[0]})
        entry.click()
        expect(at('schedule-plan-waits')).to_have_count(0)
        expect(at('schedule-standing')).to_have_text('已启用')
        expect(at('schedule-next')).to_contain_text('到点后约')
        at('schedule-run-now').click()
        expect(at('schedule-told')).to_contain_text('已发送')
        shot('3-sent')
        page.keyboard.press('Escape')
        said = at('scheduled-message')
        expect(said).to_have_count(1)
        expect(said).to_contain_text(GOAL)
        expect(at('scheduled-chip')).to_have_text('定时发起 · 早会汇总')
        expect(said.locator('time')).to_have_attribute('title', page.evaluate(
            't => { const d = new Date(t), p = n => String(n).padStart(2, "0"); return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`; }',
            [m for m in detail()['messages'] if m.get('source')][0]['timestamp']))
        assert said.get_by_text('你', exact=True).count() == 0
        mark = page.locator('[data-pending-plan] [data-testid=plan-scheduled]')
        expect(mark).to_have_text('定时发起 · 早会汇总', timeout=120000)  # hang guard: the plan of the scripted supervisor
        yes = page.locator('[data-pending-plan]').get_by_role('button', name=re.compile('确认方案，立即派发'))
        expect(yes).to_be_enabled()
        now = pending()
        assert len(now) == 1 and [t['id'] for t in detail()['threads']] == threads and approvals == [], (approvals, now)
        # As a user gets there; the conversation stops following its end then.
        page.get_by_role('button', name='去看看').click()
        still(page, '[data-testid=plan-scheduled]')
        mark.scroll_into_view_if_needed()
        expect(mark).to_be_in_viewport()
        page.screenshot(path=str(out / '3-plan.png'))
        said.scroll_into_view_if_needed()
        expect(said).to_be_in_viewport()
        still(page, '[data-testid=scheduled-message]')
        page.screenshot(path=str(out / '3-message.png'))
        shown = kernel('GET', f"/api/sessions/{sid}/plan/{now[0]['planPayload']['planId']}/card?messageId={now[0]['id']}")['digest']
        with page.expect_response('**/plan/approve'):
            press_agrees(page, yes)
        assert len(approvals) == 1 and approvals[0]['shown'] == shown, (approvals, shown)
        print('PASS sent: marked with the task and the time, the plan waits, the yes is the user\'s and carries the digest', flush=True)

        # 4. Plan approval off.
        kernel('PATCH', '/api/sessions/' + sid, {'requirePlanApproval': False})
        entry.click()
        expect(at('schedule-approval-off')).to_contain_text('不会在这里发送')
        expect(at('schedule-standing')).to_have_text('到点会跳过')
        at('schedule-run-now').click()
        expect(at('schedule-told')).to_contain_text('关掉了方案确认')
        assert len([m for m in detail()['messages'] if m.get('source')]) == 1
        shot('4-approval-off')
        page.keyboard.press('Escape')
        print('PASS plan approval off: said beforehand, and nothing is sent', flush=True)

        # 5. The badge.
        expect(at('schedule-unread')).to_have_count(0)
        kernel('POST', f"/api/schedules/{task['id']}/run", {})
        expect(at('schedule-unread')).to_have_text('1')
        start()
        expect(at('schedule-unread')).to_have_text('1')
        expect(entry).to_have_accessible_name('定时任务，有 1 条没看过的跳过或失败')
        at('conversation-header').screenshot(path=str(out / '5-badge.png'))
        entry.click()
        expect(at('schedule-runs')).to_contain_text('共 2 次')
        expect(at('schedule-unread')).to_have_count(0)
        shot('5-history')
        start()
        expect(entry).to_be_visible()
        entry.click()
        expect(at('schedule-card')).to_have_count(1)
        expect(at('schedule-runs')).to_have_count(0)
        expect(at('schedule-unread')).to_have_count(0)
        kernel('PATCH', '/api/sessions/' + sid, {'requirePlanApproval': True})
        expect(at('schedule-approval-off')).to_have_count(0)
        print('PASS badge: a number that outlives a reload and goes once it was looked at', flush=True)

        # 6. Questions.
        for opener, name in (('schedule-disable', 'disable'), ('schedule-delete', 'delete')):
            at(opener).focus()
            page.keyboard.press('Enter')
            expect(at('schedule-confirm-no')).to_be_focused()
            shot('6-' + name)
            page.keyboard.press('Enter')
            expect(confirm).to_have_count(0)
            assert kernel('GET', '/api/schedules/' + task['id'])['schedule']['enabled'] is (name == 'disable')
            expect(at(opener)).to_be_focused()
            start_guard_recorder('schedule-confirm-yes')
            at(opener).click()
            assert_guard_stable('schedule-confirm-yes')
            at('schedule-confirm-yes').click()
            expect(confirm).to_have_count(0)
            if name == 'disable':
                expect(at('schedule-standing')).to_have_text('已停用')
                assert kernel('GET', '/api/schedules/' + task['id'])['schedule']['nextRunAt'] is None
                shot('6-disabled')
        expect(at('schedule-empty')).to_be_visible()
        kernel('GET', '/api/schedules/' + task['id'], status=404)
        start()
        expect(at('scheduled-chip')).to_have_text('定时发起 · 早会汇总')
        print('PASS questions: Enter changes nothing, the yes does; the mark outlives the task', flush=True)

        # 7. Sizes, light and dark, with a long name and the longest state.
        long = '每周把各个仓库的依赖更新、构建状态和没关的问题汇总一遍'
        made = kernel('POST', f'/api/sessions/{sid}/schedules', {'name': long, 'content': GOAL + 'https://example.invalid/' + 'x' * 120, 'spec': {'kind': 'every_hours', 'n': 4, 'minute': 15}, 'costAck': True}, 201)['schedule']
        kernel('PATCH', '/api/schedules/' + made['id'], {'costAck': False})
        kernel('POST', f"/api/schedules/{made['id']}/run", {})
        expect(at('schedule-unread')).to_have_text('1')
        for width, scheme in ((1440, 'light'), (1024, 'dark'), (700, 'light'), (480, 'light')):
            page.emulate_media(color_scheme=scheme)
            page.set_viewport_size({'width': width, 'height': 900})
            still(page, '[data-testid=conversation-header]')
            header = page.evaluate('''() => {
              const h = document.querySelector('[data-testid=conversation-header]'), r = e => e.getBoundingClientRect(), box = r(h);
              const all = [...h.querySelectorAll('[data-testid^=view-tab-], [data-testid=schedule-entry], [data-testid=topbar-inspector-toggle], [data-testid=conversation-title]')].map(e => [e.dataset.testid, r(e)]);
              return all.flatMap(([a, p], i) => [...(p.left < box.left - .5 || p.right > box.right + .5 ? [a + ' runs out'] : []),
                ...all.slice(i + 1).filter(([, q]) => p.right > q.left + .5 && q.right > p.left + .5).map(([b]) => a + ' overlaps ' + b)]); }''')
            assert header == [], (width, header)
            entry.click()
            expect(at('schedule-cost-again')).to_be_visible()
            still(page, '[data-testid=schedule-panel]')
            wide = panel.evaluate('p => [p, ...p.querySelectorAll("*")].filter(e => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflowX !== "visible" && getComputedStyle(e).overflowX !== "hidden").map(e => e.className)')
            assert wide == [], (width, wide)
            assert panel.evaluate('p => p.getBoundingClientRect().right <= innerWidth + 1 && p.getBoundingClientRect().left >= -1'), width
            shot(f'7-panel-{width}-{scheme}')
            page.keyboard.press('Escape')
            expect(panel).to_have_count(0)
            if width == 1440:
                continue
            page.screenshot(path=str(out / f'7-page-{width}-{scheme}.png'))
        print('PASS sizes: nothing overlaps or runs out, from 1440 to 480', flush=True)

        # 8. A sentence that was not begun.
        page.set_viewport_size({'width': 1440, 'height': 900})
        page.emulate_media(color_scheme='light')
        sid = kernel('POST', '/api/sessions', {'title': '早会', 'workspacePath': detail()['session']['workspacePath'], 'supervisorAgentId': 'codex'}, 201)['session']['session']['id']
        kernel('PATCH', '/api/workbench', {'type': 'focus', 'sessionId': sid})
        light = kernel('POST', f'/api/sessions/{sid}/schedules', {'name': '早安', 'content': '你好，今天怎么样', 'spec': {'kind': 'daily', 'time': '09:00'}, 'costAck': True}, 201)['schedule']
        start()
        entry.click()
        start_guard_recorder('held-turn-start')
        at('schedule-run-now').click()
        expect(at('schedule-told')).to_contain_text('已发送')
        expect(at('schedule-plan-waits')).to_contain_text('没有自动开始')
        expect(at('schedule-standing')).to_have_text('到点会跳过')
        page.keyboard.press('Escape')
        card = at('held-turn')
        expect(card).to_have_count(1)
        expect(card.get_by_test_id('plan-scheduled')).to_have_text('定时发起 · 早安')
        expect(card.get_by_test_id('held-turn-state')).to_have_text('没有自动开始，等你点')
        for words in ('你好，今天怎么样', '只读不改', '没有调用它', '你点了“立即运行”，这句话还没有开始'):
            expect(card).to_contain_text(words)
        assert [m['senderId'] for m in detail()['messages']][1:] == ['codex'] and pending()[0]['planPayload']['heldTurn']['supervisorId'] == 'codex', detail()['messages']
        assert_guard_stable('held-turn-start')
        expect(at('held-turn-start')).to_be_enabled()
        expect(at('held-turn-start')).not_to_be_focused()
        # Nowhere on the page is it called a plan; the panel is gone before the pictures.
        expect(page.get_by_text('等你点头')).to_have_count(0)
        expect(page.get_by_text('有句定时的话').first).to_be_visible()
        expect(panel).to_have_count(0)
        assert len(approvals) == 1
        for scheme in ('light', 'dark'):
            page.emulate_media(color_scheme=scheme)
            still(page, '[data-testid=held-turn]')
            page.screenshot(path=str(out / f'8-held-{scheme}.png'))
        # The overview and another conversation of the same leader do not say plan either.
        page.get_by_test_id('project-overview').click()
        overview = page.get_by_test_id('project-dialog')
        expect(overview.get_by_test_id('open-approval').filter(has_text='等你点开始 → 早会')).to_have_count(1)
        still(page, '[data-testid=project-dialog]')
        page.screenshot(path=str(out / '8-overview-dark.png'))
        page.keyboard.press('Escape')
        kernel('POST', '/api/sessions', {'title': '别处', 'workspacePath': detail()['session']['workspacePath'], 'supervisorAgentId': 'codex'}, 201)
        page.get_by_role('button', name=re.compile('^别处 ')).click()
        expect(page.get_by_text('别的对话里有句定时的话等你开始').first).to_be_visible()
        expect(page.get_by_text('等你点头')).to_have_count(0)
        expect(page.get_by_test_id('chat-status-line')).to_have_count(0)
        page.get_by_role('button', name=re.compile('^早会 ')).click()
        expect(card).to_have_count(1)
        page.emulate_media(color_scheme='light')
        busy = kernel('POST', f"/api/schedules/{light['id']}/run", {})['run']
        assert (busy['status'], busy['reasonCode']) == ('skipped_busy', 'busy_pending_plan'), busy
        with page.expect_response('**/plan/approve'):
            at('held-turn-start').click()
        waits = pending()[0]
        assert approvals[1:] == [{'planId': waits['planPayload']['planId'], 'messageId': waits['id'], 'revisionCount': 0}], approvals
        at('held-turn-drop').click()
        expect(at('held-turn-state')).to_have_text('没有开始，你收起了')
        assert pending() == []
        print('PASS held: a sentence nobody could be called for only to read waits on a card, and one click is the yes', flush=True)

        assert len(approvals) == 2 and not errors, (approvals, errors)
        browser.close()
    except Exception:
        if page:
            page.screenshot(path=str(out / 'failed.png'))
        raise
    finally:
        stop_fixture(proc, tmp, timeout=15)  # hang guard only
