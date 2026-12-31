"""Held down, Enter sends a form once (block HK1), in a browser on the production pages.

check_held_forms(browser, start, out): the new conversation, a skill, the routing settings, a memory (from its
checkbox: Enter sends a form from there too), the message box (Ctrl+Enter) and the quick injection into a
member's terminal, from both of its fields, each with the kernel's answer refused (500), slow and ok. One press is 15 keydowns; a slow answer
comes in the middle of them. Counts the requests. A refusal has to be in sight, and on top, wherever the page was
scrolled to. All other forms: packages/ui/test/held-enter-forms.test.ts. A plain button (「新建对话」) held down, and a
line to a member sent again while it is on its way, are one request each; a line whose answer never comes gives the
field back and is not sent again unasked; what was not deleted or imported is said beside the button.

check_held_shortcuts(browser, start, out): Ctrl+Shift+N held asks for one new conversation, Ctrl+K opens the palette and
does not close it again, Escape closes one layer. The other shortcuts: packages/ui/test/held-shortcuts.test.ts.

check_live_injection(browser, start, out): nothing stands in for the kernel. A line written in the page is said back by the
member's process, once; also when its answer is lost and it is sent again.

check_injection_across_runs(browser, start, out): the same, and the member's process ends and another one goes on: a line
that the first one had is sent anew, the answer is lost, and sent again it is there once.

check_system_text(browser, start, out): the line of a system message against the darkest (dark theme: the lightest) spot
of what is really painted behind the column it scrolls through, at least 4.5:1.
"""
import base64
import json
import re

from browser_session import press_agrees
from held_key_checks import Keyboard
from playwright.sync_api import expect

AGAIN = 7  # repeats before a slow answer comes, and again after it: 15 keydowns with the first

# The whole of it is inside the window and inside everything it scrolls in, and nothing lies over its middle.
IN_SIGHT = """el => {
  const r = el.getBoundingClientRect(), inside = [[0, 0, innerWidth, innerHeight]];
  for (let n = el.parentElement; n; n = n.parentElement) if (getComputedStyle(n).overflowY !== 'visible') {
    const b = n.getBoundingClientRect(); inside.push([b.left, b.top, b.right, b.bottom]);
  }
  const top = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
  return r.height > 0 && el.contains(top) && inside.every(([x, y, x2, y2]) => r.left >= x - 1 && r.top >= y - 1 && r.right <= x2 + 1 && r.bottom <= y2 + 1);
}"""


class Answers:
    """Counts what is written to `path` and answers it: ok (the kernel does), taken (200, whatever the kernel would say),
    refused (500), slow (kept, then the kernel)."""

    def __init__(self, page, path):
        self.page, self.how, self.sent, self.kept, self.asked = page, 'ok', [], [], []
        page.route(path, self.hear)

    def hear(self, route):
        if route.request.method == 'GET':
            return route.fallback()
        self.sent.append(route.request.method + ' ' + route.request.url.split('/', 3)[3])
        self.asked.append(route.request)
        if self.how == 'refused':
            return route.fulfill(status=500, content_type='application/json', body='{"error":"boom"}')
        if self.how == 'taken':
            return route.fulfill(status=200, content_type='application/json', body='{"ok":true}')
        if self.how == 'slow':
            return self.kept.append(route)
        route.fallback()

    def go(self):
        kept, self.kept = self.kept, []
        for route in kept:
            route.fallback()

    def arrived(self):
        """Returns once the page has every answer, the kept ones too: until then a form lets nothing new out."""
        self.go()
        while self.asked:
            answer = self.asked.pop(0).response()
            if answer:
                answer.finished()
        self.page.wait_for_load_state('networkidle')
        self.page.evaluate('() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))')


def press(keys, answers, says_so, chord=False):
    """One long press of Enter; the page has every answer before the second half of the repeats."""
    keys.modifiers = 2 if chord else 0
    before = len(answers.sent)
    keys.down('Enter')
    for _ in range(40):  # the first request is on its way
        if len(answers.sent) > before:
            break
        keys.frames()
    keys.keep('Enter', says_so, AGAIN)
    answers.arrived()
    keys.keep('Enter', says_so, AGAIN)
    keys.up('Enter')
    keys.modifiers = 0
    answers.arrived()


def check_form(page, keys, name, path, ready, told=None, chord=False, shot=None):
    """`ready(how)` fills in what there is to send and gives the field; `told` is where a refusal is said."""
    answers = Answers(page, path)
    for how in ('refused', 'slow', 'ok'):
        for says_so in (True, False):
            answers.how = 'ok'
            field = ready(how)
            field.focus()
            answers.how, answers.sent = how, []
            press(keys, answers, says_so, chord)
            assert len(answers.sent) == 1, (name, how, 'repeats that say so' if says_so else 'repeats that do not', answers.sent)
            if how == 'refused' and told:
                expect(told()).to_have_attribute('role', 'alert')
                assert told().evaluate(IN_SIGHT), (name, 'the refusal is not in sight')
                assert field.evaluate('el => el === document.activeElement'), (name, 'the focus left the field')
                if shot and says_so:
                    shot(name)
    page.unroute(path, answers.hear)
    print('PASS held Enter sends once:', name, flush=True)


def check_button(page, keys, button, name, path):
    """A button that is no part of a form, held down: one request for one press."""
    answers = Answers(page, path)
    answers.how = 'refused'  # the page stays as it is, and nothing is made
    for key in ('Enter', 'Space'):
        for says_so in (True, False):
            answers.sent = []
            button.focus()
            keys.down(key)
            keys.keep(key, says_so, 2 * AGAIN)
            keys.up(key)
            answers.arrived()
            assert len(answers.sent) == 1, (name, key, 'repeats that say so' if says_so else 'repeats that do not', answers.sent)
    page.unroute(path, answers.hear)
    print('PASS a held button presses once:', name, flush=True)


def check_waiting(page, keys, test_id, ready, shot):
    """One line, one request, until the user asks for another; and what the page says when no answer comes."""
    path, part = '**/api/threads/*/intervene', lambda name: page.get_by_test_id(f'{test_id}-{name}')
    answers = Answers(page, path)
    answers.how = 'slow'
    field = ready('slow')
    field.press('Enter')
    expect(part('submit')).to_have_text('发送中…')
    # Sent again while it is on its way: by the key, by the button, by the button with the key.
    keys.tap('Enter')
    part('submit').click(force=True)  # aria-disabled: the page hears it all the same
    for key in ('Enter', 'Space'):
        part('submit').focus()
        keys.tap(key)
    keys.frames()
    assert len(answers.sent) == 1, ('sent again while sending', answers.sent)
    page.clock.fast_forward(1000)
    expect(part('stop')).to_be_visible()
    shot(f'{test_id}-waiting')
    # A double click on 「取消等待」 does not reach what comes in its place.
    part('stop').dblclick()
    expect(part('unsure')).to_contain_text('没等到回音，还不知道「改一下」有没有送到')
    expect(field).to_be_editable()
    expect(field).to_have_value('改一下')
    assert len(answers.sent) == 1, ('stopped waiting', answers.sent)
    assert part('unsure').evaluate(IN_SIGHT), 'the notice is not in sight'
    field.focus()
    keys.tap('Enter')
    assert len(answers.sent) == 1, ('the same line, not asked for', answers.sent)
    shot(f'{test_id}-unsure')
    part('again').dblclick()
    expect(part('submit')).to_have_text('发送中…')
    keys.frames()
    assert len(answers.sent) == 2, ('asked for once', answers.sent)
    # Nobody stops waiting: the field comes back by itself, and the focus with it.
    part('submit').focus()
    field.focus()
    page.clock.fast_forward(15000)
    expect(part('unsure')).to_be_visible()
    expect(field).to_be_editable()
    expect(field).to_be_focused()
    expect(field).to_have_value('改一下')
    page.clock.fast_forward(60000)
    keys.frames()
    assert len(answers.sent) == 2, ('by itself', answers.sent)
    # The answer comes after all, while something else has been written.
    field.fill('新写的')
    first, *others = answers.kept
    first.fulfill(status=200, content_type='application/json', body='{"ok":true}')
    expect(part('arrived')).to_contain_text('已经交到成员手里了')
    expect(field).to_have_value('新写的')
    shot(f'{test_id}-arrived')
    for route in others:
        route.fulfill(status=500, content_type='application/json', body='{"error":"boom"}')
        route.request.response().finished()
    keys.frames()
    # The same line, asked for again: it is there, so what became of the second time is not told as "not there".
    expect(part('late')).to_have_count(0)
    expect(part('error')).to_have_count(0)
    expect(part('arrived')).to_contain_text('已经交到成员手里了')
    expect(field).to_have_value('新写的')
    field.fill('')
    page.unroute(path, answers.hear)
    print('PASS one line is one request, and no answer is no failure:', test_id, flush=True)


def check_refusal(page, name, path, press, shot, status=(500, 409)):
    """Done at a press: refused, the page says so in sight."""
    for code in status:
        def refuse(route):
            if route.request.method == 'GET':
                return route.fallback()
            route.fulfill(status=code, content_type='application/json', body='{"error":"boom"}')
        page.route(path, refuse)
        button = press()
        told = page.get_by_test_id('refusal')
        expect(told).to_have_attribute('role', 'alert')
        expect(told).to_contain_text('失败')
        assert told.evaluate(IN_SIGHT), (name, code, 'the refusal is not in sight')
        if button:
            expect(button).to_be_focused()
        shot(f'{name}-{code}')
        page.unroute(path, refuse)
    print('PASS refused, it is said beside the button:', name, flush=True)


def open_page(browser, url, connect, errors, before=lambda page: None, **more):
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN', reduced_motion='reduce', **more)
    page.set_default_timeout(12000)
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    before(page)
    page.goto(url, wait_until='domcontentloaded')
    connect(page)
    page.locator('[data-kernel-status=connected]').wait_for()
    return page


def check_held_forms(browser, start, out):
    errors = []

    def shots(page):
        def shot(name):
            for theme in ('light', 'dark'):
                page.emulate_media(color_scheme=theme)
                page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
                page.screenshot(path=str(out / f'form-refused-{name}-{theme}.png'))
            page.emulate_media(color_scheme='light')
        return shot

    with start('ADVICE') as (url, connect):
        page = open_page(browser, url, connect, errors)
        keys, tid = Keyboard(page), page.get_by_test_id
        try:
            check_button(page, keys, page.get_by_role('button', name='新建对话').first, '新建对话', re.compile(r'/api/sessions\?'))
            box = tid('composer-textarea')

            def message(how):
                expect(box).to_be_enabled()
                box.fill('先看一眼')
                return box
            check_form(page, keys, 'message', '**/api/sessions/*/messages', message, chord=True)
            box.fill('')
            box.focus()
            keys.down('Enter')
            keys.keep('Enter', True, 2)
            keys.up('Enter')
            assert box.input_value() == '\n' * 3, 'Enter alone writes lines: ' + repr(box.input_value())
            box.fill('')

            drawer = tid('history-drawer')

            def opened():
                if not drawer.count():
                    tid('rail-history-button').click()
                expect(drawer).to_be_visible()

            def conversation(how):
                opened()
                field = drawer.get_by_placeholder('输入新对话名称（可选）')
                field.fill('新的')
                return field
            check_form(page, keys, 'conversation', re.compile(r'/api/sessions\?'), conversation, told=lambda: tid('session-create-error'), shot=shots(page))

            def memory(how):
                opened()
                if not drawer.get_by_label('记忆分类').count():
                    drawer.get_by_role('button', name='新增').click()
                drawer.get_by_placeholder('输入跨对话长期有效的规范').fill('先写测试')
                return drawer.get_by_role('checkbox', name='置顶')
            check_form(page, keys, 'memory', '**/api/memories', memory, told=lambda: tid('memory-save-error'), shot=shots(page))
            page.keyboard.press('Escape')
            expect(drawer).to_have_count(0)

            page.keyboard.press('Control+,')
            tid('settings-tab-skills').click()
            page.get_by_role('button', name='编辑规范库').click()

            def skill(how):
                page.get_by_role('button', name='新建技能').click()
                field = page.get_by_placeholder('例如：架构规范 / 单测验收')
                field.fill('规范')
                return field
            check_form(page, keys, 'skill', '**/api/skills', skill, told=lambda: tid('skill-save-error'), shot=shots(page))
            # What the form was refused with can be unfolded there.
            answers = Answers(page, '**/api/skills')
            answers.how = 'refused'
            skill('refused').press('Enter')
            tid('failure-detail-toggle').click()
            expect(tid('failure-detail')).to_contain_text('HTTP 500')
            page.unroute('**/api/skills', answers.hear)

            def pick():
                page.locator('input[type=file][accept*=".md"]').set_input_files({'name': 'b.md', 'mimeType': 'text/markdown', 'buffer': '# 规范'.encode()})
            check_refusal(page, 'skill-import', '**/api/skills/import', pick, shots(page))

            def delete_skill():
                page.get_by_role('button', name='禁用技能 规范').first.locator('xpath=..').click(position={'x': 10, 'y': 10})
                button = page.get_by_role('button', name=re.compile('删除技能'))
                press_agrees(page, button)
                return button
            check_refusal(page, 'skill-delete', '**/api/skills/*', delete_skill, shots(page))

            # Its fields are folded away under 「高级」: only then can one of them be pressed in.
            tid('settings-tab-routing').click()
            page.locator('details[data-ao-advanced] > summary').click()

            def limit(how):
                field = tid('routing-max-tokens-input')
                field.scroll_into_view_if_needed()
                return field
            check_form(page, keys, 'routing', '**/api/routing-policy', limit, told=lambda: tid('routing-save-error'))

            def switch(how):  # at the top of the form, the button and what it says far below
                field = tid('routing-enabled-checkbox')
                field.scroll_into_view_if_needed()
                return field
            check_form(page, keys, 'routing-switch', '**/api/routing-policy', switch, told=lambda: tid('routing-save-error'), shot=shots(page))
            assert not errors, errors
        except Exception:
            page.screenshot(path=str(out / 'held-forms-failed.png'))
            raise
        finally:
            page.close()

    with start('DESK_FAILURE') as (url, connect):
        page = open_page(browser, url, connect, errors)
        keys, tid = Keyboard(page), page.get_by_test_id
        try:
            tid('view-tab-3d').click()
            tag = page.locator('[data-testid=desk-tag][data-desk-action=thread]').first
            expect(tag).to_be_visible(timeout=20000)
            tag.click()
            tid('office3d-card-action').click()
            field = tid('terminal-quick-inject-input')
            expect(field).to_be_visible()

            def words(how):
                expect(field).to_be_editable()
                field.fill('改一下')
                return field
            check_form(page, keys, 'injection', '**/api/threads/*/intervene', words, told=lambda: tid('terminal-quick-inject-error'), shot=shots(page))

            other = tid('thread-intervene-input')

            def correction(how):
                # It closes when the kernel has taken what was written; the last one may still be on its way out.
                toggle = page.get_by_role('button', name='纠偏', exact=True)
                if toggle.get_attribute('aria-expanded') != 'true':
                    expect(other).to_have_count(0)
                    toggle.click()
                expect(other).to_be_editable()
                other.fill('改一下')
                return other
            check_form(page, keys, 'correction', '**/api/threads/*/intervene', correction, told=lambda: tid('thread-intervene-error'), shot=shots(page))

            # Refused, the words are still there; taken, the field is empty.
            for how, left in (('refused', '改一下'), ('taken', '')):
                answers = Answers(page, '**/api/threads/*/intervene')
                answers.how = how
                words(how).press('Enter')
                expect(tid('terminal-quick-inject-form')).to_have_attribute('aria-busy', 'false')
                expect(field).to_have_value(left)
                expect(field).to_be_focused()
                page.unroute('**/api/threads/*/intervene', answers.hear)
            # This member has failed and is gone. The kernel itself says so, and the page keeps the words.
            words('ok').press('Enter')
            expect(tid('terminal-quick-inject-error')).to_contain_text('成员当时已经结束，这条没有送到')
            expect(field).to_have_value('改一下')
            expect(field).to_be_focused()
            shots(page)('injection-ended')
            page.clock.install()
            check_waiting(page, keys, 'terminal-quick-inject', words, shots(page))
            check_waiting(page, keys, 'thread-intervene', correction, shots(page))
            assert not errors, errors
        except Exception:
            page.screenshot(path=str(out / 'held-forms-failed.png'))
            raise
        finally:
            page.close()


def check_live_injection(browser, start, out):
    errors, sockets, frames = [], [], []

    def listen(page):
        def opened(ws):
            sockets.append(ws)
            ws.on('framereceived', lambda frame: frames.append(json.loads(frame)))
        page.on('websocket', opened)

    def echoed(line):
        # A Windows console draws the whole screen again (from "home") when its size changes: what counts is what stands
        # on the screen, and nothing has scrolled off it here.
        said = ''.join(f['data'] for f in frames if f.get('type') == 'PTY_DATA')
        return said.split('\x1b[H')[-1].count('stub-echo:' + line)

    def heard(line):
        while not echoed(line):
            sockets[-1].wait_for_event('framereceived')

    with start('DESK_FAILURE') as (url, connect):
        page = open_page(browser, url, connect, errors, before=listen)
        tid = page.get_by_test_id
        try:
            box = tid('composer-textarea')
            box.fill('@codex 改写预约接口')
            box.press('Control+Enter')
            while not any(f.get('type') == 'PTY_DATA' and '等着' in f['data'] for f in frames):
                sockets[-1].wait_for_event('framereceived')
            tid('view-tab-list').click()
            page.get_by_role('button', name='终端', exact=True).first.click()
            field = tid('terminal-quick-inject-input')
            field.fill('甲甲甲')
            field.press('Enter')
            expect(field).to_have_value('')
            heard('甲甲甲')

            # Typed, and the answer lost: sent again it is not typed again.
            path, answers = '**/api/threads/*/intervene', []

            def lose_the_first(route):
                response = route.fetch()
                answers.append(response.json())
                if len(answers) > 1:
                    route.fulfill(response=response)

            page.route(path, lose_the_first)
            page.clock.install()
            field.fill('乙乙乙')
            field.press('Enter')
            heard('乙乙乙')
            page.clock.fast_forward(15000)
            expect(tid('terminal-quick-inject-unsure')).to_contain_text('可以放心原样再发一次')
            tid('terminal-quick-inject-again').click()
            expect(field).to_have_value('')
            assert [a.get('repeated', False) for a in answers] == [False, True], answers
            field.fill('说完了')
            field.press('Enter')
            heard('说完了')
            assert (echoed('甲甲甲'), echoed('乙乙乙')) == (1, 1), [f['data'] for f in frames if f.get('type') == 'PTY_DATA']
            page.unroute(path, lose_the_first)

            # Typed, the answer lost, and the member has ended by the time it is sent again. Nobody looks at the field
            # any more when that is answered: the bar says it, and does not say that the line is not there.
            held = []

            def keep_every_answer(route):
                held.append(route)
                if len(held) == 1:
                    route.fetch()

            page.route(path, keep_every_answer)
            field.fill('丙丙丙')
            field.press('Enter')
            heard('丙丙丙')
            page.clock.fast_forward(15000)
            expect(tid('terminal-quick-inject-unsure')).to_contain_text('还不知道「丙丙丙」有没有送到')
            line, same = held[0].request.url, held[0].request.post_data_json
            headers = {'Authorization': held[0].request.all_headers()['authorization']}
            stopped = page.request.post(line, headers=headers, data={'action': 'abort'})
            assert stopped.ok, stopped.text()
            # The kernel knows the number until the member's worker is gone, and types nothing for it meanwhile.
            for _ in range(5000):
                gone = page.request.post(line, headers=headers, data=same)
                if gone.status == 409:
                    break
            assert gone.json()['code'] == 'THREAD_ENDED', gone.text()
            with page.expect_request(path):
                tid('terminal-quick-inject-again').click()
            tid('topbar-inspector-toggle').click()
            expect(field).to_have_count(0)
            assert held[1].request.post_data_json == same
            response = held[1].fetch()
            assert response.json()['code'] == 'THREAD_ENDED', response.text()
            held[1].fulfill(response=response)
            expect(tid('error-banner-text')).to_have_text('这一次没有送（成员当时已经结束）；更早那次还不知道「丙丙丙」有没有送到')
            page.screenshot(path=str(out / 'live-injection-in-doubt.png'))
            assert echoed('丙丙丙') == 1
            page.unroute(path, keep_every_answer)
            assert not errors, errors
            print('PASS a line from the page reaches the member itself, once; in doubt, the bar says so', flush=True)
        except Exception:
            page.screenshot(path=str(out / 'live-injection-failed.png'))
            raise
        finally:
            page.close()


def check_injection_across_runs(browser, start, out):
    errors, sockets, frames = [], [], []

    def listen(page):
        def opened(ws):
            sockets.append(ws)
            ws.on('framereceived', lambda frame: frames.append(json.loads(frame)))
        page.on('websocket', opened)

    def said(since=0):
        return ''.join(f['data'] for f in frames[since:] if f.get('type') == 'PTY_DATA')

    def until(words, since=0):
        while words not in said(since):
            sockets[-1].wait_for_event('framereceived')

    with start('DESK_FAILURE') as (url, connect):
        page = open_page(browser, url, connect, errors, before=listen)
        tid = page.get_by_test_id
        part = lambda name: tid('terminal-quick-inject-' + name)
        sent, lost = [], {1, 3}

        def hear(route):
            sent.append(route.request.post_data_json)
            response = route.fetch()
            if len(sent) not in lost:
                route.fulfill(response=response)

        try:
            box = tid('composer-textarea')
            box.fill('@codex 整理预约说明')
            box.press('Control+Enter')
            until('等着')
            tid('view-tab-list').click()
            page.get_by_role('button', name='终端', exact=True).first.click()
            field = part('input')
            page.route('**/api/threads/*/intervene', hear)
            page.clock.install()
            # The first run gets it, and its answer is lost.
            field.fill('甲甲甲')
            field.press('Enter')
            until('stub-echo:甲甲甲')
            page.clock.fast_forward(15000)
            expect(part('unsure')).to_contain_text('可以放心原样再发一次')
            first = len(frames)
            field.fill('收工')
            field.press('Enter')
            until('第二次运行', first)
            second = next(n for n in range(first, len(frames)) if '第二次运行' in frames[n].get('data', ''))
            # Whether the first run got it is not known; the next one has not, and its number is not for that one.
            told = lambda: [f['thread'].get('memberRun') for f in frames if f.get('type') == 'THREAD_UPDATED']
            while told()[-1] in (None, sent[0]['memberRun']):
                sockets[-1].wait_for_event('framereceived')
            field.fill('甲甲甲')
            field.press('Enter')
            expect(part('unsure')).to_contain_text('成员已经换了一次运行')
            expect(part('again')).to_have_count(0)
            field.press('Enter')
            part('submit').click()
            assert len(sent) == 2, ('a new line that nobody asked for', sent)
            # Sent anew it gets it, and that answer is lost too.
            part('anew').click()
            until('stub-echo:甲甲甲', second)
            page.clock.fast_forward(15000)
            expect(part('unsure')).to_contain_text('成员也不会因此多收到一遍')
            page.screenshot(path=str(out / 'injection-across-runs.png'))
            field.press('Enter')
            part('submit').click()
            assert len(sent) == 3, ('Enter sent what nobody knows about', sent)
            part('again').click()
            expect(field).to_have_value('')
            lines = [(s['inputId'], s['memberRun']) for s in sent if s['input'] == '甲甲甲']
            assert [lines.index(line) for line in lines] == [0, 1, 1], lines
            assert all(len({line[n] for line in lines}) == 2 for n in (0, 1)), lines
            field.fill('说完了')
            field.press('Enter')
            until('stub-echo:说完了', second)
            # A Windows console may draw its whole screen again: what stands on it at the end counts.
            assert said(second).split('\x1b[H')[-1].count('stub-echo:甲甲甲') == 1, said(second)
            assert not errors, errors
            print('PASS a line sent anew to the next run of a member reaches it once, also when that answer is lost', flush=True)
        except Exception:
            page.screenshot(path=str(out / 'injection-across-runs-failed.png'))
            raise
        finally:
            page.close()


def check_held_shortcuts(browser, start, out):
    errors = []
    with start('ADVICE') as (url, connect):
        page = open_page(browser, url, connect, errors)
        keys, tid = Keyboard(page), page.get_by_test_id
        palette = tid('global-command-palette')
        try:
            made = Answers(page, re.compile(r'/api/sessions\?'))
            for says_so in (True, False):
                how = 'repeats that say so' if says_so else 'repeats that do not'
                for times in (1, 2):  # let go and pressed again, it counts
                    keys.modifiers = 10
                    keys.down('N')
                    keys.keep('N', says_so, 2 * AGAIN)
                    keys.up('N')
                    keys.modifiers = 0
                    page.wait_for_load_state('networkidle')
                    assert len(made.sent) == times, ('Ctrl+Shift+N', how, 'press', times, made.sent)
                made.sent = []
                # An even number of keydowns: were each of them heard, the palette would be shut again.
                keys.modifiers = 2
                keys.down('K')
                keys.keep('K', says_so, 2 * AGAIN - 1)
                keys.up('K')
                keys.modifiers = 0
                expect(palette).to_be_visible()
                keys.tap('Escape')
                expect(palette).to_have_count(0)
                # The office in a window of its own over the process pane, the focus in neither: Escape takes the window only.
                tid('view-tab-list').click()
                if tid('floating-workspace-window').count() == 0:
                    tid('view-tab-list').click()
                expect(tid('floating-workspace-window')).to_be_visible()
                pane = tid('topbar-inspector-toggle')
                if pane.get_attribute('aria-expanded') != 'true':
                    page.keyboard.press('Control+J')
                expect(pane).to_have_attribute('aria-expanded', 'true')
                pane.focus()
                keys.down('Escape')
                keys.keep('Escape', says_so)
                keys.up('Escape')
                expect(tid('floating-workspace-window')).to_have_count(0)
                expect(pane).to_have_attribute('aria-expanded', 'true')
                keys.tap('Escape')
                expect(pane).to_have_attribute('aria-expanded', 'false')
            assert not errors, errors
            print('PASS held shortcuts act once', flush=True)
        except Exception:
            page.screenshot(path=str(out / 'held-shortcuts-failed.png'))
            raise
        finally:
            page.close()


# The spot behind the line's column that is hardest to read on, and the ratio there. `shot`: the page without its text.
HARDEST = """async ({ shot, color, box }) => {
  const image = await createImageBitmap(await (await fetch('data:image/png;base64,' + shot)).blob());
  const canvas = new OffscreenCanvas(image.width, image.height), at = canvas.getContext('2d');
  at.drawImage(image, 0, 0);
  const data = at.getImageData(box.x, box.y, box.width, box.height).data;
  const lum = (r, g, b) => { const f = [r, g, b].map(v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
  const text = lum(...color.match(/[\\d.]+/g).map(Number));
  let least = { ratio: Infinity };
  for (let i = 0; i < data.length; i += 4) {
    const back = lum(data[i], data[i + 1], data[i + 2]);
    const ratio = (Math.max(text, back) + .05) / (Math.min(text, back) + .05);
    if (ratio < least.ratio) least = { ratio, back: [data[i], data[i + 1], data[i + 2]], x: box.x + (i / 4) % box.width, y: box.y + Math.floor(i / 4 / box.width) };
  }
  return least;
}"""


def check_system_text(browser, start, out):
    errors, low = [], []
    with start('ADVICE') as (url, connect):
        def with_message(page):
            # A system message as long as the column is wide: no scenario of the fixture has one.
            def hear(route):
                if route.request.method != 'GET':
                    return route.fallback()
                answer = route.fetch()
                body = answer.json()
                todo = [body]
                while todo:
                    detail = todo.pop()
                    todo.extend(v for v in detail.values() if isinstance(v, dict))
                    if not isinstance(detail.get('messages'), list) or not detail['messages']:
                        continue
                    last = detail['messages'][-1]
                    detail['messages'].append({**last, 'id': 'system', 'type': 'SYSTEM_EVENT', 'senderId': 'system', 'senderName': 'system',
                                               'planPayload': None, 'timestamp': last['timestamp'] + 1, 'content': '这一行是系统消息，长到要占满整栏。' * 6})
                    if detail.get('history'):
                        detail['history']['ids'].append('system')
                        detail['history']['total'] += 1
                route.fulfill(response=answer, body=json.dumps(body))
            page.route(re.compile(r'/api/(bootstrap|sessions/[^/?]+\?)'), hear)
        page = open_page(browser, url, connect, errors, before=with_message, bypass_csp=True)
        try:
            line = page.get_by_test_id('system-message').first
            expect(line).to_be_attached()
            page.add_style_tag(content='[data-unseen] * { visibility: hidden !important; transition: none !important; }')
            for theme in ('light', 'dark'):
                page.emulate_media(color_scheme=theme)
                page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
                for width in (1024, 1440, 1920):
                    page.set_viewport_size({'width': width, 'height': 900})
                    line.scroll_into_view_if_needed()
                    page.screenshot(path=str(out / f'system-text-{theme}-{width}.png'))
                    # The column the line scrolls through, as high as the part of the page that scrolls.
                    box = line.evaluate("""el => {
                      let up = el; while (!/auto|scroll/.test(getComputedStyle(up).overflowY)) up = up.parentElement;
                      const a = el.getBoundingClientRect(), b = up.getBoundingClientRect();
                      up.dataset.unseen = '';
                      return { x: Math.ceil(a.left), y: Math.ceil(b.top), width: Math.floor(a.width) - 1, height: Math.floor(b.height) - 1 };
                    }""")
                    color = line.evaluate('el => getComputedStyle(el).color')
                    shot = base64.b64encode(page.screenshot(animations='disabled')).decode()
                    got = page.evaluate(HARDEST, {'shot': shot, 'color': color, 'box': box})
                    line.evaluate("el => { let up = el; while (!/auto|scroll/.test(getComputedStyle(up).overflowY)) up = up.parentElement; delete up.dataset.unseen; }")
                    print(f"system text {theme} {width}: {got['ratio']:.2f}:1, {color} on rgb{tuple(got['back'])} at {got['x']:.0f},{got['y']}", flush=True)
                    if got['ratio'] < 4.5:
                        low.append((theme, width, round(got['ratio'], 2)))
            assert not low, 'a system message is hard to read: ' + repr(low)
            assert not errors, errors
        finally:
            page.close()
    print('PASS a system message reads at 4.5:1 or better on the darkest spot behind it', flush=True)
