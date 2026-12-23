"""The shop of the small world, checked in a real page for scripts/verify-world-browser.py (block SW-G-R): money first.

check_shop_money(browser, url, tmp, out) opens one page on the fixture kernel, with the fake world kernel of
scripts/ui-screenshots-world.mts (the built-in catalog of 176 items, sample sets and seasons, a fixed day) answering /api/world.
Every purchase the page sends is recorded, and one can be held back to look at the time in between. It checks:
  - a key held for two seconds (Enter, Space; said to repeat or not) buys nothing or one thing, and is charged once;
  - a search, a filter, the order, a tab and another member close an open 「确认购买」; nothing starts or changes while buying;
  - what is being bought stays wherever the list is scrolled, and is what is then bought;
  - the focus: kept on 试穿 when the wide shop draws back, on to the item beside one that left the list, Tab in tab order;
  - trying on goes on through a search with 「不看了」 always in reach, and ends with the tab, the member, the panel and Esc;
  - price steps, the sets named on an item, and the contrast of the words on a set under the mouse.
"""
import json, os, re, shutil, subprocess, tempfile, threading, time
from pathlib import Path
from urllib.request import Request, urlopen
from browser_session import connect
from playwright.sync_api import expect

root = Path(__file__).resolve().parents[1]
COUNTS = json.loads((root / 'packages/ui/test/fixtures/shop-counts.json').read_text(encoding='utf-8'))
PLANT = 'furniture.plant-small'  # stackable, so a key that ran on would go on buying it
CAP = 'apparel.head.cap-blue'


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

    def __init__(self, browser, url, tmp, world):
        self.world, self.bought, self.held, self.hold = world, [], [], False
        self.page = page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN', color_scheme='light')
        page.set_default_timeout(15000)
        self.errors = []
        page.on('pageerror', lambda e: self.errors.append(str(e)))
        page.add_init_script(fixed_day() + 'window.__AO_OFFICE3D_TEAM__ = 20;')

        def route(r):
            path = r.request.url[len(url) - 1:]
            if not r.request.url.startswith(url):
                return r.abort()
            if path.split('?')[0] != '/api/world' and not path.startswith('/api/world/'):
                return r.fallback()
            if path.startswith('/api/world/purchases'):
                self.bought.append(json.loads(r.request.post_data)['itemId'])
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

    def hold_key(self, key, seconds=2.0, says_so=True):
        """The key down for so long, repeating every 40 ms, then up. says_so=False: repeats that do not say they are one."""
        cdp = self.page.context.new_cdp_session(self.page)
        spec = {'Enter': dict(key='Enter', code='Enter', windowsVirtualKeyCode=13, text='\r'), 'Space': dict(key=' ', code='Space', windowsVirtualKeyCode=32, text=' ')}[key]
        end, first = time.monotonic() + seconds, True
        while time.monotonic() < end:
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', **spec, 'autoRepeat': says_so and not first})
            first = False
            self.page.wait_for_timeout(40)
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', **{k: v for k, v in spec.items() if k != 'text'}})
        cdp.detach()
        self.page.wait_for_timeout(150)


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
            expect(s.tid('shop-confirm-buy')).to_be_focused()
            s.hold_key(key, says_so=says_so)
            assert s.bought[sent:] == [PLANT] and s.coins() == coins - price, (what, 'on 确认购买', s.bought[sent:], coins - s.coins())
            expect(s.tid('shop-result-ok')).to_be_focused()
            s.hold_key(key, says_so=says_so)
            expect(s.tid('shop-result')).to_have_count(0)
            expect(s.tid('shop-confirm')).to_have_count(0)
            assert len(s.bought) == sent + 1, (what, 'on 好的 bought again')
            assert s.focused_item() == PLANT, s.focused_item()
            print(f'  {what} for 2 s from {"the item" if start is plant else "买"}: 0 bought; again on 确认购买: 1 bought, {price} coins once; on 好的: closed', flush=True)
    # Pressed and let go, one after another: a whole purchase.
    sent, coins = len(s.bought), s.coins()
    plant.focus()
    press('Enter'); expect(s.tid('shop-confirm-buy')).to_be_focused()
    press('Enter'); expect(s.tid('shop-result-ok')).to_be_focused()
    press('Enter'); expect(s.tid('shop-result')).to_have_count(0)
    assert s.bought[sent:] == [PLANT] and s.coins() == coins - price
    plant.get_by_test_id('shop-buy').focus()
    press('Space'); expect(s.tid('shop-confirm-buy')).to_be_focused()
    press('Space'); expect(s.tid('shop-result-ok')).to_be_focused()
    press('Space'); expect(s.tid('shop-result')).to_have_count(0)
    assert s.bought[sent:] == [PLANT, PLANT] and s.coins() == coins - 2 * price
    # The mouse held down is one click; a field keeps its keys.
    box = plant.get_by_test_id('shop-buy').bounding_box()
    page.mouse.move(box['x'] + 8, box['y'] + 8); page.mouse.down(); page.wait_for_timeout(1200); page.mouse.up()
    expect(s.tid('shop-confirm')).to_be_visible()
    assert len(s.bought) == sent + 2
    s.tid('shop-search').focus()
    s.hold_key('Space', 0.4)
    assert len(s.tid('shop-search').input_value()) > 5, 'Space held in the search types spaces'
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
    }
    # Typed letter by letter: the first one closes the question, and the search keeps the focus for the rest,
    # with the item in the list and drawn all the while (its 买 is where the focus would go).
    ask()
    page.keyboard.press('/')
    for typed in ('棒', '棒球'):  # looked at after each letter: the next one typed here goes back to the field by itself
        page.keyboard.type(typed[-1])
        page.wait_for_timeout(150)
        assert (s.focused(), s.tid('shop-search').input_value()) == ('shop-search', typed), (s.focused(), s.tid('shop-search').input_value())
    expect(s.item(CAP)).to_have_count(1)
    expect(s.tid('shop-confirm')).to_have_count(0)
    for name, go in ways.items():
        ask()
        go()
        page.wait_for_timeout(120)
        assert s.tid('shop-confirm').count() == 0, name + ' left 确认购买 open'
        assert s.focused() != 'shop-confirm-buy', name
        if name == 'sets':
            s.tid('shop-view-tabs').click()
        s.open('apparel')
        if s.tid('shop-clear').count():
            s.tid('shop-clear').click()
        s.tid('shop-sort').select_option('default')
    assert len(s.bought) == sent, s.bought[sent:]
    return len(ways)


def while_buying(s):
    page = s.page
    s.open('apparel')
    s.tid('shop-search').fill('棒球帽')
    sent, coins = len(s.bought), s.coins()
    s.item(CAP).get_by_test_id('shop-buy').click()
    s.hold = True
    s.tid('shop-confirm-buy').click()
    expect(s.tid('shop-confirm-buy')).to_have_attribute('aria-busy', 'true')
    s.tid('shop-confirm-buy').click(force=True)
    page.keyboard.press('Enter')
    page.keyboard.press('Space')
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
        assert s.focused('data-cell-index') == str(n) and s.focused_item() == page.evaluate("n => document.querySelectorAll('[data-testid=shop-item]')[n].dataset.itemId", n)
    first.get_by_test_id('shop-buy').click()
    second.focus()  # so it is not the current item that keeps it drawn
    page.evaluate("() => { const p = document.querySelector('[data-testid=shop-panel]'); p.scrollTop = p.scrollHeight; }")
    page.wait_for_timeout(300)
    assert page.locator('[data-cell-index="8"]').count() == 0, 'the list is long enough for the top to go away'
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
        page.keyboard.press('Enter'); expect(s.tid('shop-confirm-buy')).to_be_focused()
        page.keyboard.press('Enter'); expect(s.tid('shop-result')).to_be_visible()
        s.tid('shop-result-ok').focus()
        page.keyboard.press('Enter'); expect(s.tid('shop-result')).to_have_count(0)
        expect(s.item(item_id)).to_have_count(0)
        page.wait_for_timeout(150)

    def ids():
        return page.eval_on_selector_all('[data-testid=shop-item]', 'els => els.map(e => e.dataset.itemId)')
    s.tid('shop-search').fill('棒球帽')
    if s.item(CAP).count():  # owned by now, when the other parts ran before
        buy(CAP)
    a, b, c = ids()
    buy(a)
    assert (s.focused(), s.focused_item()) == ('shop-item', b), (s.focused(), s.focused_item())
    expect(s.tid('shop-said')).to_contain_text('已买到「')
    expect(s.tid('shop-said')).to_contain_text('不在这个列表里')
    page.screenshot(path=str(out / 'shop-focus-next.png'))
    buy(c)
    assert (s.focused(), s.focused_item()) == ('shop-item', b), 'the last one: the one before it'
    buy(b)
    expect(s.tid('shop-empty')).to_be_visible()
    expect(s.tid('shop-empty-why')).to_contain_text('还没有的')
    assert s.focused() == 'shop-filter-missing', s.focused()
    s.tid('shop-clear').click()
    # Three columns: the lines after it are other lines now.
    s.tid('shop-widen').click()
    expect(s.tid('shop-list')).to_have_attribute('data-cols', '3')
    s.tid('shop-filter-missing').click()
    s.tid('shop-group-head').click()
    want = ids()
    buy(want[1])
    assert (s.focused(), s.focused_item()) == ('shop-item', want[2]), (s.focused(), s.focused_item())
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
        assert room.get_attribute('data-trying') is None, why + ': still dressed up'

    hat = 'apparel.head.beanie-mustard'
    s.open('apparel')
    s.tid('shop-search').fill('姜黄')
    s.item(hat).get_by_test_id('shop-try').click(); on()
    s.tid('shop-search').fill('咖啡')  # the hat is not listed now
    expect(s.item(hat)).to_have_count(0)
    on()
    expect(s.tid('shop-looking')).to_contain_text('姜黄')
    below = s.tid('shop-looking').evaluate("e => { const p = e.closest('.o3d-panel').getBoundingClientRect(); return p.bottom - e.getBoundingClientRect().bottom; }")
    assert abs(below) <= 2, f'the list shows for {below}px below 不看了'
    s.tid('shop-looking-stop').focus(); page.keyboard.press('Enter')
    off('不看了')
    assert s.focused() == 'shop-search', s.focused()

    def again():
        s.open('apparel')
        s.tid('shop-search').fill('姜黄')
        s.item(hat).get_by_test_id('shop-try').click(); on()
    again(); s.tid('shop-looking-stop').click(); off('不看了 with the item in view')
    assert (s.focused(), s.focused_item()) == ('shop-try', hat), (s.focused(), s.focused_item())
    again(); s.tid('shop-member-select').select_option('codex'); off('another member')
    again(); s.tid('shop-tab-furniture').click(); off('another tab')
    again(); s.tid('shop-view-sets').click(); off('the sets'); s.tid('shop-view-tabs').click()
    again(); page.keyboard.press('Escape'); expect(s.tid('shop-panel')).to_have_count(0); off('Esc')
    again(); page.get_by_role('button', name='关闭商店').click(); off('closed')
    # A window too narrow for the wide shop beside the room: it draws back while something is tried on; the focus stays.
    page.set_viewport_size({'width': 1024, 'height': 768})
    s.tid('view-tab-3d').click(); s.tid('float-maximize-btn').click()
    page.wait_for_timeout(800)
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
            page.wait_for_timeout(150)
            assert (s.focused(), s.focused_item()) == ('shop-try', wanted), ('试穿', s.focused(), s.focused_item())
            seen = page.evaluate("() => { const r = document.activeElement.getBoundingClientRect(), p = document.querySelector('[data-testid=shop-panel]').getBoundingClientRect();"
                                 " const at = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); return r.top >= p.top && r.bottom <= p.bottom && document.activeElement.contains(at); }")
            assert seen, 'the button with the focus is out of sight'
            if at == 4 and how == 'Enter':
                page.screenshot(path=str(out / 'shop-try-1024.png'))
            if how == 'foot':
                s.tid('shop-looking-stop').focus(); page.keyboard.press('Enter')
            else:
                page.keyboard.press(how)
            expect(lists).to_have_attribute('data-cols', '3')
            page.wait_for_timeout(150)
            assert (s.focused(), s.focused_item()) == ('shop-try', wanted), ('不看了', how, s.focused(), s.focused_item())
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
        contrast[theme] = page.evaluate(CONTRAST, '[data-set-id=cafe] [data-testid=shop-set-open]')
        page.screenshot(path=str(out / f'shop-sets-hover-{theme}.png'))
    page.emulate_media(color_scheme='light')
    assert min(contrast.values()) >= 4.5, contrast
    marks = page.eval_on_selector_all('[data-testid=shop-set-one]', "els => els.map(e => [e.hasAttribute('data-missing'), e.innerText.trim(), getComputedStyle(e).opacity])")
    assert marks and all(o == '1' and t == ('未拥有' if m else '已有') for m, t, o in marks), marks
    return contrast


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


def check_shop_money(browser, url, tmp, out, only=None):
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
            'question': (question_closed, lambda r: f'an open 确认购买 is closed by each of {r} ways to something else, nothing bought'),
            'buying': (while_buying, lambda r: 'while buying nothing else starts, one request, one charge'),
            'scrolled': (scrolled_away, lambda r: 'what is asked stays when scrolled away and is what is bought; arrow keys and Tab go in order'),
            'gone': (lambda x: after_it_is_gone(x, out), lambda r: 'bought out of 还没有的: on to the next, the one before, the filter; and said'),
            'trying': (lambda x: trying_on(x, out), lambda r: '不看了 always in reach; ends with member, tab, sets, Esc and close; the focus stays when the shop draws back'),
            'finding': (lambda x: finding(x, out), lambda r: f'price steps, the way to the set, words on a set under the mouse {r}'),
        }
        for name, (part, words) in parts.items():
            if only and name not in only:
                continue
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
