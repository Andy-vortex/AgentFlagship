"""Real Chromium against the isolated fixture kernel (EMPTY scenario); no model calls, only local requests.

Verifies 3D office speech bubbles and mood chips (WU7-R):
- Page A (8 members): 4 capped bubbles whose content matches each speaker's name tag status, anchored directly
  above their own tag (tier 1 clear of other tags, or tier 2 over other tags with click-through), balanced 2-line
  wrapping, opaque >= 0.96, aria-hidden with no live region, status icon count intact; screenshots at light 1440,
  dark 1440, light 1024.
- Page A2 (20 members): same 4 bubbles in a crowded 20-person room, verifying tier 1/2 anchor rules and
  document.elementFromPoint click-through on covered tags; screenshot at light 1440.
- Page B: non-held bubble appears with hello mood icon and disappears within 8 s (no fixed sleep).
- Page C: lunch window (12:30) shows 0 bubbles on open and 3 Moon+Zz lunch chips pinned to the top-right corner
  of each resting member's own name tag, or right beside it when the corner would lie on a neighbour's name tag;
  screenshots at light 1440 and dark 1440.

Usage: python3 scripts/verify-office3d-bubbles.py OUT
"""
import json, os, re, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, stop_fixture
from playwright.sync_api import expect, sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)


def fixture_env(tmp):
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    return env


def intersects(a, b):
    return (
        a['x'] < b['x'] + b['width']
        and b['x'] < a['x'] + a['width']
        and a['y'] < b['y'] + b['height']
        and b['y'] < a['y'] + a['height']
    )


def parse_alpha(bg_color):
    m = re.match(r'rgba\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*,\s*([0-9.]+)\s*\)', bg_color or '')
    if m:
        return float(m.group(1))
    if (bg_color or '').startswith('rgb('):
        return 1.0
    return 0.0


def open_3d(page, url, tmp):
    page.goto(url, wait_until='domcontentloaded')
    connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()
    page.get_by_test_id('view-tab-3d').click()
    page.locator('[data-testid=office3d] canvas').wait_for(state='visible', timeout=20000)
    assert page.get_by_test_id('office3d-fallback').count() == 0, 'WebGL fallback rendered instead of 3D canvas'
    page.locator('[data-testid=desk-tag]:not([data-hidden])').first.wait_for(state='visible', timeout=20000)


# True once the picture stands for the view as it is at that moment: the tags were placed for its size, and the camera has arrived
# for this size and this height of the toolbar (data-camera-view, written on arriving). After a resize the page has its new size
# at once, the tags follow with the next drawn frame, and then the camera glides for most of a second and takes them along.
STANDS = """(() => {
            const view = document.querySelector('[data-testid="office3d"]');
            const layer = view.querySelector('.o3d-tags');
            const box = layer.getBoundingClientRect();
            const size = `${Math.round(box.width)}x${Math.round(box.height)}`;
            const toolbar = parseFloat(view.style.getPropertyValue('--o3d-top'));
            return layer.dataset.view === size && view.dataset.cameraView === `${size}+${toolbar}`;
        })()"""


def inspect_bubbles(page, selector):
    """Measures in one go, and only while the picture stands (STANDS)."""
    return page.wait_for_function(
        """(sel) => {
            if (!%s) return null;
            const boxOf = (el) => {
                const r = el.getBoundingClientRect();
                return { x: r.left, y: r.top, width: r.width, height: r.height };
            };
            const lineWidthsOf = (el) => {
                const textEl = el.querySelector('.o3d-bubble__text');
                if (!textEl) return [];
                const range = document.createRange();
                range.selectNodeContents(textEl);
                const rects = [...range.getClientRects()].filter(r => r.width > 0.5 && r.height > 0.5);
                const lines = [];
                for (const r of rects) {
                    const existing = lines.find(l => Math.abs(l.top - r.top) < Math.max(4, r.height * 0.5));
                    if (existing) {
                        existing.left = Math.min(existing.left, r.left);
                        existing.right = Math.max(existing.right, r.right);
                    } else {
                        lines.push({ top: r.top, left: r.left, right: r.right });
                    }
                }
                lines.sort((a, b) => a.top - b.top);
                return lines.map(l => l.right - l.left);
            };
            const viewEl = document.querySelector('[data-testid="office3d"]');
            const toolbarEl = document.querySelector('.o3d-toolbar');
            const tags = [...document.querySelectorAll('[data-testid="desk-tag"]:not([data-hidden])')].map(el => ({
                member: el.getAttribute('data-member'),
                status: el.getAttribute('data-status'),
                rect: boxOf(el),
                zIndex: Number(getComputedStyle(el).zIndex) || 0,
                statusSvgCount: el.querySelectorAll('.o3d-tag__status svg').length,
            }));
            const tagByMember = new Map(tags.map(t => [t.member, t]));
            const items = [...document.querySelectorAll(sel)].map(el => {
                const r = boxOf(el);
                const cs = getComputedStyle(el);
                const member = el.getAttribute('data-member');
                const centerEl = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
                const overlapHits = [];
                for (const t of tags) {
                    if (t.member === member) continue;
                    const ix1 = Math.max(r.x, t.rect.x);
                    const iy1 = Math.max(r.y, t.rect.y);
                    const ix2 = Math.min(r.x + r.width, t.rect.x + t.rect.width);
                    const iy2 = Math.min(r.y + r.height, t.rect.y + t.rect.height);
                    if (ix2 - ix1 > 2 && iy2 - iy1 > 2) {
                        const hit = document.elementFromPoint((ix1 + ix2) / 2, (iy1 + iy2) / 2);
                        const hitTag = hit ? hit.closest('[data-testid="desk-tag"]') : null;
                        const hitBubble = hit ? hit.closest('[data-testid="office3d-bubble"]') : null;
                        overlapHits.push({
                            coveredMember: t.member,
                            hitTagMember: hitTag ? hitTag.getAttribute('data-member') : null,
                            hitBubble: Boolean(hitBubble),
                        });
                    }
                }
                return {
                    member,
                    kind: el.getAttribute('data-kind'),
                    mood: el.getAttribute('data-mood'),
                    tier: Number(el.getAttribute('data-tier')) || 0,
                    text: el.textContent,
                    rect: r,
                    bg: cs.backgroundColor,
                    zIndex: Number(cs.zIndex) || 0,
                    pointerEvents: cs.pointerEvents,
                    lineWidths: lineWidthsOf(el),
                    centerHitsBubble: Boolean(centerEl && centerEl.closest('[data-testid="office3d-bubble"]')),
                    overlapHits,
                    ownTag: tagByMember.get(member) || null,
                    ariaHiddenAncestor: Boolean(el.closest('[aria-hidden="true"]')),
                    hasLiveOrRole: Boolean(
                        el.hasAttribute('aria-live') || el.hasAttribute('role')
                        || el.querySelector('[aria-live], [role]')
                    ),
                };
            });
            return {
                view: viewEl ? boxOf(viewEl) : null,
                toolbar: toolbarEl ? boxOf(toolbarEl) : null,
                items,
                tags,
            };
        }""" % STANDS,
        arg=selector,
        timeout=15000,
    ).json_value()


def verify_bubbles(page, selector, expected_count=None, check_line_balance=True):
    if expected_count is not None:
        expect(page.locator(selector)).to_have_count(expected_count, timeout=15000)
    data = inspect_bubbles(page, selector)
    view = data['view']
    toolbar = data['toolbar']
    items = data['items']
    tags = data['tags']
    assert view is not None, 'office3d view not found'
    if expected_count is not None:
        assert len(items) == expected_count, f'expected {expected_count} visible bubbles, got {len(items)}'
    max_tag_z = max((t['zIndex'] for t in tags), default=0)

    for i, item in enumerate(items):
        r = item['rect']
        assert r['width'] > 0 and r['height'] > 0, f'empty rect for {item}'
        assert r['x'] >= view['x'] - 1 and r['y'] >= view['y'] - 1, f'outside top/left view: {item}'
        assert r['x'] + r['width'] <= view['x'] + view['width'] + 1, f'outside right view: {item}'
        assert r['y'] + r['height'] <= view['y'] + view['height'] + 1, f'outside bottom view: {item}'
        if toolbar and toolbar['height'] > 0:
            assert not intersects(r, toolbar), f'overlaps toolbar: {item} vs {toolbar}'
        assert item['pointerEvents'] == 'none', f'bubble must have pointer-events: none: {item}'
        assert not item['centerHitsBubble'], f'elementFromPoint must not hit bubble: {item}'
        assert parse_alpha(item['bg']) >= 0.96, f'bubble bg opacity < 0.96: {item["bg"]}'
        assert item['zIndex'] > max_tag_z, f'bubble z-index {item["zIndex"]} not above max tag z-index {max_tag_z}'

        own = item['ownTag']
        assert own is not None, f'no visible own tag for {item["member"]}'
        own_r = own['rect']
        assert not intersects(r, own_r), f'bubble overlaps own tag {item["member"]}: {r} vs {own_r}'
        vdist = own_r['y'] - (r['y'] + r['height'])
        assert 0 <= vdist <= 60, f'{item["member"]} vertical gap to own tag out of [0, 60]: {vdist:.1f}px'
        anchor_x = own_r['x'] + own_r['width'] / 2
        assert r['x'] <= anchor_x <= r['x'] + r['width'], (
            f'{item["member"]} anchor_x {anchor_x:.1f} outside bubble [{r["x"]:.1f}, {r["x"] + r["width"]:.1f}]'
        )

        assert item['tier'] in (1, 2), f'invalid tier for {item["member"]}: {item["tier"]}'
        if item['tier'] == 1:
            for tag in tags:
                assert not intersects(r, tag['rect']), f'tier 1 bubble overlaps tag {tag["member"]}: {r} vs {tag["rect"]}'
        for hit in item['overlapHits']:
            assert not hit['hitBubble'], f'covered tag click-through hit bubble: {hit}'
            assert hit['hitTagMember'] is not None, f'covered tag click-through missed desk-tag: {hit}'

        for j in range(i + 1, len(items)):
            assert not intersects(r, items[j]['rect']), f'two bubbles overlap: {item} vs {items[j]}'

        if check_line_balance and len(item['lineWidths']) >= 2:
            ratio = item['lineWidths'][1] / max(1.0, item['lineWidths'][0])
            assert ratio >= 0.40, f'{item["member"]} unbalanced 2-line wrap: {item["lineWidths"]} (ratio={ratio:.2f})'

    return items, tags


def tier_summary(items):
    return ', '.join(f'{it["member"]}:T{it["tier"]}' for it in items)


def new_local_page(browser, url, init_script, viewport=(1440, 900)):
    page = browser.new_page(viewport={'width': viewport[0], 'height': viewport[1]}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    page.add_init_script(init_script)
    return page, errors


DEMO_FACTS = [
    {'id': 'claude', 'kind': 'start', 'title': '整理登录页的表单校验', 'tone': 'energetic'},
    {'id': 'gemini', 'kind': 'approval', 'tone': 'warm'},
    {'id': 'qwen', 'kind': 'start', 'title': '一个特别特别长的任务标题用来检查截断效果<b>x</b>', 'tone': 'formal'},
    {'id': 'kimi', 'kind': 'waitQueue', 'tone': 'humorous'},
    {'id': 'opencode', 'kind': 'lunch', 'tone': 'energetic'},
]


def run_page_a(browser, url, tmp):
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 600;'
        'window.__AO_OFFICE3D_TEAM__ = 8;'
        f'window.__AO_OFFICE3D_SAY__ = {json.dumps({"hold": True, "facts": DEMO_FACTS}, ensure_ascii=False)};'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        sel = '[data-testid=office3d-bubble]:not([data-hidden])'
        items, tags = verify_bubbles(page, sel, 4)
        by_member = {it['member']: it for it in items}
        assert set(by_member.keys()) == {'gemini', 'claude', 'qwen', 'kimi'}, f'unexpected members: {by_member.keys()}'
        expected_text = {
            'gemini': '方案写好啦，等你点头～',
            'claude': '「整理登录页的表单校验」交给我！冲！',
            'qwen': '已开始处理「一个特别特别长的任务标题…」',
            'kimi': '乖乖排队中',
        }
        for member_id, want in expected_text.items():
            assert by_member[member_id]['text'] == want, f'{member_id}: got {by_member[member_id]["text"]!r}, want {want!r}'
            assert by_member[member_id]['ariaHiddenAncestor'], f'{member_id} missing aria-hidden ancestor'
            assert not by_member[member_id]['hasLiveOrRole'], f'{member_id} must not have aria-live or role'
        for tag in tags:
            assert tag['statusSvgCount'] == 1, f'tag {tag["member"]} status svg count = {tag["statusSvgCount"]}'

        page.screenshot(path=str(out / 'bubbles-light-1440.png'))
        print(f'SHOT bubbles-light-1440.png: requested=4 visible={len(items)} [{tier_summary(items)}]', flush=True)

        page.emulate_media(color_scheme='dark')
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='dark', timeout=5000)
        items_dark, _ = verify_bubbles(page, sel, 4)
        page.screenshot(path=str(out / 'bubbles-dark-1440.png'))
        print(f'SHOT bubbles-dark-1440.png: requested=4 visible={len(items_dark)} [{tier_summary(items_dark)}]', flush=True)

        page.emulate_media(color_scheme='light')
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='light', timeout=5000)
        page.set_viewport_size({'width': 1024, 'height': 768})
        page.wait_for_function('() => window.innerWidth === 1024', timeout=5000)
        items_1024, _ = verify_bubbles(page, sel)
        visible_1024 = len(items_1024)
        assert 1 <= visible_1024 <= 4, f'unexpected bubble count at 1024: {visible_1024}'
        page.screenshot(path=str(out / 'bubbles-light-1024.png'))
        print(f'SHOT bubbles-light-1024.png: requested=4 visible={len(items_1024)} [{tier_summary(items_1024)}]', flush=True)

        assert not errors, f'Page A pageerrors: {errors}'
        print(f'PASS A: 4 bubbles verified (light 1440, dark 1440, light 1024 with {visible_1024} visible)', flush=True)
    finally:
        page.close()


def run_page_a20(browser, url, tmp):
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 600;'
        'window.__AO_OFFICE3D_TEAM__ = 20;'
        f'window.__AO_OFFICE3D_SAY__ = {json.dumps({"hold": True, "facts": DEMO_FACTS}, ensure_ascii=False)};'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        sel = '[data-testid=office3d-bubble]:not([data-hidden])'
        expect(page.locator(sel).first).to_be_visible(timeout=15000)
        items, _ = verify_bubbles(page, sel, expected_count=None)
        assert 1 <= len(items) <= 4, f'unexpected bubble count in 20-member room: {len(items)}'
        page.screenshot(path=str(out / 'bubbles-20-light-1440.png'))
        print(f'SHOT bubbles-20-light-1440.png: requested=4 visible={len(items)} [{tier_summary(items)}]', flush=True)
        assert not errors, f'Page A20 pageerrors: {errors}'
        print(f'PASS A20: 20-member room verified ({len(items)} visible: {tier_summary(items)})', flush=True)
    finally:
        page.close()


def run_page_b(browser, url, tmp):
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 600;'
        'window.__AO_OFFICE3D_TEAM__ = 8;'
        f'window.__AO_OFFICE3D_SAY__ = {json.dumps({"facts": [{"id": "claude", "kind": "arrive", "tone": "warm"}]}, ensure_ascii=False)};'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        bubble = page.locator('[data-testid=office3d-bubble]:not([data-hidden])')
        expect(bubble).to_have_count(1, timeout=5000)
        expect(bubble).to_have_text('我来啦～')
        expect(bubble).to_have_attribute('data-mood', 'hello')
        expect(bubble).to_have_count(0, timeout=8000)
        assert not errors, f'Page B pageerrors: {errors}'
        print('PASS B: arrival bubble appeared with hello mood and expired within 8s', flush=True)
    finally:
        page.close()


def verify_lunch_chips(page):
    sel = '[data-testid=office3d-mood][data-mood=lunch]:not([data-hidden])'
    expect(page.locator(sel)).to_have_count(3, timeout=15000)
    data = page.wait_for_function(
        """(sel) => {
            if (!%s) return null;
            const boxOf = (el) => {
                const r = el.getBoundingClientRect();
                return { x: r.left, y: r.top, width: r.width, height: r.height };
            };
            const viewEl = document.querySelector('[data-testid="office3d"]');
            const toolbarEl = document.querySelector('.o3d-toolbar');
            const tags = new Map(
                [...document.querySelectorAll('[data-testid="desk-tag"]:not([data-hidden])')]
                    .map(el => [el.getAttribute('data-member'), boxOf(el)])
            );
            // The lines of words of every tag: name and status.
            const words = [...document.querySelectorAll('[data-testid="desk-tag"]:not([data-hidden])')].flatMap(el => {
                const lines = [];
                const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
                while (walk.nextNode()) {
                    const range = document.createRange();
                    range.selectNodeContents(walk.currentNode);
                    for (const r of range.getClientRects()) {
                        if (r.width > 0.5 && r.height > 0.5) lines.push({ member: el.getAttribute('data-member'), text: walk.currentNode.data, x: r.left, y: r.top, width: r.width, height: r.height });
                    }
                }
                return lines;
            });
            const chips = [...document.querySelectorAll(sel)].map(el => ({
                member: el.getAttribute('data-member'),
                text: (el.textContent || '').trim(),
                title: el.getAttribute('title'),
                ariaLabel: el.getAttribute('aria-label'),
                svgCount: el.querySelectorAll('svg').length,
                pointerEvents: getComputedStyle(el).pointerEvents,
                rect: boxOf(el),
                ownTag: tags.get(el.getAttribute('data-member')) || null,
            }));
            return {
                view: viewEl ? boxOf(viewEl) : null,
                toolbar: toolbarEl ? boxOf(toolbarEl) : null,
                chips,
                tags: [...tags].map(([member, rect]) => ({ member, rect })),
                words,
            };
        }""" % STANDS,
        arg=sel,
        timeout=15000,
    ).json_value()
    view = data['view']
    toolbar = data['toolbar']
    chips = data['chips']
    assert view is not None
    assert len(chips) == 3
    for chip in chips:
        r = chip['rect']
        own = chip['ownTag']
        assert own is not None, f'missing own tag for lunch chip {chip["member"]}'
        assert chip['text'] == 'Zz', f'expected Zz text, got {chip["text"]!r}'
        assert chip['svgCount'] == 1, f'expected 1 moon svg, got {chip["svgCount"]}'
        assert chip['title'] == '午休中', f'expected title 午休中, got {chip["title"]!r}'
        assert chip['ariaLabel'] == '午休中', f'expected aria-label 午休中, got {chip["ariaLabel"]!r}'
        assert chip['pointerEvents'] == 'none', f'lunch chip must have pointer-events: none'
        assert r['x'] >= view['x'] - 1 and r['y'] >= view['y'] - 1
        assert r['x'] + r['width'] <= view['x'] + view['width'] + 1
        assert r['y'] + r['height'] <= view['y'] + view['height'] + 1
        if toolbar and toolbar['height'] > 0:
            assert not intersects(r, toolbar), f'lunch chip overlaps toolbar: {chip}'
        # Pinned to the top-right corner of its own tag (~6px overlap), unless a neighbour's tag is there.
        corner = {'x': own['x'] + own['width'] + 6 - r['width'], 'y': own['y'] + 6 - r['height'], 'width': r['width'], 'height': r['height']}
        neighbours = [t for t in data['tags'] if t['member'] != chip['member']]
        in_the_way = [t for t in neighbours if intersects(corner, t['rect'])]
        for t in neighbours:
            assert not intersects(r, t['rect']), f'lunch chip on the tag of {t["member"]}: {chip} {t}'
        if in_the_way:
            for line in data['words']:
                assert not intersects(r, line), f'lunch chip on the words {line["text"]!r} of {line["member"]}: {chip} {line}'
            # It moved, and only for that: still right at its own tag (a gap of 2px, rounded).
            near = {'x': own['x'] - 4, 'y': own['y'] - 4, 'width': own['width'] + 8, 'height': own['height'] + 8}
            assert intersects(r, near), f'lunch chip away from its own tag: {chip}'
            print(f'  {chip["member"]}: beside its corner, where the tag of {", ".join(t["member"] for t in in_the_way)} is', flush=True)
            continue
        assert intersects(r, own), f'lunch chip must sit on own tag corner: {chip}'
        assert abs((r['x'] + r['width']) - (own['x'] + own['width'] + 6)) <= 4, f'lunch chip x misaligned: {chip}'
        assert abs((r['y'] + r['height']) - (own['y'] + 6)) <= 4, f'lunch chip y misaligned: {chip}'
    return chips


def run_page_c(browser, url, tmp):
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 750;'
        # The Zz goes with who is asleep in the picture: from this moment all three resting members doze for 4.5 minutes.
        'window.__AO_OFFICE3D_IDLE_CLOCK__ = 241291530000;'
        'window.__AO_OFFICE3D_TEAM__ = 8;'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        expect(page.locator('[data-testid=office3d-bubble]:not([data-hidden])')).to_have_count(0, timeout=5000)
        chips_light = verify_lunch_chips(page)
        page.screenshot(path=str(out / 'lunch-light-1440.png'))
        print(f'SHOT lunch-light-1440.png: requested=0 bubbles, 3 lunch chips ({", ".join(c["member"] for c in chips_light)})', flush=True)

        page.emulate_media(color_scheme='dark')
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='dark', timeout=5000)
        chips_dark = verify_lunch_chips(page)
        page.screenshot(path=str(out / 'lunch-dark-1440.png'))
        print(f'SHOT lunch-dark-1440.png: requested=0 bubbles, 3 lunch chips ({", ".join(c["member"] for c in chips_dark)})', flush=True)

        assert not errors, f'Page C pageerrors: {errors}'
        print('PASS C: lunch window shows 0 bubbles on open and 3 Moon+Zz lunch chips, each on its corner or beside it for a neighbour (light + dark)', flush=True)
    finally:
        page.close()


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    proc = subprocess.Popen(
        [shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN],
        cwd=root,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        env=fixture_env(tmp),
    )
    browser = api.chromium.launch(
        channel='chrome',
        headless=True,
        args=['--disable-background-networking', '--enable-unsafe-swiftshader'],
    )
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout), 'fixture did not emit AF_READY'
        run_page_a(browser, url, tmp)
        run_page_a20(browser, url, tmp)
        run_page_b(browser, url, tmp)
        run_page_c(browser, url, tmp)
    finally:
        browser.close()
        stop_fixture(proc, tmp, timeout=5)  # hang guard only
