"""「换装」 in the 3D office, checked in a browser: whoever is dressed is whole in the picture, however the panel was
opened. Part of scripts/verify-world-browser.py, which hands over its own way of opening a page."""
from playwright.sync_api import expect

# Where the member stands in the picture (window.__AO_OFFICE3D_STATS__.personBox, scene/OfficeCanvas.tsx) and what of
# the picture is free: below the toolbar, left of the panel. All in pixels of the page.
FREE = """id => {
  const box = window.__AO_OFFICE3D_STATS__?.personBox?.(id);
  const canvas = document.querySelector('[data-testid=office3d] canvas')?.getBoundingClientRect();
  if (!box || !canvas) return null;
  const panel = document.querySelector('[data-testid=wardrobe-panel]').getBoundingClientRect();
  const bar = document.querySelector('.o3d-toolbar').getBoundingClientRect();
  const at = { left: canvas.left + box.left, top: canvas.top + box.top, right: canvas.left + box.right, bottom: canvas.top + box.bottom };
  const free = { left: canvas.left, top: Math.max(canvas.top, bar.bottom), right: Math.min(canvas.right, panel.left), bottom: canvas.bottom };
  return { at, free, whole: at.left >= free.left && at.top >= free.top && at.right <= free.right && at.bottom <= free.bottom };
}"""


def settled(page, member):
    """The box once neither the person nor the camera is on the way any more: for a second nothing goes anywhere, though
    whoever stands there still breathes, looks about and moves their arms a little."""
    seen = []
    for _ in range(80):
        page.wait_for_timeout(150)
        now = page.evaluate(FREE, member)
        seen = [*seen[-7:], now] if now else []
        spread = [max(s['at'][k] for s in seen) - min(s['at'][k] for s in seen) for k in ('left', 'top', 'right', 'bottom')] if seen else []
        if len(seen) == 8 and max(spread) < 14:
            return now
    raise AssertionError(f'{member} never came to rest: {[s["at"] for s in seen]}')


def check_wardrobe_in_view(browser, url, tmp, out, world_page):
    """From the member card, where the camera already looks at the person at their desk, and from the toolbar; gliding
    and, with reduced motion, at once."""
    for motion in ('no-preference', 'reduce'):
        page, errors = world_page(browser, url, tmp)
        try:
            page.emulate_media(reduced_motion=motion)
            page.get_by_test_id('view-tab-3d').click()
            expect(page.get_by_test_id('office3d-wardrobe-btn')).to_be_visible(timeout=20000)
            if not page.get_by_test_id('office3d-zone-desks').count():
                print('SKIP wardrobe in view: 3D view without WebGL', flush=True)
                return
            page.wait_for_function('() => window.__AO_OFFICE3D_STATS__?.personBox', timeout=30000)
            panel = page.get_by_test_id('wardrobe-panel')
            keys = page.locator('[data-testid=office3d-member-key]')
            sizes = {}
            for i in range(keys.count()):
                keys.nth(i).focus(); page.keyboard.press('Enter')
                expect(page.get_by_test_id('office3d-card')).to_be_visible()
                page.wait_for_timeout(700)  # the camera has gone to them at their desk
                page.get_by_test_id('office3d-card-wardrobe').click()
                expect(panel).to_be_visible()
                member = panel.get_attribute('data-member')
                seen = settled(page, member)
                page.screenshot(path=str(out / f'wardrobe-from-card-{motion}-{i}.png'))
                assert seen['whole'], f'{member} from the card ({motion}): {seen}'
                sizes[member] = seen['at']['bottom'] - seen['at']['top']
                page.keyboard.press('Escape')
                expect(panel).to_have_count(0)
            page.get_by_test_id('office3d-wardrobe-btn').click()
            expect(panel).to_be_visible()
            member = panel.get_attribute('data-member')
            seen = settled(page, member)
            page.screenshot(path=str(out / f'wardrobe-from-toolbar-{motion}.png'))
            assert seen['whole'], f'{member} from the toolbar ({motion}): {seen}'
            assert abs(seen['at']['bottom'] - seen['at']['top'] - sizes[member]) < 25, f'as large from both: {seen}, {sizes}'
            assert not errors, errors
        finally:
            page.close()
    print('PASS wardrobe in view: whole beside the panel, from the card and from the toolbar, with and without motion', flush=True)
