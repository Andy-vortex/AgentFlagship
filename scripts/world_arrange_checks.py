"""「布置办公室」 by clicking in the picture (block ARR), in a real page for scripts/verify-world-browser.py.

check_arrange_by_clicks(browser, url, tmp, out) opens one page on the fixture kernel, with the fake world kernel of
scripts/ui-screenshots-world.mts answering /api/world. With real presses of the mouse on the canvas it checks:
  - a click on a piece selects it: its row is the selected one and comes into sight, the grid map shows it, the marks stand;
  - one cell further by its row's button is saved by the world, and piece and place are the same after a reload;
  - something built in says why it stays, and the selection stays; the open floor lets go of it;
  - a drag that begins on a piece turns the camera and selects nothing; members and pets keep their own clicks;
  - with the panel shut a click on a piece is nothing at all.
Where things are in the picture comes from the page (window.__AO_OFFICE3D_STATS__: arrangeSpots, personBox).
"""
from browser_session import connect
from playwright.sync_api import expect
from world_shop_checks import SAME_HALF_MINUTE, STANDS, SampleWorld, Shop, whole_room

PIECES = ('furniture.round-table', 'furniture.plant-snake', 'furniture.cushion-chair', 'furniture.plant-small', 'furniture.round-back-chair')

# What of the furniture can be clicked in the picture now: found there by the scene, and the canvas itself on top there, with
# nobody near (they go before what they stand at).
SPOTS = """() => {
  const canvas = document.querySelector('[data-testid=office3d] canvas'), at = canvas?.getBoundingClientRect(), stats = window.__AO_OFFICE3D_STATS__;
  if (!at || !stats?.arrangeSpots) return [];
  const people = [...document.querySelectorAll('[data-testid=office3d-member-key]')].map(k => stats.personBox(k.dataset.member)).filter(Boolean);
  const near = (s) => people.some(b => s.x > b.left - 12 && s.x < b.right + 12 && s.y > b.top - 12 && s.y < b.bottom + 12);
  return stats.arrangeSpots().filter(s => s.found && !near(s)).map(s => ({ ...s, x: at.left + s.x, y: at.top + s.y }))
    .filter(s => document.elementFromPoint(s.x, s.y) === canvas);
}"""
CAMERA = "() => { const o = document.querySelector('[data-testid=office3d]').dataset; return [o.cameraZone, o.cameraTarget, o.cameraDistance].join(); }"
IN_SIGHT = """(id) => { const r = document.querySelector(`[data-owned-id="${id}"]`).getBoundingClientRect(), p = document.querySelector('[data-testid=office3d-arrange]').getBoundingClientRect();
  return r.top >= p.top - 1 && r.bottom <= p.bottom + 1; }"""


def furnished_world(items=PIECES, more=()):
    """The fake world, rich enough, with these pieces bought: (world, their ids in order)."""
    world = SampleWorld()
    world.call('POST', '/__fixture/pay', {'runId': 'run-arrange', 'salaries': [
        {'taskId': f'arrange-{n}', 'agentId': 'claude', 'baseTier': 3, 'taskTitle': '整理登录页', 'sessionId': 'session-arrange'} for n in range(1200)]})
    ids = []
    for n, item in enumerate((*more, *items)):
        got = world.call('POST', '/api/world/purchases', {'itemId': item, 'payer': {'kind': 'treasury'}, 'requestId': f'arrange-buy-{n:03d}'})
        ids.append(got['owned']['id'])
    return world, ids[len(more):]


def placements(world):
    return {p['ownedId']: (p['col'], p['row'], p['rotation']) for p in world.call('GET', '/api/world')['layout']['placements']}


class Arranging:
    def __init__(self, s):
        self.s, self.page, self.panel = s, s.page, s.tid('office3d-arrange')
        self.note = s.tid('office3d-arrange-note')

    def open(self):
        self.s.tid('office3d-arrange-btn').click()
        expect(self.panel).to_be_visible()

    def row(self, owned):
        return self.page.locator(f'[data-owned-id="{owned}"]')

    def spot(self, fits, what):
        """Where to click for the first box of the picture that fits."""
        for _ in range(60):
            for s in self.page.evaluate(SPOTS):
                if fits(s):
                    return s['x'], s['y']
            self.page.wait_for_timeout(250)
        raise AssertionError((what, 'cannot be clicked in the picture', self.page.evaluate(SPOTS)))

    def piece(self, owned):
        return self.spot(lambda s: s['kind'] == 'piece' and s['ownedId'] == owned, owned)

    def selected(self, owned):
        expect(self.row(owned)).to_have_attribute('data-active', 'true')
        expect(self.page.locator('[data-owned-id][data-active]')).to_have_count(1)
        expect(self.row(owned).locator('.o3d-grid-item__pick')).to_have_attribute('aria-pressed', 'true')

    def none_selected(self):
        expect(self.page.locator('[data-owned-id][data-active]')).to_have_count(0)


def camera_rests(page):
    """What the view says of its camera, once it has said the same for a second."""
    was, same = page.evaluate(CAMERA), 0
    for _ in range(80):
        page.wait_for_timeout(250)
        now = page.evaluate(CAMERA)
        was, same = now, same + 1 if now == was else 0
        if same == 4:
            return now
    raise AssertionError(('the camera does not come to rest', was))


def check_arrange_by_clicks(browser, url, tmp, out):
    world, ids = furnished_world(more=('room.open-plan', 'room.lounge', 'facility.pet-corner', 'pet.corgi'))
    s = None
    try:
        s = Shop(browser, url, tmp, world, team=4, script=SAME_HALF_MINUTE)
        page = s.page
        s.tid('view-tab-3d').click()
        expect(s.tid('office3d-arrange-btn')).to_be_visible(timeout=20000)
        a = Arranging(s)
        a.open()
        for owned in ids:
            a.row(owned).get_by_role('button', name='摆上', exact=True).click()
            expect(a.row(owned)).to_have_attribute('data-state', 'placed')
        whole_room(s)

        # Selected from the picture, from the far end of the list.
        first = ids[0]
        a.panel.evaluate('(p) => { for (const e of [p, ...p.querySelectorAll("*")]) if (e.scrollHeight > e.clientHeight) e.scrollTop = e.scrollHeight; }')
        page.mouse.click(*a.piece(first))
        a.selected(first)
        expect(a.note).to_contain_text('选中了')
        assert page.evaluate(IN_SIGHT, first), 'the row of the clicked piece is not in sight'
        assert page.locator('[data-cell=active]').count() > 0, 'the grid map does not show it'
        page.wait_for_timeout(500)  # for the picture only: the marks are drawn with the next frame
        page.screenshot(path=str(out / 'arrange-picked.png'))

        # One cell further, saved.
        before = placements(world)[first]
        for way in ('往左挪一格', '往右挪一格', '往里挪一格', '往外挪一格'):
            a.row(first).get_by_role('button', name=way).click()
            if '挪不过去' not in a.note.inner_text():
                break
        expect(a.note).to_contain_text(way)
        for _ in range(60):
            if placements(world)[first] != before:
                break
            page.wait_for_timeout(100)
        after = placements(world)[first]
        assert abs(after[0] - before[0]) + abs(after[1] - before[1]) == 1, ('one cell', before, after)
        a.selected(first)

        # Built in: said, and the selection stays. The open floor lets go.
        sent = len(s.changes)
        page.mouse.click(*a.spot(lambda x: x['kind'] == 'fixed' and x['why'].startswith('工位'), 'a desk'))
        expect(a.note).to_contain_text('工位是办公室自带的')
        a.selected(first)
        box = page.locator('[data-testid=office3d] canvas').bounding_box()
        page.mouse.click(box['x'] + 30, box['y'] + box['height'] - 40)
        a.none_selected()
        expect(a.note).to_have_text('没有选中家具。')

        # A drag that begins on a piece is the camera's.
        was, (x, y) = camera_rests(page), a.piece(ids[1])
        page.mouse.move(x, y); page.mouse.down()
        page.mouse.move(x + 60, y + 10, steps=6); page.mouse.up()
        assert camera_rests(page) != was, 'the drag did not turn the camera'
        a.none_selected()
        whole_room(s)

        # Members and pets keep their clicks.
        key = s.tid('office3d-member-key').first
        who = page.evaluate("""(id) => { const b = window.__AO_OFFICE3D_STATS__.personBox(id), c = document.querySelector('[data-testid=office3d] canvas').getBoundingClientRect();
          return [c.left + (b.left + b.right) / 2, c.top + (b.top + b.bottom) / 2]; }""", key.get_attribute('data-member'))
        page.mouse.click(*who)
        expect(s.tid('office3d-card')).to_be_visible()
        page.keyboard.press('Escape')
        expect(s.tid('office3d-card')).to_have_count(0)
        if not a.panel.count():
            a.open()
        whole_room(s)
        s.tid('office3d-pet-key').focus()
        tag = s.tid('office3d-pet-tag')
        expect(tag).to_be_visible()
        for _ in range(8):  # it may be on its way
            b = tag.bounding_box()
            page.mouse.click(b['x'] + b['width'] / 2, b['y'] + b['height'] + 22)
            page.wait_for_timeout(150)
            if s.tid('office3d-pet-said').inner_text():
                break
            page.wait_for_timeout(700)
        expect(s.tid('office3d-pet-said')).not_to_have_text('')
        assert len(s.changes) == sent, ('clicks alone sent something', s.changes[sent:])

        # Still there after a reload; with the panel shut a click on it is nothing.
        page.reload(wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        if not s.tid('office3d-arrange-btn').count():
            s.tid('view-tab-3d').click()
        expect(s.tid('office3d-arrange-btn')).to_be_visible(timeout=20000)
        a.open()
        whole_room(s)
        spot = a.piece(first)
        s.tid('office3d-arrange-btn').click()
        expect(a.panel).to_have_count(0)
        page.mouse.click(*spot)
        page.wait_for_timeout(300)
        assert page.evaluate(STANDS)['cards'] == 0 and not a.panel.count()
        a.open()
        page.mouse.click(*a.piece(first))
        a.selected(first)
        assert placements(world)[first] == after, ('after the reload', after, placements(world)[first])
        assert not s.errors, s.errors
        print('PASS arrange by clicks: selected in the picture, list and map with it, one cell on and saved, the same after a reload; '
              'built in said, floor lets go, drag, members and pets as before', flush=True)
    except BaseException:
        if s:
            s.page.screenshot(path=str(out / 'arrange-failed.png'))
        raise
    finally:
        if s:
            s.page.close()
        world.close()
