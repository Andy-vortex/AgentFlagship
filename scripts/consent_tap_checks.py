"""Presses on and on, in real time (CMD-UI-R6; components/secondPress.ts), for verify-consent-browser.py.

Only a page on the browser's own clock shows how it counts the taps of a finger (1, 2, 3, and then 1 again) and what time it
gives a press that the page hears late. What the page heard, and when, is read back: a round is judged by the times the
browser gave, never by how long this script meant to wait, so a slow machine makes no round fail. AF_TAP_ROUNDS: how many
rounds of each rhythm.
"""
import json
import os
import time
from playwright.sync_api import expect
from browser_session import wait_press_ready

SEEN, TAPS = 500, 9
ROUNDS = int(os.environ.get('AF_TAP_ROUNDS') or 3)
HEARD = """() => { window.heard = []; for (const type of ['pointerdown', 'pointerup', 'click'])
  addEventListener(type, (e) => window.heard.push([type, e.detail, e.timeStamp, performance.now()]), true); }"""
STALL = "([after, ms]) => { setTimeout(() => { const from = performance.now(); while (performance.now() - from < ms); }, after); }"
AT_START, IN_MIDDLE = "(e) => e.scrollIntoView({ block: 'start' })", "(e) => e.scrollIntoView({ block: 'center' })"
SCROLL_POS = """(el) => {
  let p = el;
  while (p && !(p.scrollHeight > p.clientHeight && /auto|scroll/.test(getComputedStyle(p).overflowY))) p = p.parentElement;
  return [p ? p.scrollTop : 0, window.scrollY];
}"""


def check_taps(f):
    """`f`: what verify-consent-browser.py has: open_page (a new page, connected, its clock the real one), db, digest, key."""
    page = f.open_page(HEARD)
    page.keyboard.press('Control+,')
    # 200 commands: only the last ones are in sight beside the button.
    commands = [{'name': 'test', 'command': 'node t1.js'}] + [{'name': f's{n}', 'command': f'echo step {n}'} for n in range(1, 200)]
    allow = page.get_by_test_id('workspace-command-set').locator('[data-agrees-read]')
    status = lambda: f.db('SELECT status FROM workspace_command_approvals')[0][0]

    def assert_still_scroll(step_name, fn):
        panel_before, win_before = allow.evaluate(SCROLL_POS)
        err = None
        try:
            fn()
        except Exception as exc:
            err = exc
        panel_after, win_after = allow.evaluate(SCROLL_POS)
        if (panel_after, win_after) != (panel_before, win_before):
            msg = (
                f'{step_name} scrolled the page: panel scrollTop {panel_before} -> {panel_after} '
                f'(delta {panel_after - panel_before}), window.scrollY {win_before} -> {win_after} '
                f'(delta {win_after - win_before})'
            )
            if err is not None:
                raise AssertionError(msg) from err
            raise AssertionError(msg)
        if err is not None:
            raise err

    def fresh():
        """The set waits, nobody has pressed anything here, and the button has been in sight for long enough."""
        f.db('DELETE FROM workspace_command_approvals')
        f.db('INSERT INTO workspace_command_approvals (id,workspace_key,content_hash,source,origin,commands_json,status,created_at) VALUES (?,?,?,?,?,?,?,?)',
             ('r1', f.key, f.digest(f.key, commands), 'package.json', 'package.json 里的 scripts', json.dumps(commands), 'pending', 1))
        page.get_by_test_id('settings-tab-cli').click(); expect(allow).to_have_count(0)
        page.get_by_test_id('settings-tab-routing').click(); expect(allow).to_have_text('批准全部 200 条')
        page.locator('[data-agreed-text]').evaluate(AT_START)
        assert_still_scroll(
            'wait_press_ready(require_open=False, require_beginning=True)',
            lambda: wait_press_ready(page, allow, require_open=False, require_beginning=True),
        )
        allow.evaluate(IN_MIDDLE)
        assert_still_scroll(
            'wait_press_ready(require_open=True, require_beginning=False)',
            lambda: wait_press_ready(page, allow, require_open=True, require_beginning=False),
        )
        box = allow.bounding_box(); page.evaluate('() => { window.heard = []; }')
        return box['x'] + box['width'] / 2, box['y'] + box['height'] / 2

    def click(x, y):
        """One the browser takes for a new one each time, as after moving a little."""
        page.mouse.down(click_count=1); page.mouse.up(click_count=1)

    def presses():
        """Of each press since `fresh`: when it was made, and how long after the last one had ended."""
        ends, made = None, []
        for type_, _, at, _ in page.evaluate('() => window.heard'):
            if type_ == 'pointerdown':
                made.append((at, None if ends is None else at - ends))
            else:
                ends = at
        return made

    def stops(x, y, hit, what):
        """Whoever stops, and then presses, is taken the first time."""
        page.wait_for_timeout(SEEN + 250); hit(x, y)
        expect(allow).to_have_count(0); assert status() == 'approved', what

    wrong = right = 0
    # Chromium counts the taps from 1 again after three; with the mouse every press here is a new one.
    for how, every in (('touch', 190), ('touch', 250), ('touch', 350), ('mouse', 330)):
        done = tries = again = 0
        while done < ROUNDS:
            tries += 1; assert tries <= 4 * ROUNDS + 8, f'{how}, {every} ms: this machine does not press that fast'
            x, y = fresh(); hit = page.touchscreen.tap if how == 'touch' else click
            if how == 'mouse':
                page.mouse.move(x - 40, y - 30); page.mouse.move(x, y, steps=5)
            start = time.monotonic()
            for n in range(TAPS):
                page.wait_for_timeout(max(0, 1000 * (start - time.monotonic()) + n * every)); hit(x, y)
            page.wait_for_timeout(150)
            made = presses(); allowed = status() == 'approved'
            if len(made) != TAPS or any(gap >= SEEN for _, gap in made[1:]):
                continue  # The hand did stop: that says nothing of pressing on and on.
            done += 1; wrong += allowed
            assert not allowed, f'{how}, every {every} ms, round {done}: allowed by pressing on and on; {page.evaluate("() => window.heard")}'
            first = [c for c in page.evaluate('() => window.heard') if c[0] == 'click' and c[1] == 1]
            again += any(at - made[0][0] >= SEEN for _, _, at, _ in first)
            stops(x, y, hit, f'{how}, every {every} ms: not taken after a stop'); right += 1
        # Else oneClick.ts took all of them away, and there was nothing to refuse here.
        assert again, f'{how}, every {every} ms: no later press was counted as a first one'
        print(f'PASS {how}, {TAPS} presses every {every} ms, {done} rounds ({again} with a press that the browser counts as a first one more than {SEEN} ms after the first): nothing allowed; after a stop, the first time', flush=True)

    # The page stands still between the two presses and hears the second one late.
    for stall, wait, then in ((700, 430, 'pending'), (1100, 900, 'approved')):
        for _ in range(12):
            x, y = fresh(); page.touchscreen.tap(x, y); expect(allow).to_have_text('仍然批准全部 200 条')
            start = page.evaluate('() => [performance.now(), window.heard[0][2]]')
            page.evaluate(STALL, [100, stall]); page.wait_for_timeout(max(0, wait - (start[0] - start[1]))); page.touchscreen.tap(x, y); page.wait_for_timeout(300)
            heard = [h for h in page.evaluate('() => window.heard') if h[0] == 'pointerdown']
            made, came = heard[1][2] - heard[0][2], heard[1][3] - heard[0][3]
            if came >= SEEN + 150 and (made < SEEN - 10 if then == 'pending' else made >= SEEN + 250):
                break
        else:
            raise AssertionError(f'no press came late enough: made {made} ms after the first, heard {came} ms after it')
        wrong += then == 'pending' != status(); assert status() == then, f'made {made:.0f} ms after the first, heard {came:.0f} ms after it: {status()}'
        right += then == 'approved'
        print(f'PASS the page stands still: a press made {made:.0f} ms after the first and heard {came:.0f} ms after it: {then}', flush=True)
    print(f'PASS presses in real time: {wrong} wrong approvals, {right} right ones', flush=True)
    page.close()
