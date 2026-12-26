"""The names over the people of the 3D office, under a pointer that does not move, for scripts/verify-desk-browser.py (block NP1).

check_names_hold(browser, start, out) opens the 3D view with 20, 5 and 1 stand-in people and puts the pointer on every name, on
several places of each, up to its edge. The page's own frames are held back meanwhile (FRAMES of world_shop_checks.py): nobody walks
and the camera stands, so whatever changes under the pointer, hovering changed it. It checks:
  - who is under the pointer is the same in every one of the next frames, and so is whose whole name is shown;
  - no name moves or changes its size because one is hovered, so the pointer going straight on to the next one finds it where it was;
  - what is shown covers the name it belongs to and is painted over every other name, all of it in sight, is not see-through, says the state as a picture and a word, and reads at 4.5:1 or
    better, light and dark;
  - a click there opens the card of whoever was shown.
"""
import json
from playwright.sync_api import expect
from world_shop_checks import CONTRAST, FRAMES

TEAMS = (20, 5, 1)
AWAY = (3, 3)  # the top bar of the page: no name comes there
LOOKS = 8  # frames looked at after every move of the pointer
# Only with the pointer away: so many frames on end without a change before the looking begins, and the most it may take. With
# reduced motion everything has a transition of 0.01 ms (index.css), so a name that changed its size, as when a card is
# closed, comes to it a frame late. While somebody is hovered nothing is waited for: every frame counts from the first.
QUIET, MOST = 10, 120
# Where on a name, in parts of half its width and half its height from the middle: the middle, inside, almost at the edge. A name
# is round at its ends, hence less than 0.7 of both at once.
SPOTS = ((0, 0), (-0.5, 0.3), (0.5, -0.3), (-0.94, 0), (0.94, 0), (0, -0.94), (0, 0.94), (-0.64, -0.64), (0.64, 0.64))

# Before FRAMES takes them: the frames of the browser itself, to look at the page by.
LOOK = """window.__frame = window.requestAnimationFrame.bind(window);
window.__names = () => Object.fromEntries([...document.querySelectorAll('[data-testid=desk-tag]:not([data-hidden])')].map((e) => {
  const b = e.getBoundingClientRect(); return [e.dataset.member, [b.x, b.y, b.width, b.height]]; }));
window.__under = (x, y) => document.elementFromPoint(x, y)?.closest('[data-testid=desk-tag]')?.dataset.member ?? null;
window.__shown = () => document.querySelector('[data-testid=desk-tag-raised]:not([data-hidden])')?.dataset.member ?? null;
window.__look = async ([x, y, n]) => { const seen = [];
  while (n-- > 0) { await new Promise((r) => window.__frame(r)); seen.push([window.__under(x, y), window.__shown(), JSON.stringify(window.__names())]); }
  return seen; };
window.__quiet = async ([n, most]) => { let was = '', same = 0;
  while (most-- > 0) { await new Promise((r) => window.__frame(r)); const now = JSON.stringify(window.__names()); same = now === was ? same + 1 : 0; was = now; if (same >= n) return true; }
  return false; };"""

# Of what is shown: does it cover the name it belongs to, how solid is it, its state as a picture and as a word, and what is
# painted over it anywhere. For that everything of the names meets the pointer for a moment, and every name is as high as one
# ever is (3: the one with the keyboard, TagLayer), all within one call, so that no frame and no hovering comes in between.
# Only the member's own mood may stand on the corner.
RAISED = """() => { const e = document.querySelector('[data-testid=desk-tag-raised]'), a = e.getBoundingClientRect();
  const b = document.querySelector(`[data-testid=desk-tag][data-member="${e.dataset.member}"]`).getBoundingClientRect();
  const c = document.createElement('canvas').getContext('2d'); c.fillStyle = getComputedStyle(e).backgroundColor; c.fillRect(0, 0, 1, 1);
  const word = e.querySelector('.o3d-status-word');
  const meets = document.head.appendChild(document.createElement('style')); meets.textContent = '.o3d-tags * { pointer-events: auto !important; } [data-testid=desk-tag] { z-index: 3 !important; }';
  const hidden = new Set(), round = a.height / 2;
  for (const [y, from] of [[a.top + 1.5, round], [a.top + round, 1.5], [a.bottom - 1.5, round]]) for (let x = a.left + from; x <= a.right - from; x += 3) {
    const top = document.elementFromPoint(x, y);
    if (!e.contains(top) && top?.closest('.o3d-mood')?.dataset.member !== e.dataset.member) hidden.add(top?.closest('[data-member]')?.dataset.member ?? top?.tagName ?? 'nothing');
  }
  meets.remove();
  return { covers: a.left <= b.left + 0.5 && a.top <= b.top + 0.5 && a.right >= b.right - 0.5 && a.bottom >= b.bottom - 0.5,
    hidden: [...hidden], solid: c.getImageData(0, 0, 1, 1).data[3], pictures: e.querySelectorAll('.o3d-tag__status svg').length, word: word?.offsetWidth ? word.textContent : '' }; }"""


def check_names_hold(browser, start, out):
    """`start` runs the fixture kernel for a scenario and gives its address and what connects a page to it."""
    with start('EMPTY') as (url, connect):
        names_of_all(browser, url, connect, out)


def names_of_all(browser, url, connect, out):
    said = []
    for team in TEAMS:
        page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN', color_scheme='light', reduced_motion='reduce')
        page.set_default_timeout(15000)
        errors = []
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
        page.add_init_script(LOOK + FRAMES + 'window.__AO_WORLD_FIXTURE__ = true; window.__AO_OFFICE3D_CLOCK__ = 600; window.__AO_OFFICE3D_TEAM__ = %d;' % team)
        try:
            page.goto(url, wait_until='domcontentloaded')
            connect(page)
            page.locator('[data-kernel-status=connected]').wait_for()
            page.get_by_test_id('view-tab-3d').click()
            said.append(f'{team} people: {names_hold(page, team)}')
            assert not errors, errors
        except BaseException:
            page.screenshot(path=str(out / f'names-hold-failed-{team}.png'))
            raise
        finally:
            page.close()
    print('PASS names hold: ' + ', '.join(said), flush=True)


def names_hold(page, team):
    expect(page.locator('[data-testid=desk-tag]:not([data-hidden])')).to_have_count(team, timeout=20000)
    page.mouse.move(*AWAY)
    # Everybody in place and the camera there: the names where they were for thirty frames on end.
    page.wait_for_function("""() => new Promise((done) => { let was = '', same = 0;
      const look = () => { const now = JSON.stringify(window.__names()); same = now === was ? same + 1 : 0; was = now; if (same >= 30) done(true); else window.__frame(look); };
      look(); })""", timeout=20000)
    page.evaluate('() => window.__hold()')

    def look(at):
        page.mouse.move(*at)
        return page.evaluate('(a) => window.__look(a)', [*at, LOOKS])

    def rest():
        """Nobody hovered: where every name is, the same in every frame."""
        page.mouse.move(*AWAY)
        assert page.evaluate('(a) => window.__quiet(a)', [QUIET, MOST]), (team, 'the names go on changing with the pointer away')
        seen = look(AWAY)
        assert all(s == [None, None, seen[0][2]] for s in seen), (team, 'the names do not rest with the pointer away', seen)
        return page.evaluate('() => window.__names()')

    def spots(box):
        x, y, w, h = box
        return [(x + w / 2 * (1 + a), y + h / 2 * (1 + b)) for a, b in SPOTS]

    def holds(who, at, names, what):
        seen = look(at)
        assert [s[0] for s in seen] == [who] * LOOKS, (team, who, at, what, 'who is under the pointer', [s[0] for s in seen])
        assert [s[1] for s in seen] == [who] * LOOKS, (team, who, at, what, 'whose name is shown', [s[1] for s in seen])
        moved = [n for s in seen for n, box in json.loads(s[2]).items() if box != names[n]]
        assert not moved, (team, who, at, what, 'hovering moved names', sorted(set(moved)))

    names = rest()
    assert len(names) == team, names
    looked = 0
    for who, box in names.items():
        for at in spots(box):
            assert rest() == names, (team, who, at, 'the names did not come back')
            assert page.evaluate('([x, y]) => window.__under(x, y)', list(at)) == who, (team, who, at, 'not on the name to begin with')
            holds(who, at, names, 'from outside')
            looked += 1
    # From one straight to the next, also where the whole name of the one before lies over it.
    for who, box in [*names.items(), *reversed(names.items())]:
        holds(who, spots(box)[0], names, 'from another name')
    least = 99
    for theme in ('light', 'dark'):
        page.emulate_media(color_scheme=theme)
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg=theme, polling=50)  # its frames are held back
        assert rest() == names, (team, theme, 'the names are somewhere else')
        for who, box in names.items():
            holds(who, spots(box)[0], names, theme)
            shown = page.evaluate(RAISED)
            assert not shown['hidden'], (team, who, theme, 'something lies over the whole name', shown['hidden'])
            assert shown['covers'] and shown['solid'] == 255 and shown['pictures'] == 1 and shown['word'], (team, who, theme, shown)
            least = min(least, page.evaluate(CONTRAST, '[data-testid=desk-tag-raised]'))
    assert least >= 4.5, (team, 'the contrast of a hovered name', least)
    # The click: at the edge, of a name that has just been read there.
    for who in names:
        now = rest()  # a card that was open leaves the names where they are, which need not be where they were
        at = spots(now[who])[3]
        holds(who, at, now, 'before a click')
        page.mouse.down()
        page.mouse.up()
        expect(page.get_by_test_id('office3d-card')).to_have_count(1)
        opened = page.eval_on_selector_all('[data-testid=desk-tag][data-selected]', 'all => all.map((e) => e.dataset.member)')
        assert opened == [who], (team, who, 'the card is somebody else\'s', opened)
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('office3d-card')).to_have_count(0)
    return f'{looked} places on {len(names)} names, {LOOKS} frames each, contrast {least}'
