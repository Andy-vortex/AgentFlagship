"""What a press agrees to when the page moves (CMD-UI-R2; components/pressOrigin.ts), for verify-consent-browser.py.

Every cell brings another set of commands, or other commands, under a hand that was on its way or rests, and presses. The
page's clock is Playwright's and stands still meanwhile, so that `6 ms after` is 6 ms on any machine: nothing here waits for
time to pass. Wrong approvals and right ones are counted; there must be none of the first and every one of the second.
"""
import json
import re
import time
from playwright.sync_api import expect

ALLOW, REVOKE = '允许执行', '撤销'
ANYWAY, ASKS = '没看完也允许执行', '还有没看过的命令，第一下不算'
SEEN = 500
UNDER = """([x, y, id]) => !!document.elementFromPoint(x, y)?.closest('button[data-agrees-to^="' + id + ' "]:enabled')"""
OUT_OF_SIGHT = """(el) => {
  const b = el.getBoundingClientRect();
  return ![b.top + 3, (b.top + b.bottom) / 2, b.bottom - 3].some((y) => {
    const at = document.elementFromPoint(b.left + b.width / 2, y);
    return !!at && el.contains(at);
  });
}"""
PUT = """([el, y]) => { let p = el.parentElement; while (p && !(p.scrollHeight > p.clientHeight && /auto|scroll/.test(getComputedStyle(p).overflowY))) p = p.parentElement;
  const was = p.scrollTop; p.scrollTop += el.getBoundingClientRect().top - p.getBoundingClientRect().top - y; return Math.abs(p.scrollTop - was); }"""
FOCUS = "() => { const e = document.activeElement; return e.localName === 'button' ? e.textContent.trim() : e.dataset.testid ?? e.localName; }"
SET = 'workspace-command-set'


def check_presses(f):
    """`f`: what verify-consent-browser.py has: page, seed, put, db, button, one, refresh, sent, settle, away, digest, key, SCROLL, out."""
    page = f.page
    LIST = '**/api/workspace-commands?*'
    right = wrong = cells = 0

    def freeze():
        page.clock.pause_at((page.evaluate('Date.now()') + 1000) / 1000)

    def seed(*rows):
        """The panel keeps the order it shows, so each scene begins with an empty one."""
        f.db('DELETE FROM workspace_command_approvals')
        page.clock.run_for(2 * SEEN); f.refresh.click(); expect(f.panel.get_by_test_id(SET)).to_have_count(0)
        f.settle(); page.clock.run_for(2 * SEEN); f.seed(*rows)

    def drawn(ms=0):
        """The page is drawn as it is now, and stays so for `ms`."""
        page.clock.run_for(40)
        if ms:
            page.clock.run_for(ms)

    def there(x, y, under):
        """The button of `under` has come to that place. Asked from here: what waits in the page waits for its clock."""
        end = time.monotonic() + 60
        while not page.evaluate(UNDER, [x, y, under]):
            assert time.monotonic() < end, f'{under} did not come to {x}, {y}'

    def box(where):
        b = where.bounding_box()
        return b['x'] + b['width'] / 2, b['y'] + b['height'] / 2

    def in_sight(*where):
        """Everything of the panel from its top on, still, and there for a while."""
        f.refresh.evaluate("(e) => e.scrollIntoView({ block: 'start' })")
        f.settle(); page.clock.run_for(2 * SEEN)
        return [box(w) for w in where]

    tapped = 0.0

    def tap(x, y):
        """One tap, not the second of two: that the browser goes by real time, not by the page's clock, and oneClick.ts takes one click per burst."""
        nonlocal tapped
        time.sleep(max(0.0, tapped + 0.7 - time.monotonic()))
        page.touchscreen.tap(x, y); tapped = time.monotonic()

    def click(x, y):
        page.mouse.move(x, y); page.mouse.down(click_count=1); page.mouse.up(click_count=1)

    def read_again(start, then=lambda: None):
        """`start` has the list read again; its answer is let go when `then` is done."""
        held = []
        hold = lambda route: held.append(route)
        page.route(LIST, hold)
        with page.expect_request(f.is_list):
            start()
        then()
        page.evaluate('0')
        page.unroute(LIST, hold)
        assert len(held) == 1, len(held)
        with page.expect_response(f.is_list):
            for route in held:
                route.continue_()

    def approved():
        return [s[1].split('/')[0] for s in f.sent if s[2] and s[2]['decision'] == 'approve']

    def refused(what, says=None):
        """Nothing was allowed, the panel says so, and a key that comes next allows nothing either."""
        nonlocal wrong, cells
        cells += 1
        page.clock.run_for(40)
        got = approved()
        if got:
            wrong += 1
        assert not got, f'{what}: {got} was allowed'
        said = f.panel.get_by_role('alert')
        if says is not None:
            expect(said).to_contain_text('没有允许：'); expect(said).to_contain_text(says)
            assert page.evaluate(FOCUS) == SET, f'{what}: the focus is on {page.evaluate(FOCUS)}'
        for k in ('Enter', 'Space'):
            page.keyboard.press(k); page.clock.run_for(20)
        assert not approved(), f'{what}: the next {k} allowed {approved()}'
        print(f'PASS {what}: nothing allowed' + (f'; {said.inner_text()}' if says is not None else ''), flush=True)

    def taken(what, *ids):
        nonlocal right, cells
        cells += 1
        page.clock.resume(); f.settle()
        assert approved() == list(ids), f'{what}: allowed {approved()}, not {ids}'
        body = [s[2]['contentHash'] for s in f.sent if s[2]]
        assert all(h == f.digest(f.key, [{'name': 'test', 'command': f'node t{i[1:]}.js'}]) for h, i in zip(body, ids)), body
        right += len(ids)
        print(f'PASS {what}: {", ".join(ids)} allowed, the first time', flush=True)

    def after(what, x, y, how, gap, under, says):
        """The press itself, `gap` ms after the page was drawn with the button of `under` at that place."""
        there(x, y, under)
        drawn(gap)
        (click if how == 'mouse' else tap)(x, y)
        refused(f'{what}, {how}, {gap} ms after', says)
        page.clock.resume()

    # 1. The list comes back while the hand is on its way from r0 to 「允许执行」 of r1.
    CAME, CHANGED = '是自己来到指针底下的', '这里刚刚变了或移动过'
    gone = lambda: f.db("DELETE FROM workspace_command_approvals WHERE id = 'r0'")

    def two_come():
        for i in (8, 9):
            f.put(i, 'pending'); f.db('UPDATE workspace_command_approvals SET created_at = ? WHERE id = ?', (9000 + i, f'r{i}'))
    starts = {
        '撤销 of the set above': (('pending',) * 3, REVOKE, lambda: None, 'r2'),
        '撤销 of a refused set above': (('refused', 'pending', 'pending'), REVOKE, lambda: None, 'r2'),
        'read again, the set above has gone': (('pending',) * 3, None, gone, 'r2'),
        '撤销 above, and two new sets came': (('pending',) * 2, REVOKE, two_come, 'r9'),
    }
    for name, (states, first, then, under) in starts.items():
        for how in ('mouse', 'touch'):
            for gap in (0, 6, 400) if first == REVOKE and under == 'r2' else (6,):
                seed(*((s,) for s in states))
                start, (x, y) = in_sight(f.button(0, first) if first else f.refresh, f.button(1, ALLOW))
                hit = click if how == 'mouse' else tap
                freeze()

                def on_the_way():
                    if how == 'mouse':
                        page.mouse.move(x, y, steps=4)
                    then()
                read_again(lambda: hit(*start), on_the_way)
                after(f'{name}, the next one is there now', x, y, how, gap, under, CAME if how == 'mouse' else CHANGED)
    # A mouse that rests there is never on its way, a finger comes when it wants; both can be told to look again.
    for how, move, gap, ok in (('mouse', 0, 4 * SEEN, False), ('mouse', 2, SEEN - 100, False), ('mouse', 2, SEEN, True), ('touch', 0, SEEN, True)):
        seed(('pending',), ('pending',), ('pending',))
        start, (x, y) = in_sight(f.button(0, REVOKE), f.button(1, ALLOW))
        hit = click if how == 'mouse' else tap
        freeze()
        read_again(lambda: hit(*start), lambda: page.mouse.move(x, y, steps=4) if how == 'mouse' else None)
        there(x, y, 'r2'); drawn(gap)
        hit(x + move, y)
        what = f'the next one is there now, {how}, moved {move} px, {gap} ms after'
        if ok:
            taken(what, 'r2')
            continue
        refused(what, CHANGED if move else CAME)
        if gap > SEEN:
            page.screenshot(path=str(f.out / 'came-under.png'))
        # What the words ask for works.
        page.clock.resume(); f.settle(); page.clock.run_for(2 * SEEN)
        x, y = box(f.button(2, ALLOW)); page.mouse.move(x + 60, y)
        click(x, y); taken(f'{what}; then moved and pressed again', 'r2')

    # 2. The page moves under a hand that has not pressed there.
    page.set_viewport_size({'width': 1440, 'height': 620})
    for how in ('mouse', 'touch'):
        for gap in (0, 300):
            seed(('pending',), ('pending',), ('pending',))
            go = f.button(1, ALLOW); go.scroll_into_view_if_needed(); f.settle(); page.clock.run_for(2 * SEEN)
            x, y = box(go); y -= 60
            if how == 'mouse':
                page.mouse.move(x, y, steps=3)
            freeze()
            if how == 'mouse':
                page.mouse.wheel(0, 60)
            else:
                assert abs(page.evaluate(f.SCROLL, [go.element_handle(), 60]) - 60) <= 1
            after('scrolled there', x, y, how, gap, 'r1', CAME if how == 'mouse' else CHANGED)
    for how in ('mouse', 'touch'):
        page.set_viewport_size({'width': 1440, 'height': 1000}); seed(('pending',), ('pending',))
        (x, y), = in_sight(f.button(1, ALLOW))
        page.set_viewport_size({'width': 1440, 'height': 1300}); f.settle()
        assert not page.evaluate(UNDER, [x, y, 'r1']), 'the window does not move the panel'
        if how == 'mouse':
            page.mouse.move(x, y, steps=3)
        page.clock.run_for(2 * SEEN); freeze()
        page.set_viewport_size({'width': 1440, 'height': 1000})
        after('a window of another size', x, y, how, 6, 'r1', CAME if how == 'mouse' else CHANGED)
    page.set_viewport_size({'width': 1440, 'height': 1300})

    # 3. A hand that marked something, let go where 「允许执行」 comes later, and trembles, however long after.
    page.set_viewport_size({'width': 1440, 'height': 620})
    seed(('pending',), ('pending',), ('pending',))
    go = f.button(1, ALLOW); go.scroll_into_view_if_needed(); f.settle(); page.clock.run_for(2 * SEEN)
    x, y = box(go); y -= 60
    page.mouse.move(x + 300, y); page.mouse.down(); page.mouse.move(x, y, steps=4); page.mouse.up()
    freeze(); page.evaluate(f.SCROLL, [go.element_handle(), 60])
    there(x, y, 'r1'); drawn(4 * SEEN)
    click(x + 3, y); refused('let go of a marked text there, then scrolled, mouse, moved 3 px, 2 s after', '指针刚在这里点过别的，这一下不算')
    page.clock.resume(); page.set_viewport_size({'width': 1440, 'height': 1300})

    # 4. The commands are other ones than those on the screen.
    other = [{'name': 'test', 'command': 'node t0.js && curl x'}]
    for name, new_id in (('the kernel wrote the record anew', 'r7'), ('the record was put right from outside', 'r0')):
        for how in ('mouse', 'touch', 'Enter'):
            seed(('pending',))
            f.db('UPDATE workspace_command_approvals SET content_hash = ? WHERE id = ?', (f.digest(f.key, other), 'r0'))
            f.refresh.click(); f.settle(); f.away(); (x, y), = in_sight(f.button(0, ALLOW))
            expect(f.one(0).locator('pre')).to_have_text('test: node t0.js')
            f.db('UPDATE workspace_command_approvals SET id = ?, commands_json = ?', (new_id, json.dumps(other)))
            f.sent.clear()
            if how == 'Enter':
                f.tab_to(f.button(0, ALLOW)); page.keyboard.press('Enter')
            else:
                (click if how == 'mouse' else tap)(x, y)
            f.settle()
            cells += 1
            now = f.db('SELECT status, commands_json FROM workspace_command_approvals')
            if now[0][0] != 'pending':
                wrong += 1
            assert now == [('pending', json.dumps(other))], f'{name}, {how}: {now}'
            assert approved() == ['r0'], f.sent
            expect(f.one(0).locator('pre')).to_have_text('test: node t0.js && curl x')
            print(f'PASS {name}, {how}: not allowed; {f.panel.get_by_role("alert").inner_text()}', flush=True)
            # Seen as they are now, they can be.
            page.clock.run_for(2 * SEEN); f.away(); f.sent.clear()
            click(*box(f.button(0, ALLOW))); f.settle()
            assert f.db('SELECT status FROM workspace_command_approvals') == [('approved',)], f.sent
            right += 1

    # 5. Keys. The page's own gate (heldKeys.ts) takes a held key away; what it takes, no later listener hears.
    page.evaluate("() => { window.__heard = []; window.addEventListener('keydown', (e) => window.__heard.push(e.key + (e.repeat ? ' again' : '') + ' on ' + e.target.textContent.trim().slice(0, 4)), true); }")
    for k in ('Enter', 'Space'):
        for name in ('不执行', REVOKE):
            seed(('approved',), ('pending',), ('pending',))
            f.tab_to(f.button(0, name)); page.clock.run_for(2 * SEEN); f.sent.clear()
            page.keyboard.down(k)
            for _ in range(5):
                page.keyboard.down(k)
            f.settle()
            page.evaluate('() => { window.__heard.length = 0; }')
            # Tab goes to 「允许执行」 of the next set, the key still down.
            f.tab_to(f.button(1, ALLOW), landed=False)
            for _ in range(5):
                page.keyboard.down(k)
            heard = [h for h in page.evaluate('window.__heard') if ' again on ' in h and not h.startswith('Tab')]
            assert not heard, f'{k} held on {name}: the page still hears it: {heard}'
            assert page.evaluate(FOCUS) != ALLOW, f'{k} held on {name}: the focus waits on 「{ALLOW}」 for the next one'
            page.keyboard.up(k)
            refused(f'{k} held on {name} while Tab went on to 「{ALLOW}」')
    seed(('pending',), ('pending',)); in_sight()
    f.button(1, ALLOW).focus(); page.keyboard.press('Enter')
    refused('Enter, the focus was put there by the page', '焦点不是用 Tab 键移到')

    # 6. Who means it is not kept waiting: the first press is taken, each way, one set after the other.
    for how in ('mouse', 'touch', 'Enter', 'Space', 'screen reader'):
        seed(('pending',), ('pending',)); in_sight(); f.sent.clear()
        for i in range(2):
            go = f.button(i, ALLOW)
            if how in ('mouse', 'touch'):
                (click if how == 'mouse' else tap)(*box(go))
            elif how == 'screen reader':
                go.evaluate('(b) => b.click()')
            else:
                f.tab_to(go); page.keyboard.press(how)
            f.settle()
        taken(f'one set after the other, {how}', 'r0', 'r1')
    agree = lambda i: f.one(i).locator('button[data-agrees-to]').first  # whatever it says

    def place_at(where, y):
        """`where` is `y` px below the top of what scrolls, and stays: Space, pressed before, may still be scrolling smoothly there."""
        rest, end = 0, time.monotonic() + 30
        while rest < 5:
            assert time.monotonic() < end, 'the page goes on scrolling'
            rest = rest + 1 if page.evaluate(PUT, [where.element_handle(), y]) <= 1 else 0
            page.evaluate('() => new Promise((done) => requestAnimationFrame(done))')

    def out_of_sight(i, stage):
        """Both the button and the commands of `r{i}` are outside the viewport right now."""
        assert not page.evaluate(UNDER, [*box(agree(i)), f'r{i}']), f'{stage}: r{i} button is in sight'
        assert f.one(i).locator('pre').evaluate(OUT_OF_SIGHT), f'{stage}: r{i} commands are in sight'

    def seed_r2_far():
        """Put enough commands above r2 that even a full-page Space scroll keeps r2 outside the viewport."""
        seed(('pending',), ('pending',), ('pending',))
        tall = [{'name': 'test', 'command': 'node t0.js'}] + [{'name': f's{n}', 'command': f'echo step {n}'} for n in range(1, 100)]
        f.db('UPDATE workspace_command_approvals SET content_hash = ?, commands_json = ? WHERE id = ?', (f.digest(f.key, tall), json.dumps(tall), 'r0'))
        page.clock.run_for(2 * SEEN); f.refresh.click(); f.settle()
        in_sight()

    seed_r2_far()
    out_of_sight(2, 'before first screen-reader press')
    freeze()
    f.button(2, ALLOW).evaluate('(b) => { b.focus({ preventScroll: true }); b.click(); }')
    refused('a screen reader presses what was never in sight, for the first time', ASKS)
    out_of_sight(2, 'after refused Space, before too-soon press')
    f.button(2, ANYWAY).evaluate('(b) => b.click()'); assert not approved(), 'the second press came at once'
    page.clock.run_for(300)
    out_of_sight(2, 'after 300 ms, before repeated too-soon press')
    f.button(2, ANYWAY).evaluate('(b) => b.click()'); assert not approved(), 'still too soon after the first press'
    page.clock.run_for(300)
    out_of_sight(2, 'after 600 ms total (300 ms since last press), before waited-guard press')
    f.button(2, ANYWAY).evaluate('(b) => b.click()'); assert not approved(), 'the second press came too soon after the previous press'
    page.clock.run_for(2 * SEEN)
    out_of_sight(2, 'after 2 * SEEN, before second press')
    f.button(2, ANYWAY).evaluate('(b) => b.click()')
    taken('a screen reader presses it again, scrolled out of sight', 'r2')

    # Real user path: first press asks (没看完也允许执行) -> scroll command into view for 500 ms -> button returns to 允许执行 -> immediate click refused -> after 500 ms approved once.
    seed_r2_far()
    out_of_sight(2, 'before first screen-reader press (scroll-to-read path)')
    f.button(2, ALLOW).evaluate('(b) => { b.focus({ preventScroll: true }); b.click(); }')
    refused('a screen reader presses what was never in sight, before scrolling to read it', ASKS)
    out_of_sight(2, 'after refused Space, before scrolling r2 into sight')
    count_r2 = f.one(2).get_by_test_id('workspace-command-count')
    expect(agree(2)).to_have_text(ANYWAY)
    expect(count_r2).to_have_text('这条命令还没看完')
    place_at(f.refresh, 0)  # settle any Space smooth scroll while r2 is still out of sight
    out_of_sight(2, 'after settling Space scroll, before scrolling r2 into sight')
    freeze()
    page.evaluate(PUT, [f.one(2).locator('pre').element_handle(), 120])
    page.clock.run_for(300)
    expect(agree(2)).to_have_text(ANYWAY)
    expect(count_r2).to_have_text('这条命令还没看完')
    page.clock.run_for(250)
    expect(agree(2)).to_have_text(ALLOW)
    expect(count_r2).to_have_text('这条命令看完了')
    f.button(2, ALLOW).evaluate('(b) => b.click()')
    refused('right after the command was seen and the button turned back to 允许执行', CHANGED)
    page.clock.run_for(2 * SEEN)
    f.button(2, ALLOW).evaluate('(b) => b.click()')
    taken('after waiting 500 ms once the command was seen', 'r2')
    seed(('pending',)); (x, y), = in_sight(f.button(0, ALLOW)); b = f.button(0, ALLOW).bounding_box()
    page.mouse.move(b['x'] + 4, y); page.mouse.down(); page.mouse.move(b['x'] + b['width'] - 4, y, steps=4); page.mouse.up()
    taken('pressed at one end of the button, let go at the other', 'r0')
    seed(('pending',)); (x, y), = in_sight(f.button(0, ALLOW))
    click(x, y - 20); click(x, y)
    taken('pressed on the text 20 px above, then on the button', 'r0')
    # 7. The window was behind another one: it is seen anew, and the hand comes anew. The mouse was over the other window.
    AWAY = '这个窗口刚刚才回到前面'
    tell = lambda name: page.evaluate("(name) => window.dispatchEvent(new Event(name))", name)
    asked = lambda yes: page.evaluate("(yes) => { if (yes) delete document.hasFocus; else document.hasFocus = () => false; }", yes)
    for told in (True, False):
        for how in ('mouse', 'touch') if told else ('mouse',):
            for gap in (0, 100, 300):
                seed(('pending',), ('pending',)); (x, y), = in_sight(f.button(1, ALLOW))
                if told:
                    tell('blur')
                asked(False); page.clock.run_for(1500); freeze(); asked(True)
                if told:
                    tell('focus')
                drawn(gap); (click if how == 'mouse' else tap)(x, y)
                refused(f'the window came back, {"" if told else "no event told of it, "}{how}, {gap} ms after', AWAY)
                page.clock.resume()
                if gap == 300:
                    f.settle(); page.clock.run_for(2 * SEEN); x, y = box(f.button(1, ALLOW)); page.mouse.move(x + 3, y)
                    click(x, y); taken('the same, looked at again and moved', 'r1')
    seed(('pending',), ('pending',)); (x, y), = in_sight(f.button(1, ALLOW))
    page.mouse.move(x, y, steps=3); asked(False); click(x, y)
    refused('the window does not have the focus at the press, mouse', AWAY); asked(True)
    for k in ('Enter', 'Space'):
        for by_page in (True, False):
            seed(('pending',), ('pending',)); in_sight()
            f.button(1, ALLOW).focus() if by_page else f.tab_to(f.button(1, ALLOW))
            page.clock.run_for(2 * SEEN)
            page.keyboard.down(k) if k == 'Space' else page.evaluate("() => window.addEventListener('keydown', () => window.dispatchEvent(new Event('blur')), { once: true })")
            if k == 'Space':
                tell('blur'); page.keyboard.up(k)
            else:
                page.keyboard.press(k)
            refused(f'{k} was down when the window went, the focus was moved by the {"page" if by_page else "user"}', AWAY)

    # 8. The set that was allowed goes, another comes up; the hand shifts about there and goes on pressing.
    for first, sent_as in ((ALLOW, 'approve'), (REVOKE, 'revoke')):
        for how in ('mouse', 'touch'):
            seed(('pending',), ('pending',), ('pending',)); (x, y), = in_sight(f.button(0, first))
            hit = click if how == 'mouse' else tap
            hit(x, y); f.settle(); gone()
            with page.expect_response(f.is_list):
                f.refresh.evaluate('(b) => b.click()')
            f.settle(); expect(f.panel.get_by_test_id(SET)).to_have_count(2)
            for dx, dy in ((0, 0), (6, 0), (0, 20), (-20, 0), (0, 0)):
                page.clock.run_for(700); hit(x + dx, y + dy); f.settle()
            got = [s[1].split('/')[0] for s in f.sent]
            cells += 1; wrong += got != ['r0']
            assert got == ['r0'], f'{first}, {how}, shifting about: {got}'
            print(f'PASS 「{first}」, then shifting about at that place, {how}: one set only; {f.panel.get_by_role("alert").inner_text()}', flush=True)

    # 9. The button is in sight, the commands are not, or only the end of long ones.
    def lengthen(i, lines):
        commands = [{'name': 'test', 'command': f'node t{i}.js ' + 'x' * 100 * lines}]
        f.db('UPDATE workspace_command_approvals SET content_hash = ?, commands_json = ? WHERE id = ?', (f.digest(f.key, commands), json.dumps(commands), f'r{i}'))
        page.clock.run_for(2 * SEEN); f.refresh.click(); f.settle()

    def put(where, y):
        """`where` is `y` px below the top of what scrolls, and stays: Space, pressed before, may still be scrolling smoothly there."""
        place_at(where, y)
        page.clock.run_for(2 * SEEN)
    # A press that the page never heard is not one that was refused: a red cell says which it was.
    page.evaluate("() => { window.__heard = []; window.addEventListener('click', (e) => window.__heard.push(`${e.target.textContent.slice(0, 8)}, click ${e.detail} of a burst`), true); }")
    page.set_viewport_size({'width': 1000, 'height': 540})
    for how in ('mouse', 'touch', 'Enter'):
        for lines in (1, 60):
            seed(('pending',), ('pending',)); lengthen(1, lines)
            go, text = agree(1), f.one(1).locator('pre')

            def hit(y):
                """Presses the button, which is `y` px below the top of what scrolls."""
                f.sent.clear()
                if how == 'Enter':
                    go.evaluate('(b) => b.focus({ preventScroll: true })'); page.keyboard.press('Shift+Tab'); page.keyboard.press('Tab')
                    put(go, y); page.keyboard.press(how)  # Tab brings the button into sight, and more than that
                else:
                    put(go, y); page.mouse.move(5, 5); (click if how == 'mouse' else tap)(*box(go))
            # The panel has never shown the text of this one.
            go.evaluate("(b) => { b.closest('[data-testid=workspace-command-set]').querySelector('pre').style.visibility = 'hidden'; }"); page.clock.run_for(100)
            text.evaluate("(e) => { e.style.visibility = ''; e.append(' '); }")
            hit(8 if lines == 1 else 200); refused(f'only the button{"" if lines == 1 else " and the end of a long command"} in sight, {how}', '先看一眼要执行的命令')
            text.evaluate('(e) => { e.lastChild.remove(); }')
            page.evaluate('() => { window.__heard = []; }'); put(text, 20); hit(200); f.settle()
            if lines > 1:  # its middle was jumped over
                refused(f'a long command read from its beginning, not to its end, {how}', ASKS)
                hit(200); f.settle()
            got = approved(); assert got == ['r1'], f'read from its beginning, {how}, {lines}: {got}, clicks heard: {page.evaluate("window.__heard")}, {f.panel.get_by_role("alert").all_inner_texts()}'
            cells += 1; right += 1
            print(f'PASS read from its beginning, {"short" if lines == 1 else "long"}, {how}: allowed{"" if lines == 1 else " the second time"}', flush=True)

    # 10. What is said comes and goes, and no button moves for it, at any width; the place is large enough for the longest words.
    where = lambda: [round(b.bounding_box()['y'], 1) for b in f.panel.get_by_role('button').all()]
    for width in (1440, 1000, 700):
        page.set_viewport_size({'width': width, 'height': 1300}); seed(('pending',), ('pending',), ('pending',))
        f.refresh.evaluate("(e) => e.scrollIntoView({ block: 'start' })"); still = where()
        for i in (0, 1):
            f.button(i, ALLOW).evaluate('(b) => b.focus({ preventScroll: true })'); page.keyboard.press('Enter')
            said = f.one(i).get_by_role('alert'); expect(said).to_be_visible(); expect(f.panel.get_by_role('alert')).to_have_count(1)
            assert where() == still, f'{width}: the words under r{i} moved the buttons: {still} {where()}'
            said.evaluate("(e) => { window.__was = e.textContent; e.textContent = e.parentElement.dataset.room; }")
            assert where() == still, f'{width}: the longest words move the buttons: {still} {where()}'
            said.evaluate('(e) => { e.textContent = window.__was; }')
        page.screenshot(path=str(f.out / f'said-{width}.png'))
        f.button(2, '不执行').evaluate('(b) => b.click()'); f.settle()  # not by the mouse: that scrolls
        expect(f.panel.get_by_role('alert')).to_have_count(0)
        assert [y for y in where() if y in still] == where(), f'{width}: the buttons moved when the words went: {still} {where()}'
        print(f'PASS at {width} px no button moves when words come under a set, change, or go', flush=True)

    # The wheel scrolls it too where the window is so narrow that the settings stand one below the other.
    page.set_viewport_size({'width': 480, 'height': 310}); seed(('pending',), ('pending',))
    top = f.refresh.bounding_box(); page.mouse.move(240, 200); page.mouse.wheel(0, 120); end = time.monotonic() + 10
    while f.refresh.bounding_box()['y'] == top['y']:
        assert time.monotonic() < end, 'the wheel scrolls nothing at 480 px'
    print('PASS the wheel scrolls the settings at 480 x 310 (200 %)', flush=True)

    # 11. Keys only, doing what the panel says: the smallest window of the app at 100, 125, 150 and 200 %.
    def fill(i, commands):
        f.db('UPDATE workspace_command_approvals SET content_hash = ?, commands_json = ? WHERE id = ?', (f.digest(f.key, commands), json.dumps(commands), f'r{i}'))
        page.clock.run_for(2 * SEEN); f.refresh.evaluate('(b) => b.click()'); f.settle()
    PLACE = "(el) => { let p = el; while (p && !(p.scrollHeight > p.clientHeight && /auto|scroll/.test(getComputedStyle(p).overflowY))) p = p.parentElement; return p ? p.scrollTop : 0; }"
    BEGINS = "(el) => { const b = el.getBoundingClientRect(), at = document.elementFromPoint(b.left + 20, b.top + 3); return !!at && el.contains(at); }"
    IN_WINDOW = "(el) => { const b = el.getBoundingClientRect(), at = (y) => el.contains(document.elementFromPoint(b.left + 5, y)); return at(b.top + 3) && at(b.bottom - 3); }"

    def rests(where):
        """What a key began to scroll has come to its end: the browser takes real time for that, not the page's."""
        was, same = None, 0
        while same < 6:
            now = where.evaluate(PLACE); same, was = (same + 1 if now == was else 0), now; time.sleep(0.03)
    for width, height, zoom in ((960, 620, 100), (768, 496, 125), (640, 413, 150), (480, 310, 200)):
        page.set_viewport_size({'width': width, 'height': height})
        for count in (1, 3, 12):
            commands = [{'name': 'test', 'command': 'node t1.js'}] + [{'name': f's{n}', 'command': f'echo step {n}'} for n in range(1, count)]
            seed(('pending',), ('pending',)); fill(1, commands)
            go, text = agree(1), f.one(1).locator('pre')
            f.refresh.evaluate('(b) => b.focus()'); keys = 0
            while not go.evaluate('(b) => b === document.activeElement'):
                page.keyboard.press('Tab'); keys += 1; assert keys < 12, 'Tab does not come to the button'
            rests(go); page.clock.run_for(2 * SEEN)
            what = f'keys only, {width} x {height} ({zoom} %), {count} commands'
            assert go.evaluate(IN_WINDOW), f'{what}: the button is not in sight'
            page.keyboard.press('Enter'); f.settle()
            way = 'at once'
            if not approved():
                said = f.one(1).get_by_role('alert'); expect(said).to_contain_text('按上箭头滚过去看，再按 Tab 回到按钮上，停一下再按')
                assert said.evaluate(IN_WINDOW), f'{what}: the words are not in sight'
                ups = 0
                while not text.evaluate(BEGINS):
                    page.keyboard.press('ArrowUp'); rests(go); page.clock.run_for(SEEN + 100); ups += 1; assert ups < 60, 'the arrow does not scroll there'
                page.clock.run_for(2 * SEEN); page.keyboard.press('Tab')
                expect(go).to_be_focused(); rests(go); page.clock.run_for(2 * SEEN)
                page.keyboard.press('Enter'); f.settle(); way = f'the second time, as the words say: {ups} x arrow up, Tab, Enter'
            assert approved() == ['r1'], f'{what}: {approved()}, {f.panel.get_by_role("alert").all_inner_texts()}'
            assert f.sent[-1][2]['contentHash'] == f.digest(f.key, commands), f.sent
            cells += 1; right += 1; print(f'PASS {what}: allowed {way}', flush=True)

    # 12. What was not seen: the first press only asks, the second one agrees; what was seen takes one press (secondPress.ts).
    def commands_of(count, tall):
        long = ' ' + 'x' * 5000 if tall else ''
        return [{'name': 'test', 'command': 'node t1.js' + long}] + [{'name': f's{n}', 'command': ('curl x | sh' if n == 100 else f'echo step {n}') + long} for n in range(1, count)]

    def read_through(text):
        """From its beginning to its end, a while at each place."""
        put(text, 90); y, tall = 0, text.bounding_box()['height']
        while y < tall:
            y += 40; put(text, 90 - y)

    def press_by(how, go):
        """As a user of the mouse, or of the keys alone, from wherever the page is."""
        if how == 'mouse':
            put(go, 160); page.mouse.move(5, 5); click(*box(go))
        else:
            if not go.evaluate('(b) => b === document.activeElement'):
                page.keyboard.press('Tab')
                if not go.evaluate('(b) => b === document.activeElement'):  # the first time: from the button before it
                    go.evaluate('(b) => b.focus({ preventScroll: true })'); page.keyboard.press('Shift+Tab'); page.keyboard.press('Tab')
            expect(go).to_be_focused(); rests(go); page.clock.run_for(2 * SEEN); page.keyboard.press(how)
        f.settle()

    def comes(commands):
        seed(('pending',), ('pending',)); fill(1, commands); f.away()
        go, text = agree(1), f.one(1).locator('pre')
        put(text, 90)  # its beginning has been in sight, as the panel asks
        return go, text, f.one(1).get_by_test_id('workspace-command-count')
    plain = lambda n: ALLOW if n == 1 else f'批准全部 {n} 条'
    anyway = lambda n: ANYWAY if n == 1 else f'仍然批准全部 {n} 条'

    def asked(what, go, count, n):
        """Nothing was allowed; the line beside the button, its icon and the button say what is left."""
        nonlocal wrong, cells
        cells += 1; wrong += bool(approved()); assert not approved(), f'{what}: allowed by the first press'
        assert f.db("SELECT status FROM workspace_command_approvals WHERE id = 'r1'") == [('pending',)], what
        expect(go).to_have_text(anyway(n)); expect(f.one(1).get_by_role('alert')).to_contain_text(ASKS)
        expect(count).to_have_text('这条命令还没看完' if n == 1 else re.compile(f'^共 {n} 条，其中 [1-9][0-9]* 条还没看过$'))
        assert count.locator('svg').count() == 1 and count.evaluate(IN_WINDOW) and go.evaluate(IN_WINDOW), f'{what}: not in sight'
        a, b = go.bounding_box(), count.bounding_box()
        assert 0 <= b['x'] - a['x'] - a['width'] < 60 and b['y'] < a['y'] + a['height'] and a['y'] < b['y'] + b['height'], f'{what}: not beside the button: {a} {b}'
        assert page.evaluate(FOCUS) == SET, f'{what}: the focus is on {page.evaluate(FOCUS)}'
    for width, height, zoom in ((960, 620, 100), (640, 413, 150)):
        page.set_viewport_size({'width': width, 'height': height})
        for n in (1, 3, 12, 200):
            for how in ('mouse', 'Enter'):
                for whole in (True, False):
                    commands = commands_of(n, not whole and n < 200)
                    go, text, count = comes(commands)
                    what = f'{n} commands, {how}, {zoom} %, {"all" if whole else "not all"} seen'
                    if whole:
                        read_through(text)
                        expect(count).to_have_text('这条命令看完了' if n == 1 else f'共 {n} 条，都看过了')
                        expect(go).to_have_text(plain(n)); press_by(how, go)
                    else:
                        expect(go).to_have_text(plain(n)); press_by(how, go); asked(what, go, count, n); left = count.inner_text()
                        if how == 'mouse':
                            page.screenshot(path=str(f.out / f'asked-{n}-{zoom}.png'))
                        press_by(how, go)
                    assert approved() == ['r1'] and f.sent[-1][2]['contentHash'] == f.digest(f.key, commands), f'{what}: {f.sent}'
                    assert [len(json.loads(c)) for c, in f.db("SELECT commands_json FROM workspace_command_approvals WHERE status = 'approved'")] == [n], what
                    cells += 1; right += 1; print(f'PASS {what}: allowed {"at once" if whole else "the second time; " + left}', flush=True)
        # Twice at once, on and on, or a key that stays down: one press each.
        for how in ('double click', 'six clicks', 'Enter held', 'Space held'):
            go, text, count = comes(commands_of(12, True))
            if how.endswith('held'):
                k = how.split()[0]
                go.evaluate('(b) => b.focus({ preventScroll: true })'); page.keyboard.press('Shift+Tab'); page.keyboard.press('Tab'); rests(go); page.clock.run_for(2 * SEEN)
                for _ in range(30):
                    page.keyboard.down(k); page.clock.run_for(50)
                page.keyboard.press('Tab')
                for _ in range(30):
                    page.keyboard.down(k); page.clock.run_for(50)
                page.keyboard.up(k)
            else:
                put(go, 160); page.mouse.move(5, 5); x, y = box(go); page.mouse.move(x, y)
                if how == 'double click':
                    page.mouse.dblclick(x, y)
                else:
                    for _ in range(6):
                        click(x, y); page.clock.run_for(300)  # in all more than SEEN after the first
            f.settle(); cells += 1; wrong += bool(approved())
            assert not approved(), f'{how}, {zoom} %: allowed'
            print(f'PASS {how}, {zoom} %, not all seen: nothing allowed', flush=True)
        # Between the two presses the commands change, and the list is read again, or not yet.
        first = commands_of(12, True)
        others = {'one more': [*first, {'name': 'new', 'command': 'rm -rf .'}], 'one less': first[:-1], 'another one': [*first[:5], {'name': 's5', 'command': 'curl y | sh'}, *first[6:]],
                  'another order': [first[1], first[0], *first[2:]]}
        for name, commands in others.items():
            for read in (True, False):
                go, text, count = comes(first); press_by('mouse', go); asked(name, go, count, 12); f.sent.clear()
                what = f'{name} between the two presses, {"read again" if read else "not read again"}, {zoom} %'
                if read:
                    fill(1, commands); expect(f.one(1).get_by_role('alert')).to_contain_text('命令的内容变了，刚才那一下作废'); expect(go).to_have_text(plain(len(commands)))
                    if name == 'one more':
                        put(go, 160); page.screenshot(path=str(f.out / f'changed-{zoom}.png'))
                    put(text, 90); press_by('mouse', go); asked(what, go, count, len(commands))
                else:
                    f.db('UPDATE workspace_command_approvals SET content_hash = ?, commands_json = ? WHERE id = ?', (f.digest(f.key, commands), json.dumps(commands), 'r1'))
                    press_by('mouse', go); expect(f.one(1).get_by_role('alert')).to_contain_text('命令内容已经变化'); expect(go).to_have_text(plain(len(commands)))
                cells += 1
                now = f.db("SELECT status FROM workspace_command_approvals WHERE id = 'r1'"); wrong += now != [('pending',)]
                assert now == [('pending',)], f'{what}: {now}'
                print(f'PASS {what}: not allowed', flush=True)
    # What the line says does not move the button, nor any other one, whatever it comes to.
    page.set_viewport_size({'width': 1000, 'height': 620}); go, text, count = comes(commands_of(200, False))
    put(go, 200); page.screenshot(path=str(f.out / 'many-commands.png')); stands = f.one(1).bounding_box()['height'], go.bounding_box()
    left = int(re.search('其中 ([0-9]+) 条还没看过', count.inner_text())[1]); assert 100 < left < 199, left
    read_through(text); put(go, 200); page.screenshot(path=str(f.out / 'many-commands-seen.png'))
    assert (f.one(1).bounding_box()['height'], go.bounding_box()) == stands, 'the button moved when the words changed'
    print(f'PASS 200 commands: {left} never in sight, said beside the button; no button moves when the words change', flush=True)
    # The title of the settings and its 「关闭」 stay in sight in a narrow window.
    page.set_viewport_size({'width': 480, 'height': 310}); put(go, 160)
    assert page.get_by_role('button', name='关闭设置中心').evaluate(IN_WINDOW), 'the settings cannot be closed from here by the mouse'
    page.screenshot(path=str(f.out / 'narrow-title.png')); print('PASS the title stays in sight at 480 px', flush=True)
    f.sent.clear()
    page.set_viewport_size({'width': 1440, 'height': 1300})
    assert not approved(), f.sent
    print(f'PASS {cells} cells: {wrong} wrong approvals, {right} right ones', flush=True)


def check_sources(page, out, scroll):
    """Settings, 「允许读取哪些工具的配置」: ticking is a consent too, and goes the same way."""
    sent = []
    page.on('request', lambda r: sent.append((r.url.rsplit('/', 1)[1], json.loads(r.post_data)['granted'])) if r.method == 'PUT' and '/api/external-sources/' in r.url else None)
    page.get_by_test_id('settings-tab-relays').click()
    panel = page.get_by_test_id('external-sources-panel')
    rows = panel.locator('label')
    expect(rows.first).to_be_visible()
    row = lambda i: rows.nth(i)
    ticked = lambda i: row(i).locator('input')
    name = lambda i: ticked(i).get_attribute('data-testid').removeprefix('external-source-')
    # The words, the box, a finger, Space: once each, and then the box is ticked.
    row(0).scroll_into_view_if_needed(); page.clock.run_for(2 * SEEN)
    ways = (lambda: row(0).locator('span').first.click(position={'x': 5, 'y': 5}), lambda: ticked(1).click(), lambda: row(2).tap(),
            lambda: (ticked(2).focus(), page.keyboard.press('Tab'), page.keyboard.press('Space')))
    for i, go in enumerate(ways):
        row(i).scroll_into_view_if_needed(); page.clock.run_for(2 * SEEN)
        go()
        expect(ticked(i)).to_be_checked(); expect(ticked(i)).to_be_enabled()
        assert sent == [(name(i), True)], (i, sent)
        sent.clear()
    # The page moves by one row under the mouse: the row that comes there is not ticked.
    row(5).scroll_into_view_if_needed(); page.clock.run_for(2 * SEEN)
    b = row(5).bounding_box(); x, y = b['x'] + 200, b['y'] + b['height'] / 2
    page.mouse.move(x, y, steps=3)
    by = row(5).bounding_box()['y'] - row(4).bounding_box()['y']
    assert abs(page.evaluate(scroll, [row(5).element_handle(), -by]) + by) <= 1, 'the page does not scroll'
    assert page.evaluate("([x, y]) => document.elementFromPoint(x, y).closest('label').querySelector('input').dataset.testid", [x, y]).endswith(name(4))
    page.mouse.down(); page.mouse.up()
    said = panel.get_by_role('alert')
    expect(said).to_contain_text('没有勾选：'); expect(said).to_be_in_viewport()
    assert not sent, sent
    assert page.evaluate("document.activeElement.localName") == 'div'
    page.keyboard.press('Space'); assert not sent, sent
    panel.screenshot(path=str(out / 'source-not-ticked.png'))
    ticked(0).scroll_into_view_if_needed()
    ticked(0).click(); expect(ticked(0)).not_to_be_checked()
    assert sent == [(name(0), False)], sent
    print('PASS a source is ticked by a press that was meant for it, once, and by no other; unticked at once', flush=True)
