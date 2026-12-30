"""The shop of the small world, checked in a real page for scripts/verify-world-browser.py and verify-shop-browser.py (block SW-G-R): money first.

check_shop_money(browser, url, tmp, out, parts) opens one page on the fixture kernel, with the fake world kernel of
scripts/ui-screenshots-world.mts (the built-in catalog, sample sets and seasons, a fixed day) answering /api/world.
Every purchase the page sends is recorded, and one can be held back to look at the time in between. It checks:
  - a key held for two seconds (Enter, Space; said to repeat or not) buys nothing or one thing, and is charged once;
  - the focus never goes by itself to a button that spends, however the question or a lost answer comes up; Enter and Space
    spend nothing there; the rest of a burst of clicks or taps presses nothing in the step that comes up under it;
  - clothes just bought: the focus is on 好的, Enter closes the notice and changes nobody's clothes; 现在换上 takes a Tab;
  - the rest of a burst that began on 取消, 知道了, 好的 or 去布置 does nothing where it lands (somebody in the picture, a name, the
    top bar), with 6 members and with 20: the shop stays, no card, the camera where it was, nothing sent; a click after it counts;
  - the camera beside the shop: one pixel of a drag or one step of the wheel and it is the user's, a click is no move at all;
  - a search, a filter, the order, a tab and another member close an open 「确认购买」; nothing starts or changes while buying;
  - what is being bought stays wherever the list is scrolled, and is what is then bought;
  - the focus: kept on 试穿 when the wide shop draws back, on to the item beside one that left the list, Tab in tab order;
  - trying on goes on through a search with 「不看了」 always in reach, and ends with the tab, the member, the panel and Esc;
  - of 「看看摆哪」, 「去看看」 and the usual view, pressed one right after the other, the last one has the camera (world_camera_checks.py);
  - price steps, the sets named on an item, and the contrast of the words on a set under the mouse.
"""
import json, os, re, shutil, subprocess, tempfile, threading, time
from pathlib import Path
from urllib.request import Request, urlopen
from browser_session import connect, still
from world_camera_checks import last_one_has_the_camera
from playwright.sync_api import TimeoutError, expect

root = Path(__file__).resolve().parents[1]
COUNTS = json.loads((root / 'packages/ui/test/fixtures/shop-counts.json').read_text(encoding='utf-8'))
PLANT = 'furniture.plant-small'  # stackable, so a key that ran on would go on buying it
# As many for the parts of their own, so that none runs into the most one can have (8).
SPROUT, SNAKE = 'furniture.plant-sprout', 'furniture.plant-snake'
CAP = 'apparel.head.cap-blue'
SPENDS = ('shop-confirm-buy', 'shop-retry')  # every button that sends a purchase: 确认购买, 再试一次


# Waited between the clicks and taps of a burst: a slow machine, on demand. What a click counts as does not depend on it (Hand).
PAUSE_MS = int(os.environ.get('AF_BURST_PAUSE_MS', '0'))

# Every click the page gets, before anything of the shop hears of it: its number in its burst, and what it is on.
CLICKS = """window.__clicks = []; window.addEventListener('click', (e) => window.__clicks.push([e.detail, e.target.closest?.('button')?.textContent ?? '']), true);"""

# Every Enter and Space that went down, before the shop hears of it: which, and whether it said it was a repeat.
DOWNS = """window.__downs = []; window.addEventListener('keydown', (e) => { if (e.code === 'Enter' || e.code === 'Space') window.__downs.push([e.code, e.repeat]); }, true);"""

REPEAT_S = 0.04  # a key held down comes again after so long

# The frames of the page, held back and let go one by one by a check (camera_moves).
FRAMES = """(() => { const real = window.requestAnimationFrame.bind(window), cancel = window.cancelAnimationFrame.bind(window);
  let held = false, id = 0; const waiting = new Map();
  const take = () => { const all = [...waiting.values()]; waiting.clear(); return all; };
  window.requestAnimationFrame = (f) => { if (!held) return real(f); waiting.set(--id, f); return id; };
  window.cancelAnimationFrame = (n) => { if (n < 0) waiting.delete(n); else cancel(n); };
  window.__hold = () => { held = true; };
  window.__step = async (n) => { while (n-- > 0) await new Promise((done) => real((now) => { for (const f of take()) f(now); done(); })); };
  window.__go = () => { held = false; for (const f of take()) real(f); }; })();"""


def fixed_day(day=COUNTS['today']):
    """A page script: this day at noon when the page opens, and the clock runs on from there."""
    year, month, date = (int(x) for x in day.split('-'))
    return ('(() => { const Real = Date, shift = new Real(%d, %d, %d, 12).getTime() - Real.now();'
            ' window.Date = class extends Real { constructor(...a) { if (a.length) super(...a); else super(Real.now() + shift); }'
            ' static now() { return Real.now() + shift; } }; })();' % (year, month - 1, date))


class SampleWorld:
    def __init__(self):
        env = {k: v for k, v in os.environ.items() if k.upper() in ('PATH', 'SYSTEMROOT', 'WINDIR', 'SYSTEMDRIVE', 'COMSPEC', 'TEMP', 'TMP')}
        self.proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types', 'scripts/ui-screenshots-world.mts', 'claude,codex,gemini', 'sets'],
                                     cwd=root, stdout=subprocess.PIPE, text=True, env=env)
        line = self.proc.stdout.readline()
        assert line.startswith('AF_WORLD_READY '), 'world fixture did not start: ' + line
        self.base = 'http://127.0.0.1:' + line.split()[1]
        threading.Thread(target=lambda: [None for _ in self.proc.stdout], daemon=True).start()

    def call(self, method, path, data=None):
        req = Request(self.base + path, method=method, data=None if data is None else json.dumps(data).encode(), headers={'Content-Type': 'application/json'})
        with urlopen(req, timeout=10) as res:
            return json.loads(res.read().decode())

    def close(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            self.proc.wait(timeout=15)


class Shop:
    """The page with the shop, and what it asked the world to do."""

    def __init__(self, browser, url, tmp, world, team=20, width=1440, height=900, script='', zone=None):
        self.changes = []  # every request that is not a mere look
        self.world, self.bought, self.held, self.hold, self.lose = world, [], [], False, False
        self.page = page = browser.new_page(viewport={'width': width, 'height': height}, locale='zh-CN', color_scheme='light', timezone_id=zone)
        page.set_default_timeout(15000)
        self.errors = []
        page.on('pageerror', lambda e: self.errors.append(str(e)))
        page.add_init_script(CLICKS + DOWNS + fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = %d;' % team + script)

        def route(r):
            path = r.request.url[len(url) - 1:]
            if not r.request.url.startswith(url):
                return r.abort()
            if path.split('?')[0] != '/api/world' and not path.startswith('/api/world/'):
                return r.fallback()
            if r.request.method != 'GET':
                self.changes.append(f'{r.request.method} {path}')
            if path.startswith('/api/world/purchases'):
                self.bought.append(json.loads(r.request.post_data)['itemId'])
                if self.lose:  # the answer never comes: nobody knows whether it was bought
                    return r.abort()
                if self.hold:
                    self.held.append(r)
                    return None
            self.answer(r)
        page.route('**/*', route)
        self.url = url
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()

    def answer(self, r):
        r.fulfill(response=r.fetch(url=self.world.base + r.request.url[len(self.url) - 1:]))

    def tid(self, name):
        return self.page.get_by_test_id(name)

    def item(self, item_id):
        return self.page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')

    def open(self, tab, member='claude'):
        if not self.tid('shop-panel').count():
            self.tid('office3d-shop-btn').click()
        self.tid('shop-tab-' + tab).click()
        if tab == 'apparel':
            self.tid('shop-member-select').select_option(member)

    def coins(self):
        """What the world itself says is left: the treasury and everybody's wallet together."""
        b = self.world.call('GET', '/api/world')['balances']
        return b['treasury'] + sum(b['members'].values())

    def focused(self, attr='data-testid'):
        return self.page.evaluate('a => document.activeElement.getAttribute(a)', attr)

    def focused_item(self):
        return self.page.evaluate("() => document.activeElement.closest('[data-item-id]')?.dataset.itemId ?? null")

    def settled(self, look, fits):
        """What `look` says once `fits` is content with it, and a moment later: a slow page gets the time it needs to come to it,
        and what goes wrong right after is seen too. When it never fits, what it says then."""
        for _ in range(100):  # 5 s, as long as an expect waits
            if fits(look()):
                break
            self.page.wait_for_timeout(50)
        self.page.evaluate('() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))')
        self.page.wait_for_timeout(120)
        return look()

    def focus_is(self, *want):
        """The focus came to this control, or to this control of this item, and stayed."""
        look = (lambda: (self.focused(), self.focused_item())) if len(want) == 2 else (lambda: (self.focused(),))
        return self.settled(look, lambda at: at == want) == want

    def not_on_money(self, what, on='shop-confirm-cancel'):
        """The focus went by itself to `on`, which spends nothing."""
        expect(self.tid(on)).to_be_visible()
        at = self.settled(self.focused, lambda at: at == on or at in SPENDS)
        assert at not in SPENDS, (what, 'the focus is on a button that spends', at)
        assert at == on, (what, at)

    def go_confirm(self):
        """On to 确认购买 by hand: the next stop of Tab after 取消."""
        self.page.keyboard.press('Tab')
        assert self.focused() == 'shop-confirm-buy', self.focused()

    def key(self, kind, key, repeat=False):
        """One key event, and nothing else: 'keyDown' or 'keyUp'."""
        spec = {'Enter': dict(key='Enter', code='Enter', windowsVirtualKeyCode=13, text='\r'), 'Space': dict(key=' ', code='Space', windowsVirtualKeyCode=32, text=' ')}[key]
        cdp = self.page.context.new_cdp_session(self.page)
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', **spec, 'autoRepeat': repeat} if kind == 'keyDown' else {'type': 'keyUp', **{k: v for k, v in spec.items() if k != 'text'}})
        cdp.detach()

    def hold_key(self, key, seconds=2.0, says_so=True):
        """The key down for so long, repeating every 40 ms, then up; says how often it went down. says_so=False: repeats that do not
        say they are one. A slow machine gets as many of them, and takes longer; and the page is asked whether it got them."""
        cdp = self.page.context.new_cdp_session(self.page)
        spec = {'Enter': dict(key='Enter', code='Enter', windowsVirtualKeyCode=13, text='\r'), 'Space': dict(key=' ', code='Space', windowsVirtualKeyCode=32, text=' ')}[key]
        times = round(seconds / REPEAT_S)
        before = self.page.evaluate('() => window.__downs.length')
        for n in range(times):
            due = time.monotonic() + REPEAT_S
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', **spec, 'autoRepeat': says_so and n > 0})
            self.page.wait_for_timeout(max(0.0, due - time.monotonic()) * 1000)
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', **{k: v for k, v in spec.items() if k != 'text'}})
        cdp.detach()
        downs = self.page.evaluate('(from) => window.__downs.slice(from)', before)
        assert downs == [[key, says_so and n > 0] for n in range(times)], ('not the shop: this browser did not hold the key as asked for', key, times, downs)
        self.page.wait_for_timeout(150)
        return times


class Hand:
    """Clicks and taps that say themselves which of a burst they are: a mouse by its count, a finger by the times its taps carry
    (the browser counts them by those, not by when they come). So a slow machine makes no other burst of them; and the page
    is asked what number each click got before anything is said about the shop."""

    def __init__(self, s):
        self.page, self.cdp, self.time, self.seen = s.page, s.page.context.new_cdp_session(s.page), 0.0, 0

    def frames(self, n=2):
        """The page has drawn so many times."""
        self.page.evaluate('async (n) => { while (n-- > 0) await new Promise((r) => requestAnimationFrame(r)); }', n)

    def begin(self):
        """What comes next is a burst of its own."""
        self.time = max(self.time + 2, time.time())
        self.seen = self.page.evaluate('() => window.__clicks.length')

    def came(self, numbers):
        """The clicks since `begin`, which must have the numbers asked for."""
        try:
            self.page.wait_for_function('([from, n]) => window.__clicks.length >= from + n', arg=[self.seen, len(numbers)])
        except TimeoutError:
            pass  # said below
        clicks = self.page.evaluate('(from) => window.__clicks.slice(from)', self.seen)
        assert [n for n, _ in clicks] == numbers, ('not the shop: this browser did not make the burst asked for', numbers, clicks)
        self.frames()
        return clicks

    def mouse(self, at, number=1):
        """One click, the so manyth of its burst (a mouse stays at 3), down while the page draws."""
        for kind in ('mousePressed', 'mouseReleased'):
            self.time += 0.04
            self.cdp.send('Input.dispatchMouseEvent', {'type': kind, 'x': at[0], 'y': at[1], 'button': 'left', 'clickCount': min(number, 3), 'timestamp': self.time})
            self.frames()
        self.page.wait_for_timeout(PAUSE_MS)

    def burst(self, at, clicks):
        self.begin()
        for number in range(1, clicks + 1):
            self.mouse(at, number)
        return self.came([min(n, 3) for n in range(1, clicks + 1)])

    def tap(self, at):
        """One tap, 80 ms after the one before by the times they carry."""
        self.time += 0.06
        self.cdp.send('Input.dispatchTouchEvent', {'type': 'touchStart', 'touchPoints': [{'x': at[0], 'y': at[1]}], 'timestamp': self.time})
        self.time += 0.02
        self.cdp.send('Input.dispatchTouchEvent', {'type': 'touchEnd', 'touchPoints': [], 'timestamp': self.time})
        self.page.wait_for_timeout(PAUSE_MS)


def held_keys(s):
    page, press = s.page, s.page.keyboard.press
    s.open('furniture')
    s.tid('shop-search').fill('小盆栽')
    plant = s.item(PLANT)
    price = next(i['price'] for i in s.world.call('GET', '/api/world/catalog')['items'] if i['id'] == PLANT)
    buy = plant.get_by_test_id('shop-buy')
    for says_so, ways in ((True, [('Enter', plant), ('Enter', buy), ('Space', buy)]), (False, [('Enter', plant), ('Space', buy)])):  # 8 of it at most
        for key, start in ways:
            what = f'{key} held ({"repeat" if says_so else "no repeat flag"})'
            sent, coins = len(s.bought), s.coins()
            start.focus()
            s.hold_key(key, says_so=says_so)
            assert len(s.bought) == sent and s.coins() == coins, (what, 'on the item bought', s.bought[sent:])
            s.not_on_money(what)
            s.hold_key(key, says_so=says_so)
            assert len(s.bought) == sent and s.coins() == coins, (what, 'on what has the focus then bought', s.bought[sent:])
            expect(s.tid('shop-confirm')).to_have_count(0)
            buy.focus(); press(key); s.not_on_money(what)
            s.go_confirm()
            s.hold_key(key, says_so=says_so)
            expect(s.tid('shop-result')).to_be_visible()  # answered: only then is it known what was charged
            assert s.bought[sent:] == [PLANT] and s.coins() == coins - price, (what, 'on 确认购买', s.bought[sent:], coins - s.coins())
            expect(s.tid('shop-result-ok')).to_be_focused()
            s.hold_key(key, says_so=says_so)
            expect(s.tid('shop-result')).to_have_count(0)
            expect(s.tid('shop-confirm')).to_have_count(0)
            assert len(s.bought) == sent + 1, (what, 'on 好的 bought again')
            at = s.settled(s.focused_item, lambda at: at == PLANT)
            assert at == PLANT, at
            print(f'  {what} for 2 s from {"the item" if start is plant else "买"}: 0 bought; again on 取消, where the focus is: closed, 0 bought; on 确认购买: 1 bought, {price} coins once; on 好的: closed', flush=True)
    # Pressed and let go, one after another: a whole purchase.
    sent, coins = len(s.bought), s.coins()
    plant.focus()
    press('Enter'); s.not_on_money('Enter on the item'); s.go_confirm()
    press('Enter'); expect(s.tid('shop-result-ok')).to_be_focused()
    press('Enter'); expect(s.tid('shop-result')).to_have_count(0)
    assert s.bought[sent:] == [PLANT] and s.coins() == coins - price
    plant.get_by_test_id('shop-buy').focus()
    press('Space'); s.not_on_money('Space on 买'); s.go_confirm()
    press('Space'); expect(s.tid('shop-result-ok')).to_be_focused()
    press('Space'); expect(s.tid('shop-result')).to_have_count(0)
    assert s.bought[sent:] == [PLANT, PLANT] and s.coins() == coins - 2 * price
    # The mouse held down is one click; a field keeps its keys.
    box = plant.get_by_test_id('shop-buy').bounding_box()
    page.mouse.move(box['x'] + 8, box['y'] + 8); page.mouse.down(); page.wait_for_timeout(1200); page.mouse.up()
    expect(s.tid('shop-confirm')).to_be_visible()
    assert len(s.bought) == sent + 2
    s.tid('shop-search').focus()
    times = s.hold_key('Space', 0.4)
    typed = s.tid('shop-search').input_value()
    assert times == 10 and typed.count(' ') == times, ('Space held in the search types a space each time', times, typed)
    # What is not let through never reaches the page: not a repeat, nor the coming up of a key that was not let through.
    s.tid('shop-search').fill('小盆栽')
    page.evaluate("() => { window.__keys = []; for (const t of ['keydown', 'keyup']) document.addEventListener(t, (e) => window.__keys.push(t + ' ' + e.code), true); }")
    plant.get_by_test_id('shop-try' if plant.get_by_test_id('shop-buy').count() == 0 else 'shop-buy').focus()
    s.key('keyDown', 'Enter'); s.not_on_money('Enter down on 买')
    s.key('keyDown', 'Enter', True); s.key('keyDown', 'Space'); s.key('keyUp', 'Space'); s.key('keyUp', 'Enter')
    page.wait_for_timeout(150)
    heard = page.evaluate('() => window.__keys')
    assert heard == ['keydown Enter'], ('keys that did not press anything reached the shop', heard)
    # A key let go in another window is never heard of: the next press counts all the same.
    s.tid('shop-confirm-cancel').focus()
    s.key('keyDown', 'Space')
    page.evaluate("() => window.dispatchEvent(new Event('blur'))")
    s.key('keyDown', 'Enter'); s.key('keyUp', 'Enter')
    expect(s.tid('shop-confirm'), 'after a key was let go in another window no key works').to_have_count(0)
    page.wait_for_timeout(150)
    s.key('keyUp', 'Space')
    assert len(s.bought) == sent + 2, s.bought[sent:]
    s.tid('shop-search').fill('')


def question_closed(s):
    """「确认购买」 is about one item, price and payer: whatever changes the list or the payer closes it."""
    page = s.page
    sent = len(s.bought)
    s.open('apparel')
    if not s.tid('shop-filters').count():
        s.tid('shop-filters-toggle').click()

    def ask():
        s.tid('shop-search').fill('棒球帽')
        s.item(CAP).get_by_test_id('shop-buy').click()
        expect(s.tid('shop-confirm')).to_be_visible()

    def to_shop_again():
        """From outside, with the shop open already: it starts anew, on the tab it was asked for."""
        s.tid('wallet-chip').click()
        s.tid('wallet-open-shop').click()
        expect(s.tid('wallet-open-shop')).to_have_count(0)
        expect(s.tid('shop-panel')).to_be_visible()

    ways = {
        'search': lambda: s.tid('shop-search').fill('帽'),
        'search that still finds it': lambda: s.tid('shop-search').fill('蓝色棒球帽'),
        '买得起': lambda: s.tid('shop-filter-affordable').click(),
        'price': lambda: s.tid('shop-filter-price-to-200').click(),
        'order': lambda: s.tid('shop-sort').select_option('price-up'),
        'group': lambda: s.tid('shop-group-head').click(),
        'tab': lambda: s.tid('shop-tab-furniture').click(),
        'sets': lambda: s.tid('shop-view-sets').click(),
        'member': lambda: s.tid('shop-member-select').select_option('codex'),
        '去商店 of the wallet': to_shop_again,
    }
    # Typed letter by letter: the first one closes the question, and the search keeps the focus for the rest,
    # with the item in the list and drawn all the while (its 买 is where the focus would go).
    ask()
    page.keyboard.press('/')
    for typed in ('棒', '棒球'):  # looked at after each letter: the next one typed here goes back to the field by itself
        page.keyboard.type(typed[-1])
        expect(s.tid('shop-confirm')).to_have_count(0)  # from here on the focus could be taken away
        at = s.settled(lambda: (s.focused(), s.tid('shop-search').input_value()), lambda at: at == ('shop-search', typed))
        assert at == ('shop-search', typed), at
    expect(s.item(CAP)).to_have_count(1)
    expect(s.tid('shop-confirm')).to_have_count(0)
    for name, go in ways.items():
        ask()
        go()
        expect(s.tid('shop-confirm'), name + ' left 确认购买 open').to_have_count(0)
        page.wait_for_timeout(120)
        assert s.focused() not in SPENDS, name
        if name == 'sets':
            s.tid('shop-view-tabs').click()
        s.open('apparel')
        if s.tid('shop-clear').count():
            s.tid('shop-clear').click()
        s.tid('shop-sort').select_option('default')
    assert len(s.bought) == sent, s.bought[sent:]
    return len(ways)


def focus_and_money(s, out):
    """However the question comes up, and when the answer is lost: the focus is on what spends nothing, Enter and Space there
    spend nothing, what is asked is read out with it, and spending takes a press of its own on the button that says so."""
    page, press = s.page, s.page.keyboard.press
    sent, coins, asked = len(s.bought), s.coins(), 0

    def ways(item_id):
        row = s.item(item_id)
        buy = row.get_by_test_id('shop-buy')
        return {
            'the mouse on 买': lambda: buy.click(),
            'Enter on 买': lambda: (buy.focus(), press('Enter')),
            'Space on 买': lambda: (buy.focus(), press('Space')),
            'Enter on the item': lambda: (row.focus(), press('Enter')),
            'a screen reader on 买': lambda: buy.evaluate('e => e.click()'),
        }

    def ask_all(where, item_id):
        nonlocal asked
        for name, go in ways(item_id).items():
            for key in ('Enter', 'Space'):
                what = f'{where}, {name}'
                go()
                s.not_on_money(what)
                press(key); page.wait_for_timeout(120)
                assert len(s.bought) == sent, (what, key + ' on what has the focus bought', s.bought[sent:])
                expect(s.tid('shop-confirm')).to_have_count(0)
                asked += 1

    s.open('furniture')
    s.tid('shop-search').fill('小绿芽')
    ask_all('narrow', SPROUT)
    # Read out: what, for how much, out of whose money; as the words of the box and of the button the focus is on.
    s.item(SPROUT).get_by_test_id('shop-buy').click()
    s.not_on_money('what is read out')
    said = page.evaluate("() => [document.activeElement, document.activeElement.closest('[role=group]')].map((e) => document.getElementById(e.getAttribute('aria-describedby'))?.textContent ?? '')")
    assert said[0] == said[1] and all(w in said[0] for w in ('用公司金库买', '小绿芽', '110 金币')), said
    s.go_confirm()
    press('Shift+Tab'); s.not_on_money('back from 确认购买'); press('Escape'); s.open('furniture')
    s.tid('shop-search').fill('小绿芽')
    s.tid('shop-widen').click()
    expect(s.tid('shop-list')).to_have_attribute('data-cols', '3')
    ask_all('wide', SPROUT)
    s.tid('shop-widen').click()
    s.open('apparel')
    s.tid('shop-search').fill('姜黄')
    s.item('apparel.head.beanie-mustard').get_by_test_id('shop-try').click()
    ask_all('while trying on', 'apparel.head.beanie-mustard')
    s.item('apparel.head.beanie-mustard').get_by_test_id('shop-buy').click()
    s.not_on_money('what is read out while trying on')
    said = page.evaluate("() => document.getElementById(document.activeElement.getAttribute('aria-describedby'))?.textContent ?? ''")
    assert '的钱包买「' in said and '姜黄' in said, said
    s.tid('shop-confirm-cancel').click()
    s.item('apparel.head.beanie-mustard').get_by_test_id('shop-try').click()
    s.tid('shop-search').fill('')
    s.tid('shop-view-sets').click()
    page.locator('[data-set-id=cafe] [data-testid=shop-set-open]').click()
    ask_all('in a set', page.locator('[data-set-id=cafe] [data-testid=shop-item][data-status=buyable]').first.get_attribute('data-item-id'))
    s.tid('shop-view-tabs').click()
    # The answer is lost: 再试一次 spends too, and waits for a press of its own.
    s.open('furniture')
    s.tid('shop-search').fill('小绿芽')
    for key in ('Enter', 'Space'):
        for how in ('mouse', 'key'):
            what = f'a lost answer ({how}, {key})'
            sent, coins = len(s.bought), s.coins()
            s.item(SPROUT).get_by_test_id('shop-buy').click()
            s.lose = True
            if how == 'mouse':
                s.tid('shop-confirm-buy').click()
            else:
                s.not_on_money(what); s.go_confirm(); s.hold_key(key, 0.6)
            expect(s.tid('shop-unknown')).to_be_visible()
            s.not_on_money(what, 'shop-error-dismiss')
            assert len(s.bought) == sent + 1, (what, s.bought[sent:])
            press('Tab')
            assert s.focused() == 'shop-retry', s.focused()
            press(key)  # lost again: from 再试一次 the focus does not come back to it by itself
            page.wait_for_timeout(300)
            expect(s.tid('shop-unknown')).to_be_visible()
            s.not_on_money(what + ', tried again', 'shop-error-dismiss')
            assert len(s.bought) == sent + 2, (what, s.bought[sent:])
            s.lose = False
            if how == 'key':
                press('Tab'); s.hold_key(key, 0.6)
                expect(s.tid('shop-result')).to_be_visible()
                assert len(s.bought) == sent + 3 and s.coins() == coins - 110, (what, s.bought[sent:], coins - s.coins())
                s.tid('shop-result-ok').click()
            else:
                press(key); page.wait_for_timeout(150)
                expect(s.tid('shop-unknown')).to_have_count(0)
                assert len(s.bought) == sent + 2 and s.coins() == coins, (what, key + ' on 知道了 spent')
    # Clothes just bought: the focus is on 好的. One more Enter closes the notice and dresses nobody; 现在换上 is a Tab away.
    s.open('apparel')
    for find, way in (('红色', 'close'), ('红色', 'wear')):
        s.tid('shop-search').fill(find)
        row = page.locator('[data-testid=shop-item][data-status=buyable]').first
        item_id = row.get_attribute('data-item-id')
        row.get_by_test_id('shop-buy').click()
        s.not_on_money(way); s.go_confirm(); press('Enter')
        s.not_on_money('clothes just bought', 'shop-result-ok')
        expect(s.tid('shop-equip-now')).to_be_visible()
        assert s.bought[-1] == item_id, (item_id, s.bought[-1])
        changes = len(s.changes)
        if way == 'wear':
            press('Tab')
            assert s.focused() == 'shop-equip-now', s.focused()
            press('Enter')
            expect(s.tid('shop-result')).to_contain_text('已经穿上了')
            s.not_on_money('put on', 'shop-result-ok')
            assert len(s.changes) == changes + 1 and '/equipment' in s.changes[-1], s.changes[changes:]
            changes += 1
        press('Enter')
        expect(s.tid('shop-result')).to_have_count(0)
        page.wait_for_timeout(300)
        assert s.changes[changes:] == [], ('Enter on what has the focus after buying clothes', s.changes[changes:])
        at = s.settled(s.focused_item, lambda at: at == item_id)
        assert at == item_id, at
    s.tid('shop-search').fill('')
    return asked


def bursts(s):
    """The rest of a double click, or of a finger drumming on 确认购买, presses nothing in the step that comes up under it."""
    page = s.page
    hand = Hand(s)

    def centre(name):
        s.tid(name).scroll_into_view_if_needed()
        b = s.tid(name).bounding_box()
        return b['x'] + b['width'] / 2, b['y'] + b['height'] / 2

    def click(at, number):
        """One click as the system sends it: `number` in its burst (a mouse stays at 3)."""
        hand.begin()
        hand.mouse(at, number)
        hand.came([min(number, 3)])

    def names():
        return page.eval_on_selector_all('.o3d-shop-flow button', 'els => els.map(e => e.textContent)')

    def spot(text):
        b = page.locator('.o3d-shop-flow').get_by_role('button', name=text, exact=True).bounding_box()
        return b['x'] + b['width'] / 2, b['y'] + b['height'] / 2

    pressed = 0
    for tab, find, wide in (('furniture', '尖叶盆栽', False), ('furniture', '尖叶盆栽', True), ('apparel', '紫色', False)):
        s.open(tab)
        s.tid('shop-search').fill(find)
        if wide:
            s.tid('shop-widen').click()
        row = page.locator('[data-testid=shop-item][data-status=buyable]').first
        item_id = row.get_attribute('data-item-id')
        for ending in ('bought', 'lost'):
            sent = len(s.bought)
            s.item(item_id).get_by_test_id('shop-buy').click()
            s.lose = ending == 'lost'
            click(centre('shop-confirm-buy'), 1)
            expect(s.tid('shop-result' if ending == 'bought' else 'shop-unknown')).to_be_visible()
            wanted = (['好的', '去布置'] if tab == 'furniture' else ['好的', '现在换上', '去换装']) if ending == 'bought' else ['知道了', '再试一次']
            there = s.settled(names, lambda there: there == wanted)
            assert there == wanted, there
            for text in there:  # wherever the pointer happens to be
                for number in (2, 3, 4):
                    click(spot(text), number)
                    assert s.tid('shop-panel').count() == 1, ('the rest of a burst closed the shop', text)
                    assert names() == there and len(s.bought) == sent + 1, ('the rest of a burst pressed', text, names(), s.bought[sent:])
                    pressed += 1
            s.lose = False
            if ending == 'lost':
                click(spot('再试一次'), 1)  # a click of its own
                expect(s.tid('shop-result')).to_be_visible()
                assert len(s.bought) == sent + 2, s.bought[sent:]
            page.wait_for_timeout(150)
            if ending == 'bought':
                click(spot('好的'), 1)
            else:
                page.locator('.o3d-shop-flow').get_by_role('button', name='好的').evaluate('e => e.click()')  # as a screen reader does
            expect(s.tid('shop-result')).to_have_count(0)
            if tab == 'apparel':
                break  # theirs now
        if wide:
            s.tid('shop-widen').click()
    # A finger: the browser counts it 1, 2, 3 and from 1 again. Eight taps on one spot, with 去布置 under it (the box of the
    # result put there, wherever the words above it leave it).
    s.open('furniture')
    s.tid('shop-search').fill('尖叶盆栽')
    hand.cdp.send('Emulation.setTouchEmulationEnabled', {'enabled': True, 'maxTouchPoints': 5})
    sent = len(s.bought)
    hand.begin()
    hand.tap(centre_of(s.item(SNAKE).get_by_test_id('shop-buy')))
    hand.came([1])
    expect(s.tid('shop-confirm')).to_be_visible()
    at = centre('shop-confirm-buy')
    hand.begin()
    hand.tap(at)
    expect(s.tid('shop-result')).to_be_visible()
    page.add_style_tag(content=f'.o3d-shop-flow--done {{ position: fixed; z-index: 99; left: {at[0] - 30}px; top: {at[1] - 14}px; }} .o3d-shop-flow--done > :not(.o3d-row) {{ display: none; }} [data-testid=shop-result-ok] {{ order: 9; }}')
    for _ in range(7):
        hand.tap(at)
    taps = hand.came([1, 2, 3, 1, 2, 3, 1, 2])
    assert s.tid('shop-panel').count() == 1 and s.tid('shop-result').count() == 1, ('the rest of the taps left the shop', taps)
    assert taps[0] == [1, '确认购买'] and all(what == '去布置' for _, what in taps[1:]), ('the taps were not on 去布置', taps)
    assert s.bought[sent:] == [SNAKE], s.bought[sent:]
    hand.begin()
    hand.tap(centre_of(s.tid('shop-result-ok')))
    hand.came([1])
    expect(s.tid('shop-result')).to_have_count(0)
    hand.cdp.send('Emulation.setTouchEmulationEnabled', {'enabled': False})
    hand.cdp.detach()
    # A key held on through the result: 好的 has the focus then, and is not pressed.
    s.open('apparel')
    s.tid('shop-search').fill('')
    # Not the first of the list, which the part after this one starts from.
    page.locator('[data-testid=shop-item][data-status=buyable]').nth(6).get_by_test_id('shop-buy').click()
    s.not_on_money('before a key held on'); s.go_confirm()
    s.hold_key('Enter', 1.0)
    expect(s.tid('shop-result-ok')).to_be_focused()
    expect(s.tid('shop-equip-now')).to_have_text('现在换上')
    s.tid('shop-result-ok').click()
    s.tid('shop-search').fill('')
    return pressed


def centre_of(locator):
    locator.scroll_into_view_if_needed()
    b = locator.bounding_box()
    return b['x'] + b['width'] / 2, b['y'] + b['height'] / 2


# Where the camera is, and what is open.
STANDS = """() => { const o = document.querySelector('[data-testid=office3d]').dataset;
  const count = (id) => document.querySelectorAll(`[data-testid=${id}]`).length;
  return { zone: o.cameraZone, target: o.cameraTarget, distance: o.cameraDistance, cards: count('office3d-card'), shops: count('shop-panel') }; }"""


def whole_room(s):
    """What the view says once the camera has come to the whole room, and has said so: it speaks only at the end of a glide, so it is
    sent somewhere else first. It says something at all once it is there to be sent: what is asked of it before is lost."""
    expect(s.tid('office3d')).to_have_attribute('data-camera-target', re.compile('.'), timeout=20000)
    for button, zone in (('office3d-zone-board', 'board'), ('office3d-reset-view', 'home')):
        s.tid(button).click()
        expect(s.tid('office3d')).to_have_attribute('data-camera-zone', zone, timeout=20000)
    return s.page.evaluate(STANDS)


# One to buy for each page of this part, so that none runs into the most one can have (8).
LANDED = {6: ('furniture.round-back-chair', '圆背木椅'), 20: ('furniture.cushion-chair', '软垫木椅')}


def bursts_landing(s, browser, url, tmp, out):
    """The rest of a burst that began on a button of the steps of buying does nothing where it lands once the step is gone."""
    said = []
    for team in LANDED:
        other = Shop(browser, url, tmp, s.world, team)
        try:
            said.append(f'{team} members: {landings(other, team)}')
        except BaseException:
            other.page.screenshot(path=str(out / f'shop-landing-failed-{team}.png'))
            raise
        finally:
            other.page.close()
    return ', '.join(said)


def landings(s, team):
    page = s.page
    wanted, called = LANDED[team]
    hand = Hand(s)
    burst = hand.burst
    s.tid('view-tab-3d').click()
    expect(s.tid('office3d-shop-btn')).to_be_visible(timeout=20000)
    flow = page.locator('.o3d-shop-flow')

    def settle():
        """The same for two seconds: nothing began to move that should not have."""
        was, same = page.evaluate(STANDS), 0
        for _ in range(60):
            page.wait_for_timeout(250)
            now = page.evaluate(STANDS)
            same = same + 1 if now == was else 0
            was = now
            if same == 8:
                return now
        raise AssertionError(('the camera does not come to rest', was))

    def open_shop():
        if s.tid('office3d-card').count():
            expect(s.tid('office3d')).to_have_attribute('data-camera-zone', 'person', timeout=20000)  # there, so that what it says next is new
            page.keyboard.press('Escape')
            expect(s.tid('office3d-card')).to_have_count(0)
        s.open('furniture')
        s.tid('shop-search').fill(called)
        if home:
            for _ in range(60):
                if page.evaluate(STANDS) == home:
                    break
                page.wait_for_timeout(250)
            assert page.evaluate(STANDS) == home, ('the camera is not back home with the shop open', home, page.evaluate(STANDS))

    def step(name):
        """Up to the step with the button `name`."""
        s.item(wanted).get_by_test_id('shop-buy').click()
        if name != '取消':
            s.lose = name == '知道了'
            s.tid('shop-confirm-buy').click()
            expect(s.tid('shop-unknown' if s.lose else 'shop-result')).to_be_visible()
            s.lose = False

    def under(name, at):
        """The button `name` put over that place of the page: when the step is gone, what is there lies under the pointer."""
        b = flow.get_by_role('button', name=name, exact=True)
        style = page.add_style_tag(content='.o3d-shop-flow { position: fixed !important; z-index: 99; width: 280px; left: 300px; top: 300px; }')
        box = b.bounding_box()
        style.evaluate(f"(e, [x, y]) => {{ e.textContent = `.o3d-shop-flow {{ position: fixed !important; z-index: 99; width: 280px; left: ${{x}}px; top: ${{y}}px; }}`; }}",
                       [300 + at[0] - box['x'] - box['width'] / 2, 300 + at[1] - box['y'] - box['height'] / 2])
        on = page.evaluate("([x, y]) => document.elementFromPoint(x, y)?.closest('button')?.textContent", list(at))
        assert on == name, ('the button is not over the place', name, on)
        return style

    # Somebody in the picture: a place left of the shop where a click of its own opens a card, on the picture itself and on a name.
    places, home = {}, None
    open_shop()
    home = whole_room(s)
    assert home['zone'] == 'home' and home['shops'] == 1, home
    left = s.tid('shop-panel').bounding_box()['x']
    UNDER = "([x, y]) => { const e = document.elementFromPoint(x, y); return e?.tagName === 'CANVAS' ? 'picture' : e?.closest('[data-testid=desk-tag]') ? 'name' : ''; }"

    def names():
        """Where the names are, once they have stopped making room for each other."""
        was = None
        for _ in range(40):
            now = page.eval_on_selector_all('[data-testid=desk-tag]', 'els => els.map((e) => { const b = e.getBoundingClientRect(); return [e.dataset.member, Math.round(b.x + b.width / 2), Math.round(b.y + b.height / 2)]; })')
            if now == was:
                return {who: (x, y) for who, x, y in now}
            was = now
            page.wait_for_timeout(200)
            hand.frames()  # drawn anew meanwhile, or the same place says nothing
        raise AssertionError(('the names do not come to rest', was))

    for who, (x, y) in names().items():
        if not (330 < x < left - 60 and 200 < y < 760):
            continue
        for kind, spots in (('name', [(x, y)]), ('picture', [(x, y + d) for d in (30, 45, 60, 75)])):
            for at in spots:
                if kind in places or page.evaluate(UNDER, list(at)) != kind:
                    continue
                burst(at, 1)
                if s.tid('office3d-card').count():
                    places[kind] = who if kind == 'name' else at
                    open_shop()
        if len(places) == 2:
            break
    assert len(places) == 2, ('no place where a click opens a card', places)

    def place(kind):
        return names()[places['name']] if kind == 'name' else places['picture']

    done = 0
    for name in ('取消', '知道了', '好的'):
        for clicks in (2, 4):
            for kind in places:
                what = (team, name, clicks, kind)
                open_shop()
                step(name)
                at = place(kind)
                style = under(name, at)
                changes = len(s.changes)
                burst(at, clicks)
                expect(flow).to_have_count(0)
                after = page.evaluate(STANDS)
                assert after == home, (what, 'the rest of the burst did something', home, after)
                assert s.changes[changes:] == [], (what, s.changes[changes:])
                assert s.focused_item() == wanted, (what, 'took the focus along', s.focused())
                style.evaluate('e => e.remove()')
                assert page.evaluate(UNDER, list(at)) == kind, (what, 'nobody was under the pointer')
                burst(at, 1)  # a click of its own, on the same place, is heard as ever
                expect(s.tid('office3d-card'), f'{what}: a click after the burst was not heard').to_have_count(1)
                done += 1
    # 去布置 closes the shop itself; the rest of that burst is stopped too, and the camera goes on all the way to its place
    # beside the panel.
    open_shop()
    step('好的')
    style = under('去布置', places['picture'])
    burst(places['picture'], 3)
    expect(s.tid('shop-panel')).to_have_count(0)
    assert page.evaluate(STANDS)['cards'] == 0, ('去布置', page.evaluate(STANDS))
    expect(s.tid('office3d-arrange')).to_be_visible()
    for _ in range(60):  # it says so when it is there
        beside = page.evaluate(STANDS)
        if beside['target'] != home['target']:
            break
        page.wait_for_timeout(250)
    assert beside['zone'] == 'home' and beside['target'] != home['target'], ('the rest of the burst stopped the camera', home, beside)
    style.evaluate('e => e.remove()')
    # The top bar, which is drawn over the shop: it lets the pointer through as long as the step is there.
    page.add_style_tag(content='body:has(.o3d-shop-flow) :has([data-testid=wallet-chip]):not(:has(.o3d-shop-flow)) * { pointer-events: none !important; }'
                               'body:has(.o3d-shop-flow) :has([data-testid=wallet-chip]):not(:has(.o3d-shop-flow)) { pointer-events: none !important; }')
    open_shop()
    step('取消')
    wallet = centre_of(s.tid('wallet-chip'))
    style = under('取消', wallet)
    burst(wallet, 2)
    expect(flow).to_have_count(0)
    assert s.tid('wallet-open-shop').count() == 0, 'the rest of the burst opened the wallet'
    style.evaluate('e => e.remove()')
    burst(wallet, 1)
    expect(s.tid('wallet-open-shop')).to_be_visible()
    page.keyboard.press('Escape')
    # And as it stands, nothing put anywhere: the panel gets shorter by itself.
    open_shop()
    stands = 0
    for item in [i for i in s.world.call('GET', '/api/world/catalog')['items'] if i['category'] == 'furniture']:
        item_id = item['id']
        s.tid('shop-search').fill(item['name'])
        expect(s.item(item_id)).to_have_count(1)
        if s.item(item_id).get_attribute('data-status') != 'buyable':
            continue
        s.item(item_id).get_by_test_id('shop-buy').click()
        s.not_on_money(item_id)  # and scrolled to where it stays
        burst(centre_of(s.tid('shop-confirm-cancel')), 4)
        after = page.evaluate(STANDS)
        assert after == home, (team, item_id, 'the rest of a burst on 取消', home, after)
        stands += 1
        if stands == 12:
            break
    assert stands == 12, stands
    after = settle()
    assert after == home, (team, 'the camera went on moving', home, after)
    assert not s.errors, s.errors
    hand.cdp.detach()
    return f'{done} bursts over somebody and {stands} as it stands'


def camera_of_the_user(s, browser, url, tmp, out):
    """A camera the user has moved, by however little, is left alone when the shop opens and closes; a click moves nothing."""
    other = Shop(browser, url, tmp, s.world, 6, 2300, 1000, FRAMES)  # wide enough for the room to make way for the shop
    try:
        return camera_moves(other)
    except BaseException:
        other.page.screenshot(path=str(out / 'shop-camera-failed.png'))
        raise
    finally:
        other.page.close()


def camera_moves(s):
    page = s.page
    s.tid('view-tab-3d').click()
    expect(s.tid('office3d-shop-btn')).to_be_visible(timeout=20000)

    def camera():
        """What the view says of its camera: the zone (`free`: the user's own), the middle of the picture, how far off."""
        now = page.evaluate(STANDS)
        return now['zone'], now['target'], now['distance']

    def rests():
        """The same for two seconds: nothing began to move that should not have."""
        was, same = camera(), 0
        for _ in range(60):
            page.wait_for_timeout(250)
            now = camera()
            was, same = now, same + 1 if now == was else 0
            if same == 8:
                return now
        raise AssertionError(('the camera does not come to rest', was))

    def comes_to(fits, what):
        for _ in range(60):
            if fits(camera()):
                break
            page.wait_for_timeout(250)
        assert fits(camera()), (what, camera())

    def shop(there):
        if there:
            s.tid('office3d-shop-btn').click()
        else:
            s.tid('shop-panel').get_by_role('button', name='关闭商店').click()
        expect(s.tid('shop-panel')).to_have_count(1 if there else 0)

    def press():
        page.mouse.down()
        hand.frames(3)

    box = page.locator('[data-testid=office3d] canvas').bounding_box()
    empty = box['x'] + 40, box['y'] + box['height'] - 60
    assert page.evaluate("([x, y]) => document.elementFromPoint(x, y)?.tagName", list(empty)) == 'CANVAS', empty
    whole_room(s)
    home = camera()
    hand = Hand(s)

    # A click where nobody is: no move, so the camera goes on making way for the shop, and comes back.
    page.mouse.move(*empty)
    press()
    page.mouse.up()
    assert rests() == home, ('a click moved the camera', home, camera())
    shop(True)
    comes_to(lambda c: c[0] == 'home' and c[1] != home[1], 'after a click the camera does not make way for the shop')
    beside = camera()
    shop(False)
    comes_to(lambda c: c == home, 'after a click the camera does not come back when the shop closes')

    # A click while it glides holds it up, and it goes on to where it was going.
    # The page draws only when told to: the first frame moves a glide by an eighth of its way at most (CameraRig.tsx: 0.1 s of
    # 0.8 s; from then on it goes by the clock), so after that one it is on its way, on any machine. A frame asked for before the
    # hold still comes by itself: it is let by before the press.
    page.evaluate('async () => { window.__hold(); await window.__step(1); }')
    s.tid('office3d-zone-board').evaluate("""async (button) => { button.click();
      for (let n = 0; n < 20; n++) await new Promise((r) => setTimeout(r)); }""")  # what React has to do for it is done
    page.evaluate('() => window.__step(1)')
    page.mouse.move(*empty)
    page.mouse.down()
    page.evaluate('() => window.__step(2)')
    assert camera() == home, ('the glide was over before the click', camera())
    page.mouse.up()
    page.evaluate('() => window.__go()')
    comes_to(lambda c: c[0] == 'board', 'a click ended the glide')
    s.tid('office3d-reset-view').click()
    comes_to(lambda c: c == home, 'back to the whole room')

    def one_pixel():
        press()
        page.mouse.move(empty[0] + 1, empty[1])
        hand.frames(3)
        page.mouse.up()

    for what, move in (('a drag of one pixel', one_pixel), ('one step of the wheel', lambda: page.mouse.wheel(0, -100))):
        page.mouse.move(*empty)
        move()
        comes_to(lambda c: c[0] == 'free', what + ' does not count as a move')
        own = rests()
        shop(True)
        assert rests() == own, (what + ', and the shop took the camera away', own, camera(), beside)
        shop(False)
        assert rests() == own, (what + ', and closing the shop took the camera away', own, camera())
        s.tid('office3d-reset-view').click()
        comes_to(lambda c: c == home, 'back to the whole room after ' + what)
    assert not s.errors, s.errors


def while_buying(s):
    page = s.page
    s.open('apparel')
    s.tid('shop-search').fill('棒球帽')
    sent, coins = len(s.bought), s.coins()
    s.item(CAP).get_by_test_id('shop-buy').click()
    s.hold = True
    s.tid('shop-confirm-buy').click()
    expect(s.tid('shop-confirm-buy')).to_have_attribute('aria-busy', 'true')
    page.wait_for_timeout(200)
    # Who pressed 确认购买 stays on it, which says 正在买, and is not sent back to 取消.
    assert s.focused() == 'shop-confirm-buy', ('the focus while buying', s.focused())
    s.tid('shop-confirm-buy').click(force=True)
    page.keyboard.press('Enter')
    page.keyboard.press('Space')
    assert s.focused() == 'shop-confirm-buy', ('the focus while buying', s.focused())
    s.tid('shop-search').press_sequentially('红')
    expect(s.tid('shop-search')).to_have_value('棒球帽')
    s.tid('shop-tab-furniture').click()
    expect(s.tid('shop-tab-apparel')).to_have_attribute('aria-selected', 'true')
    expect(s.tid('shop-member-select')).to_be_disabled()
    expect(s.tid('shop-confirm')).to_contain_text('正在买')
    assert s.bought[sent:] == [CAP], s.bought[sent:]
    s.hold = False
    s.answer(s.held.pop())
    expect(s.tid('shop-result')).to_be_visible()
    page.wait_for_timeout(200)
    assert s.bought[sent:] == [CAP] and s.coins() == coins - 120, (s.bought[sent:], coins - s.coins())
    s.tid('shop-result-ok').click()


def scrolled_away(s):
    page = s.page
    s.open('apparel')
    if s.tid('shop-clear').count():
        s.tid('shop-clear').click()
    assert int(s.tid('shop-list').get_attribute('data-count')) >= COUNTS['longList']
    # The numbers on the items are what the arrow keys go by: from 0, without a gap.
    numbers = page.eval_on_selector_all('[data-testid=shop-item]', 'els => els.map(e => Number(e.dataset.cellIndex))')
    assert numbers == list(range(len(numbers))), numbers
    first, second = (page.locator(f'[data-cell-index="{n}"]') for n in (0, 1))
    wanted = first.get_attribute('data-item-id')
    first.focus()
    for n in (1, 2, 3):
        page.keyboard.press('ArrowDown')
        look = lambda: (s.focused('data-cell-index'), s.focused_item())
        want = str(n), page.evaluate("n => document.querySelectorAll('[data-testid=shop-item]')[n].dataset.itemId", n)
        assert s.settled(look, lambda at: at == want) == want, (look(), want)
    first.get_by_test_id('shop-buy').click()
    second.focus()  # so it is not the current item that keeps it drawn
    page.evaluate("() => { const p = document.querySelector('[data-testid=shop-panel]'); p.scrollTop = p.scrollHeight; }")
    expect(page.locator('[data-cell-index="8"]'), 'the list is long enough for the top to go away').to_have_count(0)
    page.wait_for_timeout(300)
    expect(s.item(wanted).get_by_test_id('shop-confirm')).to_have_count(1)
    sent = len(s.bought)
    s.tid('shop-confirm-buy').click()
    expect(s.tid('shop-result')).to_be_visible()
    assert s.bought[sent:] == [wanted], s.bought[sent:]
    s.tid('shop-result-ok').click()
    # Tab stops at one item of the list and goes on, never to an item that is not in the tab order.
    s.item(wanted).focus()
    seen = set()
    for _ in range(25):
        page.keyboard.press('Tab')
        assert page.evaluate('() => document.activeElement.tabIndex') >= 0, s.focused()
        if s.focused_item():
            seen.add(s.focused_item())
    assert len(seen) <= 1, seen


def after_it_is_gone(s, out):
    """还没有的: what was bought leaves the list; the focus goes to the item beside it, and it is said."""
    page = s.page
    s.open('apparel')
    if not s.tid('shop-filters').count():
        s.tid('shop-filters-toggle').click()
    s.tid('shop-filter-missing').click()

    def buy(item_id):
        s.item(item_id).focus()
        page.keyboard.press('Enter'); s.not_on_money(item_id); s.go_confirm()
        page.keyboard.press('Enter'); expect(s.tid('shop-result')).to_be_visible()
        s.tid('shop-result-ok').focus()
        s.hold_key('Enter', 0.4); expect(s.tid('shop-result')).to_have_count(0)
        expect(s.item(item_id)).to_have_count(0)
        page.wait_for_timeout(150)
        assert s.tid('shop-confirm').count() == 0, 'Enter held on 好的 went on to ask for the item beside it'

    def ids():
        return page.eval_on_selector_all('[data-testid=shop-item]', 'els => els.map(e => e.dataset.itemId)')
    s.tid('shop-search').fill('棒球帽')
    if s.item(CAP).count():  # owned by now, when the other parts ran before
        buy(CAP)
    a, b, c = ids()
    buy(a)
    assert s.focus_is('shop-item', b), (s.focused(), s.focused_item())
    expect(s.tid('shop-said')).to_contain_text('已买到「')
    expect(s.tid('shop-said')).to_contain_text('不在这个列表里')
    page.screenshot(path=str(out / 'shop-focus-next.png'))
    buy(c)
    assert s.focus_is('shop-item', b), 'the last one: the one before it'
    buy(b)
    expect(s.tid('shop-empty')).to_be_visible()
    expect(s.tid('shop-empty-why')).to_contain_text('还没有的')
    assert s.focus_is('shop-filter-missing'), s.focused()
    s.tid('shop-clear').click()
    # Three columns: the lines after it are other lines now.
    s.tid('shop-widen').click()
    expect(s.tid('shop-list')).to_have_attribute('data-cols', '3')
    s.tid('shop-filter-missing').click()
    s.tid('shop-group-head').click()
    want = ids()
    buy(want[1])
    assert s.focus_is('shop-item', want[2]), (s.focused(), s.focused_item())
    s.tid('shop-clear').click()
    s.tid('shop-widen').click()


def trying_on(s, out):
    page = s.page
    room = s.tid('office3d')

    def on(member='claude'):
        expect(s.tid('shop-looking')).to_be_visible()
        expect(room).to_have_attribute('data-trying', member)

    def off(why):
        expect(s.tid('shop-looking')).to_have_count(0)
        expect(room).to_have_count(1)
        expect(s.page.locator('[data-testid=office3d][data-trying]'), why + ': still dressed up').to_have_count(0)

    hat = 'apparel.head.beanie-mustard'
    s.open('apparel')
    s.tid('shop-search').fill('姜黄')
    s.item(hat).get_by_test_id('shop-try').click(); on()
    s.tid('shop-search').fill('咖啡')  # the hat is not listed now
    expect(s.item(hat)).to_have_count(0)
    on()
    expect(s.tid('shop-looking')).to_contain_text('姜黄')
    below = s.settled(lambda: s.tid('shop-looking').evaluate("e => { const p = e.closest('.o3d-panel').getBoundingClientRect(); return p.bottom - e.getBoundingClientRect().bottom; }"),
                      lambda below: abs(below) <= 2)
    assert abs(below) <= 2, f'the list shows for {below}px below 不看了'
    s.tid('shop-looking-stop').focus(); page.keyboard.press('Enter')
    off('不看了')
    assert s.focus_is('shop-search'), s.focused()

    def again():
        s.open('apparel')
        s.tid('shop-search').fill('姜黄')
        s.item(hat).get_by_test_id('shop-try').click(); on()
    again(); s.tid('shop-looking-stop').click(); off('不看了 with the item in view')
    assert s.focus_is('shop-try', hat), (s.focused(), s.focused_item())
    again(); s.tid('shop-member-select').select_option('codex'); off('another member')
    again(); s.tid('shop-tab-furniture').click(); off('another tab')
    again(); s.tid('shop-view-sets').click(); off('the sets'); s.tid('shop-view-tabs').click()
    # A whole set, and then another set: what was tried on with the first goes with it.
    s.open('apparel'); s.tid('shop-search').fill(''); s.tid('shop-view-sets').click()
    page.locator('[data-set-id=coder] [data-testid=shop-set-open]').click()
    s.tid('shop-set-try').click(); on()
    page.locator('[data-set-id=cafe] [data-testid=shop-set-open]').click(); off('another set')
    s.tid('shop-view-tabs').click()
    again(); page.keyboard.press('Escape'); expect(s.tid('shop-panel')).to_have_count(0); off('Esc')
    again(); page.get_by_role('button', name='关闭商店').click(); off('closed')
    # A window too narrow for the wide shop beside the room: it draws back while something is tried on; the focus stays.
    page.set_viewport_size({'width': 1024, 'height': 768})
    s.tid('view-tab-3d').click(); s.tid('float-maximize-btn').click()
    expect(s.tid('floating-workspace-window')).to_have_attribute('data-maximized', 'true')
    page.wait_for_timeout(800)
    still(page, '[data-testid=floating-workspace-window]', '[data-testid=office3d]')
    s.open('apparel')
    s.tid('shop-search').fill('')
    s.tid('shop-widen').click()
    lists = s.tid('shop-list')
    expect(lists).to_have_attribute('data-cols', '3')
    for at in (4, 2):
        cell = page.locator(f'[data-cell-index="{at}"]')
        wanted = cell.get_attribute('data-item-id')
        for how in ('Enter', 'Space', 'foot'):
            s.item(wanted).get_by_test_id('shop-try').focus()
            page.keyboard.press('Enter')
            expect(lists).to_have_attribute('data-cols', '1')
            assert s.focus_is('shop-try', wanted), ('试穿', s.focused(), s.focused_item())
            seen = s.settled(lambda: page.evaluate("() => { const r = document.activeElement.getBoundingClientRect(), p = document.querySelector('[data-testid=shop-panel]').getBoundingClientRect();"
                                 " const at = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); return r.top >= p.top && r.bottom <= p.bottom && document.activeElement.contains(at); }"), bool)
            assert seen, 'the button with the focus is out of sight'
            if at == 4 and how == 'Enter':
                page.screenshot(path=str(out / 'shop-try-1024.png'))
            if how == 'foot':
                s.tid('shop-looking-stop').focus(); page.keyboard.press('Enter')
            else:
                page.keyboard.press(how)
            expect(lists).to_have_attribute('data-cols', '3')
            assert s.focus_is('shop-try', wanted), ('不看了', how, s.focused(), s.focused_item())
    off('at the end')
    s.tid('shop-widen').click()


def finding(s, out):
    page = s.page
    s.open('furniture')
    if not s.tid('shop-filters').count():
        s.tid('shop-filters-toggle').click()
    step = s.tid('shop-filter-price-to-500')
    step.focus(); page.keyboard.press('Space')
    expect(step).to_have_attribute('aria-pressed', 'true')
    prices = page.eval_on_selector_all('.o3d-shop-item__price', "els => els.map(e => Number(e.textContent.replace(/[^0-9]/g, '')))")
    assert prices and all(200 < p <= 500 for p in prices), prices
    s.tid('shop-group-pantry').click()
    expect(step).to_have_attribute('aria-pressed', 'true')
    s.tid('shop-search').fill('没有这种东西')
    expect(s.tid('shop-empty-why')).to_contain_text('茶水、201–500')
    s.tid('shop-clear').click()
    expect(step).to_have_attribute('aria-pressed', 'false')
    # An item names its set; from there to the set, with the focus on it.
    s.open('apparel')
    s.tid('shop-search').fill('黑色耳机')
    tag = s.item('apparel.head.headphones-black').get_by_test_id('shop-item-set')
    expect(tag).to_have_text('套装 · 程序员')
    tag.focus(); page.keyboard.press('Enter')
    head = page.locator('[data-set-id=coder] [data-testid=shop-set-open]')
    expect(head).to_have_attribute('aria-expanded', 'true')
    expect(head).to_be_focused()
    s.tid('shop-search').fill('')
    contrast = {}
    for theme in ('light', 'dark'):
        page.emulate_media(color_scheme=theme)
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme)
        closed = page.locator('[data-set-id=cafe] [data-testid=shop-set-open]')
        closed.scroll_into_view_if_needed(); closed.hover()
        page.wait_for_timeout(300)
        # The colours of the mouse being on it are there: nothing in it is on its way any more.
        page.wait_for_function("(s) => { const e = document.querySelector(s); return e.matches(':hover') && e.getAnimations({ subtree: true }).every((a) => a.playState === 'finished'); }",
                               arg='[data-set-id=cafe] [data-testid=shop-set-open]')
        contrast[theme] = page.evaluate(CONTRAST, '[data-set-id=cafe] [data-testid=shop-set-open]')
        page.screenshot(path=str(out / f'shop-sets-hover-{theme}.png'))
    page.emulate_media(color_scheme='light')
    assert min(contrast.values()) >= 4.5, contrast
    marks = page.eval_on_selector_all('[data-testid=shop-set-one]', "els => els.map(e => [e.hasAttribute('data-missing'), e.innerText.trim(), getComputedStyle(e).opacity])")
    assert marks and all(o == '1' and t == ('未拥有' if m else '已有') for m, t, o in marks), marks
    return contrast


# The office has a plan for every half minute; a page with this stays in the one it opened in (at noon, `fixed_day`): whoever is
# on the way arrives, and nobody sets out again, however long the machine takes. Timers run on until `__timers.hold()` (below), and
# the camera goes by neither of the two: its clock is that of the pictures (performance.now), which nobody holds, so it is on its
# way while the timers are held. And the picture quality stays the one a slow machine opens with (logic/quality.ts), which it would go down from within a minute or
# so: at the lowest step pets lie in their baskets. Not by benchmark mode: that draws all the time, and a move that forgets to ask for
# its pictures would never be found.
SAME_HALF_MINUTE = """(() => { window.__AO_OFFICE3D_QUALITY__ = 2; const Ours = Date, last = Ours.now() + 29000;
  window.Date = class extends Ours { constructor(...a) { if (a.length) super(...a); else super(window.Date.now()); }
    static now() { return Math.min(Ours.now(), last); } }; })();"""

# The timers of the page (setTimeout), by its clock instead of the machine's: from hold() on no time passes for those set from then
# on, but what pass(ms) lets pass, and pass() is over when whatever they did is on the page: a sixth of a second later (ten pictures
# of a quick machine), and three pictures at least. go(): the machine's again.
HELD_TIMERS = """(() => {
  const set = window.setTimeout.bind(window), clear = window.clearTimeout.bind(window), left = new Map();
  let held = false, now = 0, next = 1e9;
  const fire = (id) => { const { run, args } = left.get(id); left.delete(id); run(...args); };
  window.setTimeout = (run, ms, ...args) => {
    if (!held) return set(run, ms, ...args);
    left.set(++next, { run, args, due: now + (ms >= 0 && ms < 2 ** 31 ? Number(ms) : 0) });  // the browser takes any other for none
    return next;
  };
  window.clearTimeout = (id) => { if (!left.has(id)) return clear(id); clear(left.get(id).real); left.delete(id); };
  window.__timers = {
    hold: () => { held = true; },
    pass: async (ms) => {
      const end = now + ms;
      for (;;) {
        const [id, first] = [...left].filter(([, t]) => !t.real && t.due <= end).sort((a, b) => a[1].due - b[1].due || a[0] - b[0])[0] ?? [];
        if (!first) break;
        now = Math.max(now, first.due);
        fire(id);
      }
      now = end;
      const from = performance.now();
      for (let n = 0; n < 3 || performance.now() - from < 160; n++) await new Promise((done) => requestAnimationFrame(done));
    },
    go: () => { held = false; for (const [id, t] of left) t.real ??= set(() => fire(id), t.due - now); },  // one let go before is on its way
    real: { set, clear },
  };
})();"""

# How long the words over the pet's head stay, in ms: SAID_MS of packages/ui/src/office3d/ui/PetKeys.tsx. `see_the_pet` looks a
# tenth of a second before and after, so whoever changes the one has to change the other.
WORDS_STAY = 2600

# The words over the pet's head are measured by the page itself, in the moment they are put there: this is set up before anything is
# pressed. __words: how big they are and what is said for a screen reader at that moment; null once it was said and is gone again and
# no such words were over the pet, or nothing came.
WATCH_WORDS = """() => { window.__words = new Promise((done) => {
  const view = document.querySelector('[data-testid=office3d]');
  let told = false;
  const { set, clear } = window.__timers.real;
  const end = (what) => { watch.disconnect(); clear(guard); done(what); };
  const look = () => {
    const said = view.querySelector('[data-testid=office3d-pet-said]')?.textContent ?? '', tag = view.querySelector('[data-testid=office3d-pet-tag]');
    if (tag?.style.transform && tag.style.visibility !== 'hidden' && said && tag.textContent === said) {
      const { width, height } = tag.getBoundingClientRect();
      return end({ said, width, height });
    }
    if (said) told = true;
    else if (told) end(null);
  };
  const watch = new MutationObserver(look), guard = set(() => end(null), 20000);
  watch.observe(view, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['style'] });
}); }"""

# Whether the words said for a screen reader are over the pet.
WORDS_THERE = """() => { const at = (name) => document.querySelector(`[data-testid=office3d-pet-${name}]`)?.textContent ?? '';
  return at('said') !== '' && at('tag') === at('said'); }"""

# Where the pet is once it is at rest, as the view says, and the camera stands still: its name is over it as long as its key has the focus. With the size of the
# words: all that they and the pet below them cover, with the shop and the view at the same moment. A pet is not in the page
# itself: a corgi is less than 0.8 long and 0.6 high, and so far off a unit is as many pixels. null: it never stood in the picture.
# Still is half a second in the same place (thirty pictures of a quick machine), and five pictures at least. A pet that only stops on its
# way, for longer than that by its own time, is not at rest (logic/pets.ts petPlace).
PET_STANDS = """(words) => new Promise((done) => {
  const view = document.querySelector('[data-testid=office3d]'), until = performance.now() + 20000;
  view.querySelector('[data-testid=office3d-pet-key]').focus({ preventScroll: true });
  let was = '', same = 0, since = 0;
  const box = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, bottom: r.bottom }; };
  const look = () => {
    const tag = view.querySelector('[data-testid=office3d-pet-tag]'), at = tag && tag.hasAttribute('data-rests') && tag.style.visibility !== 'hidden' ? tag.style.transform : '';
    if (!at || at !== was) { same = 0; since = performance.now(); } else same++;
    was = at;
    if (same < 5 || performance.now() - since < 500) return performance.now() > until ? done(null) : requestAnimationFrame(look);
    const t = tag.getBoundingClientRect(), middle = (t.left + t.right) / 2;
    const unit = view.querySelector('canvas').clientHeight / (2 * Number(view.dataset.cameraDistance) * Math.tan(Math.PI / 12));
    const half = Math.max(t.width / 2, (words?.width ?? 0) / 2, 0.4 * unit);
    done({ pet: { left: middle - half, right: middle + half, top: t.bottom - Math.max(t.height, words?.height ?? 0), bottom: t.bottom + 0.6 * unit },
      shop: box(document.querySelector('[data-testid=shop-panel]')), view: box(view) });
  };
  look();
})"""


# The picture gets as simple as it gets on a slow machine, or good enough again for pets to walk about.
QUALITY = "(level) => { window.__AO_OFFICE3D_QUALITY__ = level; window.dispatchEvent(new Event('ao-office3d-bench-change')); }"

# 「去看看」, and in the middle of the camera's way there, after two pictures, the simplest picture.
SEE_AND_SLOW_DOWN = """async (button) => { button.click(); for (let n = 0; n < 2; n++) await new Promise((done) => requestAnimationFrame(done));
  (%s)(3); }""" % QUALITY


def slow_picture(s, out):
    """The camera ends at the pet, wherever that is now: at the lowest step of the picture, where it lies in its basket, and when that step
    comes while the camera is on its way to a pet somewhere in the room, which is in its basket at once then."""
    page, view, looked = s.page, s.tid('office3d'), {}
    for what, starts in (('good', 2), ('slows down', 2), ('lowest', 3)):
        page.evaluate(QUALITY, starts)
        view.focus()
        page.keyboard.press('0')
        expect(view).to_have_attribute('data-camera-zone', 'home')
        s.open('pet')
        assert page.evaluate(PET_STANDS, None), ('the pet does not come to rest', what)
        see = s.item('pet.corgi').get_by_test_id('shop-see')
        see.evaluate(SEE_AND_SLOW_DOWN) if what == 'slows down' else see.click()
        expect(view).to_have_attribute('data-camera-zone', 'free')
        stands = page.evaluate(PET_STANDS, None)
        page.screenshot(path=str(out / f"shop-see-pet-{what.replace(' ', '-')}.png"))
        assert stands, ('the pet is not in the picture', what)
        pet, shop, all_of = stands['pet'], stands['shop'], stands['view']
        right = shop['left'] if shop else all_of['right']
        # How far from the middle of what the shop leaves free, as a share of that.
        off = [((pet['left'] + pet['right']) / 2 - (all_of['left'] + right) / 2) / (right - all_of['left']),
               ((pet['top'] + pet['bottom']) / 2 - (all_of['top'] + all_of['bottom']) / 2) / (all_of['bottom'] - all_of['top'])]
        looked[what] = {'off': [round(v, 3) for v in off], 'at': view.get_attribute('data-camera-target')}
    assert all(abs(v) <= SEE_OFF for x in looked.values() for v in x['off']), ('the camera is not at the pet', looked)
    assert looked['good']['at'] != looked['lowest']['at'], ('the pet is in its basket anyway: this shows nothing', looked)
    assert looked['slows down']['at'] == looked['lowest']['at'], ('the camera did not come along to the basket', looked)
    return ', '.join(f"{what} {x['off'][0]:+.0%} {x['off'][1]:+.0%}" for what, x in looked.items())


# So far from the middle of the free part of the view a pet may be that the camera went to, as a share of its width and height.
SEE_OFF = 0.15


def see_the_pet(browser, url, tmp, out):
    """「去看看」 with the shop spread out: the pet and the words over it are beside the shop, whatever the width; when the shop
    drew back or closed for that it says so, the focus is on something, and one press brings the wide shop back."""
    world, said = SampleWorld(), []
    try:
        world.call('POST', '/__fixture/pay', {'runId': 'run-see', 'salaries': [
            {'taskId': f'see-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-see'} for n in range(1200)]})
        for n, item in enumerate(('room.open-plan', 'room.lounge', 'facility.pet-corner', 'pet.corgi')):
            world.call('POST', '/api/world/purchases', {'itemId': item, 'payer': {'kind': 'treasury'}, 'requestId': f'see-buy-{n:03d}'})
        # Noon here: in that half minute the corgi is out in the room, which slow_picture needs.
        s = Shop(browser, url, tmp, world, width=1440, script=SAME_HALF_MINUTE + HELD_TIMERS, zone='America/Los_Angeles')
        page = s.page
        try:
            s.tid('view-tab-3d').click()
            expect(s.tid('office3d-shop-btn')).to_be_visible(timeout=20000)
            expect(s.tid('office3d-pet-key')).to_have_count(1)
            view, note = s.tid('office3d'), s.tid('office3d-camera-note')
            width = "document.querySelector('[data-testid=office3d]').clientWidth"

            def view_of(wide):
                """The window in which the view is this wide (it has a share of the window); says which."""
                window, share = page.viewport_size['width'], page.evaluate(width) / page.viewport_size['width']
                for _ in range(20):
                    now = page.evaluate(width)
                    if now == wide:
                        return window
                    window += round((wide - now) / share) if abs(wide - now) > 1 else wide - now
                    page.set_viewport_size({'width': window, 'height': 900})
                    page.evaluate('() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))')
                raise AssertionError(('no window shows a view this wide', wide, window, now))

            # On each side of where the shop does something else, and in windows 1720 and 1920 wide.
            for wide in (899, 900, 962, 1074, 1559, 1560):
                window = view_of(wide)
                view.focus()
                page.keyboard.press('0')  # from the whole room, so that `free` below is said at the end of the way to the pet
                expect(view).to_have_attribute('data-camera-zone', 'home')
                s.open('pet')
                panel, widen = s.tid('shop-panel'), s.tid('shop-widen')
                if widen.get_attribute('aria-pressed') == 'false':
                    widen.click()
                expect(panel).to_have_attribute('data-spread', 'true')
                expect(s.tid('office3d-pet-said')).to_be_empty()
                # The camera goes to where the pet is going: it is there already, or it would come into the picture later.
                assert page.evaluate(PET_STANDS, None), ('the pet does not come to rest', wide)
                page.evaluate(WATCH_WORDS)
                page.evaluate('() => window.__timers.hold()')
                s.item('pet.corgi').get_by_test_id('shop-see').click()
                let_pass = lambda ms: page.evaluate('(ms) => window.__timers.pass(ms)', ms)
                let_pass(0)
                let_pass(1500)  # the pet is stroked a little after the press, when the camera is about there
                words = page.evaluate('() => window.__words')
                assert words and '柯基' in words['said'], ('no words over the pet', f'view {wide}, window {window}', words)
                let_pass(WORDS_STAY - 100)
                assert page.evaluate(WORDS_THERE), ('the words over the pet are gone too soon', f'view {wide}, {WORDS_STAY - 100} ms')
                let_pass(200)
                assert not page.evaluate(WORDS_THERE), ('the words over the pet stay too long', f'view {wide}, {WORDS_STAY + 100} ms')
                page.evaluate('() => window.__timers.go()')
                expect(view).to_have_attribute('data-camera-zone', 'free')
                on = 'shop-see' if panel.count() else 'office3d-shop-btn'
                assert s.focus_is(*((on, 'pet.corgi') if on == 'shop-see' else (on,))), (wide, on, s.focused(), s.focused_item())
                stands = page.evaluate(PET_STANDS, words)
                page.screenshot(path=str(out / f'shop-see-pet-{window}.png'))
                does = 'closed' if not panel.count() else 'spread' if panel.get_attribute('data-spread') is not None else 'narrow'
                at = (f'view {wide}, window {window}', does, words, stands)
                assert stands, ('the pet is not in the picture', at)
                pet, shop, all_of = stands['pet'], stands['shop'], stands['view']
                free = (shop['left'] if shop else all_of['right']) - pet['right']
                assert all_of['left'] <= pet['left'] and free >= 0, ('under the shop or out of the view', at)
                assert all_of['top'] <= pet['top'] and pet['bottom'] <= all_of['bottom'], ('out of the view', at)
                assert does == ('closed' if wide < 900 else 'narrow' if wide < 1560 else 'spread'), at
                if does == 'spread':
                    expect(note).to_be_empty()
                else:
                    expect(note).to_contain_text('商店先收起来了' if does == 'closed' else '商店先收窄了')
                    # In sight: nothing lies over the words.
                    assert page.evaluate("""() => { const r = document.querySelector('[data-testid=office3d-camera-note]').getBoundingClientRect();
                      return [0.02, 0.5, 0.98].every((k) => document.elementFromPoint(r.left + r.width * k, r.top + r.height / 2)?.closest('[data-testid=office3d-camera-note]')); }"""), ('the note is covered', at)
                    (s.tid('office3d-shop-btn') if does == 'closed' else widen).click()
                    expect(panel).to_have_attribute('data-spread', 'true')
                    expect(note).to_be_empty()
                said.append(f'{wide} {does} ({free:.0f} px free)')
            said.append('off the middle: ' + slow_picture(s, out))
            said.append(f'{last_one_has_the_camera(s, QUALITY)} times two buttons one after the other: the last one has the camera')
            assert not s.errors, s.errors
        except BaseException:
            page.screenshot(path=str(out / 'shop-see-failed.png'))
            raise
        finally:
            page.close()
    finally:
        world.close()
    return ', '.join(said)


# The least contrast of the words in an element against what is painted behind them (colours laid over each other).
CONTRAST = """sel => {
  const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (text) => { c.clearRect(0, 0, 1, 1); c.fillStyle = text; c.fillRect(0, 0, 1, 1); const d = c.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const over = (a, b) => [0, 1, 2].map((i) => a[i] * a[3] + b[i] * (1 - a[3]));
  const lum = (v) => { const [r, g, b] = v.map((x) => { x /= 255; return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const root = document.querySelector(sel);
  let least = 99;
  for (const el of [root, ...root.querySelectorAll('*')]) {
    if (![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
    const layers = [];
    for (let p = el; p; p = p.parentElement) { const bg = rgba(getComputedStyle(p).backgroundColor); if (bg[3]) layers.push(bg); if (bg[3] === 1) break; }
    let back = [255, 255, 255];
    for (const layer of layers.reverse()) back = over(layer, back);
    const front = over(rgba(getComputedStyle(el).color), back);
    const [a, b] = [lum(front), lum(back)];
    least = Math.min(least, (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05));
  }
  return Math.round(least * 100) / 100;
}"""


# Which script runs which of the parts of check_shop_money, in this order; every part in one of them.
SHOP_PARTS = {
    'verify-world-browser': ('held keys', 'focus', 'bursts', 'question', 'buying', 'scrolled', 'gone', 'trying'),
    'verify-shop-browser': ('landing', 'camera', 'see', 'finding'),
}


def check_shop_money(browser, url, tmp, out, only):
    world = SampleWorld()
    s = None
    try:
        world.call('POST', '/__fixture/pay', {'runId': 'run-shop-money', 'salaries': [
            {'taskId': f'money-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-money'} for n in range(20)]})
        s = Shop(browser, url, tmp, world)
        s.tid('view-tab-3d').click()
        expect(s.tid('office3d-shop-btn')).to_be_visible(timeout=20000)
        parts = {
            'held keys': (held_keys, lambda r: 'one press, one step: nothing bought by holding Enter or Space, one charge for one confirmation'),
            'focus': (lambda x: focus_and_money(x, out), lambda r: f'{r} ways and keys to ask, the focus never on a button that spends; nor after a lost answer'),
            'bursts': (bursts, lambda r: f'{r} more clicks of a burst and 7 more taps press nothing in the result or the lost answer; a key held on neither'),
            'question': (question_closed, lambda r: f'an open 确认购买 is closed by each of {r} ways to something else, nothing bought'),
            'buying': (while_buying, lambda r: 'while buying nothing else starts, one request, one charge'),
            'scrolled': (scrolled_away, lambda r: 'what is asked stays when scrolled away and is what is bought; arrow keys and Tab go in order'),
            'gone': (lambda x: after_it_is_gone(x, out), lambda r: 'bought out of 还没有的: on to the next, the one before, the filter; and said'),
            'trying': (lambda x: trying_on(x, out), lambda r: '不看了 always in reach; ends with member, tab, sets, Esc and close; the focus stays when the shop draws back'),
            'landing': (lambda x: bursts_landing(x, browser, url, tmp, out), lambda r: f'the rest of a burst on 取消, 知道了, 好的 or 去布置 does nothing where it lands; {r}'),
            'camera': (lambda x: camera_of_the_user(x, browser, url, tmp, out), lambda r: 'one pixel of a drag or one step of the wheel and the camera is the user\'s, shop or not; a click is no move and ends no glide'),
            'see': (lambda x: see_the_pet(browser, url, tmp, out), lambda r: f'去看看 with the shop spread out: the pet beside it, said where the shop went, one press back; view {r}'),
            'finding': (lambda x: finding(x, out), lambda r: f'price steps, the way to the set, words on a set under the mouse {r}'),
        }
        shared_out = [name for names in SHOP_PARTS.values() for name in names]
        assert sorted(shared_out) == sorted(parts), ('each part belongs to one script', shared_out, list(parts))
        for name in only:
            part, words = parts[name]
            print(f'PASS shop {name}: {words(part(s))}', flush=True)
        assert not s.errors, s.errors
    except BaseException:
        if s:
            s.page.screenshot(path=str(out / 'shop-money-failed.png'))
        raise
    finally:
        if s:
            s.page.close()
        world.close()
