"""A key that is still down when a dialog closes presses nothing where the focus goes back to (block DM1).

check_held_keys(browser, start, out) opens the page on the fixture with a plan of two tasks that waits for its answer, so
that 「确认方案，立即派发」 is really there; no plan is ever sent off (the request is stopped and counted). For Enter and for
Space, with repeats that say so and repeats that do not, it holds a key while the settings, the command palette and the
overview of the projects (the browser's own <dialog>) close, and counts what was pressed. A key is held by so many keydowns,
one for each time the page draws; no clock is read.
"""
import re
from browser_session import press_agrees_key
from playwright.sync_api import expect

TIMES = 12  # keydowns of a key that is held, after the focus is where it goes
KEYS = {'Enter': dict(key='Enter', code='Enter', windowsVirtualKeyCode=13, text='\r'),
        'Space': dict(key=' ', code='Space', windowsVirtualKeyCode=32, text=' '),
        'Escape': dict(key='Escape', code='Escape', windowsVirtualKeyCode=27),
        # Only for shortcuts: they write nothing.
        'K': dict(key='k', code='KeyK', windowsVirtualKeyCode=75),
        'N': dict(key='N', code='KeyN', windowsVirtualKeyCode=78)}
# Every click the page gets, by the words on its button.
CLICKS = """window.__pressed = []; window.addEventListener('click', (e) => { const b = e.target.closest?.('button, a, summary');
  window.__pressed.push(b ? b.dataset.testid || b.ariaLabel || b.textContent.trim() : e.target.tagName); }, true);"""
APPROVE = '确认方案，立即派发'


class Keyboard:
    def __init__(self, page):
        self.page, self.cdp = page, page.context.new_cdp_session(page)
        self.modifiers = 0  # 2: with Ctrl, 10: with Ctrl and Shift

    def frames(self, n=2):
        self.page.evaluate('async (n) => { while (n-- > 0) await new Promise((r) => requestAnimationFrame(r)); }', n)

    def down(self, key, repeat=False):
        self.cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', **KEYS[key], 'autoRepeat': repeat, 'modifiers': self.modifiers})
        self.frames()

    def keep(self, key, says_so, times=TIMES):
        for _ in range(times):
            self.down(key, says_so)

    def up(self, key):
        self.cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', **{k: v for k, v in KEYS[key].items() if k != 'text'}, 'modifiers': self.modifiers})
        self.frames()

    def tap(self, key):
        self.down(key)
        self.up(key)

    def pressed(self):
        """What was pressed since it was asked last."""
        return self.page.evaluate('() => window.__pressed.splice(0)')


def held_keys(page, sent):
    keys, tid = Keyboard(page), page.get_by_test_id
    approve, composer = page.get_by_role('button', name=re.compile(APPROVE)), tid('composer-textarea')
    settings = page.get_by_role('button', name='关闭设置中心')
    palette, overview = tid('global-command-palette'), tid('project-dialog')

    def closed(back):
        expect(page.locator('[data-dialog-panel]')).to_have_count(0)
        expect(back).to_be_focused()

    def open_settings(back):
        expect(page.locator('[data-dialog-panel]')).to_have_count(0)
        back.focus()
        page.keyboard.press('Control+,')
        expect(settings).to_be_visible()
        settings.focus()
        keys.pressed()

    def nothing(what, but=()):
        got = keys.pressed()
        assert got == list(but) and not sent, (what, 'pressed', got, 'sent', sent)

    def once(key, what):
        """Let go and pressed again on 确认方案, it counts: once."""
        press_agrees_key(page, approve, ' ' if key == 'Space' else key)
        got = keys.pressed()
        assert len(got) == 1 and APPROVE in got[0], (what, 'pressed again', got)
        expect(approve).to_be_enabled()  # it is not while the plan is on its way
        assert len(sent) == 1, (what, 'pressed again, sent', sent)
        sent.clear()

    expect(approve).to_be_enabled()
    expect(composer).to_be_enabled()
    for says_so in (True, False):
        how = 'repeats that say so' if says_so else 'repeats that do not say so'
        # Enter closes the settings; Space, which presses only when it comes up, is down while the mouse closes them.
        for key in ('Enter', 'Space'):
            what = f'{key} held while the settings close, {how}'
            open_settings(approve)
            keys.down(key)
            if key == 'Space':
                settings.click()
            closed(approve)
            keys.keep(key, says_so)
            keys.up(key)
            nothing(what, ['关闭设置中心'])
            once(key, what)
        # The palette runs a command that closes it.
        what = f'Enter held on a command of the palette, {how}'
        approve.focus()
        page.keyboard.press('Control+K')
        page.keyboard.type('换外观')
        expect(palette.get_by_role('option')).to_have_count(1)
        keys.pressed()
        keys.down('Enter')
        closed(approve)
        keys.keep('Enter', says_so)
        keys.up('Enter')
        nothing(what)
        once('Enter', what)
        # The focus goes back to a text field.
        for key, typed in (('Enter', '\n'), ('Space', ' ')):
            what = f'{key} held, back to the message box, {how}'
            composer.fill('草稿')
            open_settings(composer)
            keys.down(key)
            if key == 'Space':
                settings.click()
            closed(composer)
            keys.keep(key, says_so)
            keys.up(key)
            nothing(what, ['关闭设置中心'])
            assert composer.input_value() == '草稿', (what, composer.input_value())
            keys.tap(key)
            assert composer.input_value() == '草稿' + typed, (what, 'pressed again', composer.input_value())
            keys.down(key)
            keys.keep(key, says_so, 2)
            keys.up(key)
            assert composer.input_value() == '草稿' + typed * 4, (what, 'held in the box itself', composer.input_value())
            composer.fill('')
        # Escape closes one layer: the 3D office under the settings stays.
        what = f'Escape held, {how}'
        tid('view-tab-3d').click()
        expect(tid('office3d')).to_be_visible(timeout=20000)
        open_settings(tid('view-tab-3d'))
        keys.down('Escape')
        closed(tid('view-tab-3d'))
        keys.keep('Escape', says_so)
        keys.up('Escape')
        nothing(what)
        expect(tid('office3d')).to_be_visible()
        keys.tap('Escape')
        expect(tid('office3d')).to_have_count(0)
        # The browser's own <dialog>: the key that opens it does not close it at once, nor the one that closes it open it.
        for key in ('Enter', 'Space'):
            what = f'{key} held on 所有项目, {how}'
            tid('project-overview').focus()
            keys.pressed()
            keys.down(key)
            if key == 'Enter':
                expect(overview).to_be_visible()
            keys.keep(key, says_so)
            keys.up(key)
            assert keys.pressed() == ['project-overview'] and overview.is_visible(), what
            overview.get_by_role('button', name='关闭总览').focus()
            keys.down(key)
            keys.keep(key, says_so)
            keys.up(key)
            assert keys.pressed() == ['关闭总览'] and not overview.is_visible(), (what, 'then on 关闭总览')
        print('PASS held keys:', how, flush=True)
    # Closed with the mouse, with no key down: the very next press counts.
    for key in ('Enter', 'Space'):
        open_settings(approve)
        settings.click()
        closed(approve)
        nothing('closed with the mouse', ['关闭设置中心'])
        once(key, f'{key}, the first one after the mouse closed the settings')
    print('PASS held keys: the first press after the mouse', flush=True)


def check_held_keys(browser, start, out):
    """`start` runs the fixture kernel for a scenario and gives its address and what connects a page to it."""
    with start('ADVICE') as (url, connect):
        page = browser.new_page(viewport={'width': 1440, 'height': 960}, locale='zh-CN', reduced_motion='reduce')
        page.set_default_timeout(12000)
        errors, sent = [], []
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.add_init_script(CLICKS)

        def decides(request):
            return request.method != 'GET' and any(x in request.url for x in ('/approve', '/confirm', '/revise', '/cancel', '/merge'))
        page.on('request', lambda r: sent.append(r.url.split('?')[0]) if decides(r) else None)
        page.route('**/*', lambda r: r.abort() if decides(r.request) or not r.request.url.startswith(url) else r.continue_())
        try:
            page.goto(url, wait_until='domcontentloaded')
            connect(page)
            page.locator('[data-kernel-status=connected]').wait_for()
            held_keys(page, sent)
            assert not errors, errors
        except Exception:
            page.screenshot(path=str(out / 'held-keys-failed.png'))
            raise
        finally:
            page.close()
