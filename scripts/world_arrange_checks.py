"""「布置办公室」 by clicking in the picture (block ARR), in a real page for scripts/verify-world-browser.py.

check_arrange_by_clicks(browser, url, tmp, out) opens one page on the fixture kernel, with the fake world kernel of
scripts/ui-screenshots-world.mts answering /api/world. With real presses of the mouse on the canvas it checks:
  - a click on a piece selects it: its row is the selected one and comes into sight, the grid map shows it, the marks stand;
  - one cell further by its row's button is saved by the world, and piece and place are the same after a reload;
  - something built in says why it stays, and the selection stays; the open floor lets go of it;
  - a drag that begins on a piece turns the camera and selects nothing; members and pets keep their own clicks;
  - with the panel shut a click on a piece is nothing at all.
check_arrange_endings(browser, url, tmp, out), on a page of its own, checks what is said when a change does not simply go through,
always read where it is in sight at the foot of the panel, with the list at its head and scrolled to its end:
  - refused, overtaken by another page, without an answer: never called done, the reason or "not known", and in the end the word of the world;
  - a double click on 收起 puts one piece away; a search that leaves the selected piece out keeps its row on top.
check_arrange_turned(browser, url, tmp, out), on a page of its own: a long piece turned a quarter is found by a click on either
of the ends it has turned to, and the marks stand around those cells; another piece clicked, the marks go to that one.
Where things are in the picture comes from the page (window.__AO_OFFICE3D_STATS__: arrangeSpots, arrangePoint, arrangeMarks, personBox).
"""
import json
import re
from urllib.error import HTTPError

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


# What the foot of the panel says, and whether all of it is in sight there: inside the panel and on top.
FOOT = """() => {
  const foot = document.querySelector('.o3d-arrange-foot'), panel = document.querySelector('[data-testid=office3d-arrange]');
  const f = foot.getBoundingClientRect(), p = panel.getBoundingClientRect(), on = document.elementFromPoint(f.left + f.width / 2, f.bottom - 3);
  // The parts with something to tell apart, by the sign drawn before their words.
  const signs = Object.fromEntries(['refused', 'unsaved'].map(k => [k, [...foot.querySelectorAll(`[data-testid=office3d-arrange-${k}] > svg`)]
    .filter(s => s.getBoundingClientRect().width > 8 && getComputedStyle(s).visibility === 'visible').map(s => s.innerHTML).join()]));
  return { signs, text: foot.innerText, sight: f.height > 10 && f.top >= p.top && f.bottom <= p.bottom + 1 && foot.contains(on) };
}"""
SCROLL = "(end) => { const p = document.querySelector('[data-testid=office3d-arrange]'); p.scrollTop = end ? p.scrollHeight : 0; }"
# The frame of the selected row and the rows that are not laid out while out of sight, as the browser has them.
ROW_STYLE = """(id) => { const s = getComputedStyle(document.querySelector(`[data-owned-id="${id}"]`)); return [s.boxShadow !== 'none', s.contentVisibility]; }"""


class Line:
    """The way to the world: `write` answers a change in its place, `read` a look at the world."""
    def __init__(self, page):
        self.write = self.read = None
        page.route('**/api/world/layout/**', lambda r: (self.write or type(r).fallback)(r) if r.request.method != 'GET' else r.fallback())
        page.route('**/api/world', lambda r: (self.read or type(r).fallback)(r))


def check_arrange_endings(browser, url, tmp, out):
    world, ids = furnished_world(more=('room.open-plan', 'room.lounge'))
    s = None
    try:
        s = Shop(browser, url, tmp, world, team=4, script=SAME_HALF_MINUTE)
        page = s.page
        s.tid('view-tab-3d').click()
        expect(s.tid('office3d-arrange-btn')).to_be_visible(timeout=20000)
        a = Arranging(s)
        a.open()
        for owned in ids[:4]:
            a.row(owned).get_by_role('button', name='摆上', exact=True).click()
            expect(a.row(owned)).to_have_attribute('data-state', 'placed')
            expect(a.row(owned)).not_to_have_attribute('data-saving', re.compile('.'))
        line = Line(page)
        piece, other = ids[0], ids[1]
        turn = a.row(piece).get_by_role('button', name='转 90 度')
        lost = lambda r: r.abort()
        refused = lambda r: r.fulfill(status=409, content_type='application/json', body=json.dumps({'code': 'PLACEMENT_LIMIT', 'error': '满了'}))

        def foot(*words, never=()):
            """The foot says all of it, in sight with the list at its head and at its end, and none of `never`."""
            for end in (False, True):
                for _ in range(100):
                    page.evaluate(SCROLL, end)
                    now = page.evaluate(FOOT)
                    if now['sight'] and all(w in now['text'] for w in words):
                        break
                    page.wait_for_timeout(100)
                assert now['sight'] and all(w in now['text'] for w in words), (words, 'at the end' if end else 'at the head', now)
                assert not any(w in now['text'] for w in never), ('said too much', never, now)
            return now['signs']

        a.row(piece).locator('.o3d-grid-item__pick').click()
        a.selected(piece)
        assert page.evaluate(ROW_STYLE, piece) == [True, 'auto'], page.evaluate(ROW_STYLE, piece)

        # Refused.
        was = placements(world)[piece]
        line.write = refused
        turn.click()
        not_moved = foot('没挪成', '已经摆满了', never=('转了 90°。',))['refused']
        assert placements(world)[piece] == was
        a.selected(piece)

        # Without an answer: not known; read again it is not there; then it goes through.
        line.write = line.read = lost
        turn.click()
        not_known = foot('不知道', '有没有转成', '没收到本地服务的回答', never=('转了 90°。',))['unsaved']
        assert not_moved and not_known and not_moved != not_known, ('each with a sign of its own, not by colour alone', not_moved, not_known)
        expect(a.row(piece)).to_contain_text('不知道存没存上')
        line.write = line.read = None
        s.tid('office3d-arrange-unsaved').get_by_role('button', name='再试一次').click()
        foot('转了 90°。', never=('不知道',))
        assert placements(world)[piece] == (*was[:2], (was[2] + 90) % 360)

        # Stored, but the answer got lost: read again it is there, and it is not sent twice.
        line.write = lambda r: (r.fetch(url=world.base + r.request.url[len(url) - 1:]), r.abort())
        sent = len(s.changes)
        turn.click()
        foot('转了 90°。', never=('不知道',))
        assert placements(world)[piece] == (*was[:2], (was[2] + 180) % 360) and len(s.changes) <= sent + 1
        line.write = None

        # Another page put it away meanwhile: it is not here any more, nothing is selected, and it is not put out again.
        rev = world.call('GET', '/api/world')['layout']['revision']
        world.call('DELETE', f'/api/world/layout/placements/{piece}?revision={rev}')
        turn.click()
        foot('布置刚在别处改过，已换成最新的样子', '已经不在办公室里了，没挪成', never=('转了 90°。',))
        page.screenshot(path=str(out / 'arrange-overtaken.png'))
        a.none_selected()
        assert piece not in placements(world)
        s.tid('office3d-arrange-refused').get_by_role('button', name='知道了').click()

        # A real double click on 收起: one piece.
        before = placements(world)
        away = a.row(other).get_by_role('button', name='收回仓库')
        away.scroll_into_view_if_needed()
        box = away.bounding_box()
        page.mouse.dblclick(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        foot('收回仓库了。')
        page.wait_for_timeout(300)
        assert len(placements(world)) == len(before) - 1, ('one press, one piece', before, placements(world))

        # A kind that leaves the selected piece out: its row stays, on top.
        left = next(i for i in ids if i in placements(world))
        a.row(left).locator('.o3d-grid-item__pick').click()
        a.selected(left)
        kinds = a.panel.get_by_role('group', name='只看哪一类家具').get_by_role('button')
        for n in range(1, kinds.count()):
            kinds.nth(n).click()
            a.selected(left)
            if s.tid('office3d-arrange-left').count():
                break
        expect(s.tid('office3d-arrange-left')).to_contain_text('当前选中，不在筛选结果里')
        a.panel.get_by_role('tab', name='装修').click()
        a.panel.get_by_role('tab', name='家具').click()
        a.none_selected()
        assert not s.errors, s.errors
        print('PASS arrange endings: refused, not known, overtaken and gone are said in sight and never called done; a lost answer is '
              'read again and not sent twice; a double click puts one piece away; the selected row stays through a filter', flush=True)
    except BaseException:
        if s:
            s.page.screenshot(path=str(out / 'arrange-endings-failed.png'))
        raise
    finally:
        if s:
            s.page.close()
        world.close()


CELL = 0.4  # metres, packages/ui/src/office3d/logic/furnitureGrid.ts


def put_out(world, owned, col, row, rotation):
    """Whether the world takes the piece there."""
    revision = world.call('GET', '/api/world')['layout']['revision']
    try:
        world.call('PUT', f'/api/world/layout/placements/{owned}', {'col': col, 'row': row, 'rotation': rotation, 'revision': revision})
        return True
    except HTTPError as e:
        assert e.code == 409, e
        return False


def check_arrange_turned(browser, url, tmp, out):
    world, (sofa, plant) = furnished_world(('furniture.lounge-sofa-long', 'furniture.plant-small'), more=('room.open-plan', 'room.lounge'))
    s = None
    try:
        # Three cells by one, turned a quarter: with free floor on every side, so that nothing stands before it.
        free = lambda col, row: all(put_out(world, sofa, col + dc, row + dr, 90) for dr in (-1, 0, 2) for dc in (-1, 0, 1, 2))
        col, row = next((c, r) for r in range(1, 40) for c in range(1, 40) if free(c, r))
        assert put_out(world, plant, col + 2, row, 0) and put_out(world, sofa, col, row, 90)
        s = Shop(browser, url, tmp, world, team=4, script=SAME_HALF_MINUTE)
        page = s.page
        s.tid('view-tab-3d').click()
        expect(s.tid('office3d-arrange-btn')).to_be_visible(timeout=20000)
        a = Arranging(s)
        a.open()
        expect(a.row(sofa)).to_have_attribute('data-state', 'placed')
        whole_room(s)
        a.piece(plant)
        # The room's grid, from the small plant alone: what is asked of the sofa does not come from its own box.
        px, pz = next(x['room'] for x in page.evaluate('() => window.__AO_OFFICE3D_STATS__.arrangeSpots()') if x.get('ownedId') == plant)
        x, z = px - 2 * CELL, pz

        def marks(at_x, at_z):
            """The brackets, once the arrow is over that point of the room: the picture follows the list a moment later."""
            for _ in range(50):
                *corners, arrow = page.evaluate('() => window.__AO_OFFICE3D_STATS__.arrangeMarks()') or [None]
                if arrow and abs(arrow[0] - at_x) < 0.01 and abs(arrow[1] - at_z) < 0.01:
                    return corners
                page.wait_for_timeout(100)
            raise AssertionError(('the arrow is not over what is selected', at_x, at_z, arrow))

        def click(at_x, at_z):
            """A press on that point of the room, a little above the floor, once nobody stands there."""
            for _ in range(60):
                spot = page.evaluate("""([x, z]) => {
                  const canvas = document.querySelector('[data-testid=office3d] canvas'), at = canvas.getBoundingClientRect(), stats = window.__AO_OFFICE3D_STATS__, s = stats.arrangePoint(x, 0.12, z);
                  const near = [...document.querySelectorAll('[data-testid=office3d-member-key]')].map(k => stats.personBox(k.dataset.member)).filter(Boolean)
                    .some(b => s.x > b.left - 12 && s.x < b.right + 12 && s.y > b.top - 12 && s.y < b.bottom + 12);
                  return !near && document.elementFromPoint(at.left + s.x, at.top + s.y) === canvas ? [at.left + s.x, at.top + s.y] : null; }""", [at_x, at_z])
                if spot:
                    return page.mouse.click(*spot)
                page.wait_for_timeout(250)
            raise AssertionError(('cannot be clicked in the picture', at_x, at_z))

        for end in (0, 2):
            click(x, z + end * CELL)
            a.selected(sofa)
            corners = marks(x, z + CELL)
            assert len(corners) == 4 and all(abs(cx - x) < CELL / 2 and -CELL / 2 < cz - z < 2.5 * CELL for cx, cz in corners), ('around the turned cells', x, z, corners)
            assert max(cz for _, cz in corners) - min(cz for _, cz in corners) > 2 * CELL, corners
            page.mouse.click(*a.piece(plant))
            a.selected(plant)
            assert all(abs(mx - px) < CELL / 2 and abs(mz - pz) < CELL / 2 for mx, mz in marks(px, pz)), ('the marks go along', px, pz)
        assert not s.errors, s.errors
        print('PASS arrange turned: a long piece turned a quarter is found at both the ends it turned to, with the marks around it; '
              'another one clicked, they go there', flush=True)
    except BaseException:
        if s:
            s.page.screenshot(path=str(out / 'arrange-turned-failed.png'))
        raise
    finally:
        if s:
            s.page.close()
        world.close()
