"""Real Chromium against the isolated fixture kernel (EMPTY scenario); no model calls, only local requests.

Verifies 3D office speech bubbles and mood chips (WU7):
- Page A: 4 capped bubbles in different tones with truncation & literal HTML, disjoint from tags/toolbar/each other,
  aria-hidden with no live region, status icon count intact; screenshots at light 1440, dark 1440, light 1024.
- Page B: non-held bubble appears with hello mood icon and disappears within 8 s (no fixed sleep).
- Page C: lunch window (12:30) shows 0 bubbles on open and 3 lunch mood chips for resting demo members, disjoint from
  tags and toolbar; screenshot at light 1440.

Usage: python3 scripts/verify-office3d-bubbles.py OUT
"""
import json, os, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import connect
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


def open_3d(page, url, tmp):
    page.goto(url, wait_until='domcontentloaded')
    connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()
    page.get_by_test_id('view-tab-3d').click()
    page.locator('[data-testid=office3d] canvas').wait_for(state='visible', timeout=20000)
    assert page.get_by_test_id('office3d-fallback').count() == 0, 'WebGL fallback rendered instead of 3D canvas'
    page.locator('[data-testid=desk-tag]:not([data-hidden])').first.wait_for(state='visible', timeout=20000)


def check_geometry(page, selector, expected_count):
    expect(page.locator(selector)).to_have_count(expected_count, timeout=15000)
    data = page.evaluate(
        """(sel) => {
            const boxOf = (el) => {
                const r = el.getBoundingClientRect();
                return { x: r.left, y: r.top, width: r.width, height: r.height };
            };
            const viewEl = document.querySelector('[data-testid="office3d"]');
            const toolbarEl = document.querySelector('.o3d-toolbar');
            const items = [...document.querySelectorAll(sel)].map(el => ({
                member: el.getAttribute('data-member'),
                kind: el.getAttribute('data-kind'),
                mood: el.getAttribute('data-mood'),
                text: el.textContent,
                rect: boxOf(el),
                ariaHiddenAncestor: Boolean(el.closest('[aria-hidden="true"]')),
                hasLiveOrRole: Boolean(
                    el.hasAttribute('aria-live') || el.hasAttribute('role')
                    || el.querySelector('[aria-live], [role]')
                ),
            }));
            const tags = [...document.querySelectorAll('[data-testid="desk-tag"]:not([data-hidden])')].map(el => ({
                member: el.getAttribute('data-member'),
                rect: boxOf(el),
                statusSvgCount: el.querySelectorAll('.o3d-tag__status svg').length,
            }));
            return {
                view: viewEl ? boxOf(viewEl) : null,
                toolbar: toolbarEl ? boxOf(toolbarEl) : null,
                items,
                tags,
            };
        }""",
        selector,
    )
    view = data['view']
    toolbar = data['toolbar']
    items = data['items']
    tags = data['tags']
    assert view is not None, 'office3d view not found'
    assert len(items) == expected_count, f'expected {expected_count} visible items, got {len(items)}'
    for i, item in enumerate(items):
        r = item['rect']
        assert r['width'] > 0 and r['height'] > 0, f'empty rect for {item}'
        assert r['x'] >= view['x'] - 1 and r['y'] >= view['y'] - 1, f'outside top/left view: {item}'
        assert r['x'] + r['width'] <= view['x'] + view['width'] + 1, f'outside right view: {item}'
        assert r['y'] + r['height'] <= view['y'] + view['height'] + 1, f'outside bottom view: {item}'
        if toolbar and toolbar['height'] > 0:
            assert not intersects(r, toolbar), f'overlaps toolbar: {item} vs {toolbar}'
        for tag in tags:
            assert not intersects(r, tag['rect']), f'overlaps tag {tag["member"]}: {item["rect"]} vs {tag["rect"]}'
        for j in range(i + 1, len(items)):
            assert not intersects(r, items[j]['rect']), f'two items overlap: {item} vs {items[j]}'
    return items, tags


def new_local_page(browser, url, init_script, viewport=(1440, 900)):
    page = browser.new_page(viewport={'width': viewport[0], 'height': viewport[1]}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    page.add_init_script(init_script)
    return page, errors


def run_page_a(browser, url, tmp):
    facts = [
        {'id': 'claude', 'kind': 'start', 'title': '整理登录页的表单校验', 'tone': 'energetic'},
        {'id': 'gemini', 'kind': 'approval', 'tone': 'warm'},
        {'id': 'cursor', 'kind': 'rework', 'title': '同步按钮状态', 'tone': 'humorous'},
        {'id': 'kimi', 'kind': 'review', 'title': '一个特别特别长的任务标题用来检查截断效果<b>x</b>', 'tone': 'default'},
        {'id': 'opencode', 'kind': 'arrive', 'tone': 'energetic'},
    ]
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 600;'
        'window.__AO_OFFICE3D_TEAM__ = 8;'
        f'window.__AO_OFFICE3D_SAY__ = {json.dumps({"hold": True, "facts": facts}, ensure_ascii=False)};'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        sel = '[data-testid=office3d-bubble]:not([data-hidden])'
        items, tags = check_geometry(page, sel, 4)
        by_member = {it['member']: it for it in items}
        assert set(by_member.keys()) == {'gemini', 'kimi', 'cursor', 'claude'}, f'unexpected members: {by_member.keys()}'
        expected_text = {
            'gemini': '方案写好啦，等你点头～',
            'kimi': '「一个特别特别长的任务标题…」做完了，在验收',
            'cursor': '「同步按钮状态」回炉再烤一烤',
            'claude': '「整理登录页的表单校验」交给我！冲！',
        }
        for member_id, want in expected_text.items():
            assert by_member[member_id]['text'] == want, f'{member_id}: got {by_member[member_id]["text"]!r}, want {want!r}'
            assert by_member[member_id]['ariaHiddenAncestor'], f'{member_id} missing aria-hidden ancestor'
            assert not by_member[member_id]['hasLiveOrRole'], f'{member_id} must not have aria-live or role'
        for tag in tags:
            assert tag['statusSvgCount'] == 1, f'tag {tag["member"]} status svg count = {tag["statusSvgCount"]}'

        page.screenshot(path=str(out / 'bubbles-light-1440.png'))

        page.emulate_media(color_scheme='dark')
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='dark', timeout=5000)
        page.screenshot(path=str(out / 'bubbles-dark-1440.png'))

        page.emulate_media(color_scheme='light')
        page.wait_for_function('t => document.documentElement.dataset.theme === t', arg='light', timeout=5000)
        page.set_viewport_size({'width': 1024, 'height': 768})
        page.wait_for_function('() => window.innerWidth === 1024', timeout=5000)
        # Re-check non-overlap at 1024x768 (any bubble that still fits must stay disjoint and in-view).
        visible_1024 = page.locator(sel).count()
        assert 1 <= visible_1024 <= 4, f'unexpected bubble count at 1024: {visible_1024}'
        check_geometry(page, sel, visible_1024)
        page.screenshot(path=str(out / 'bubbles-light-1024.png'))

        assert not errors, f'Page A pageerrors: {errors}'
        print(f'PASS A: 4 bubbles verified (light 1440, dark 1440, light 1024 with {visible_1024} visible)', flush=True)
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


def run_page_c(browser, url, tmp):
    init = (
        'window.__AO_OFFICE3D_CLOCK__ = 750;'
        'window.__AO_OFFICE3D_TEAM__ = 8;'
    )
    page, errors = new_local_page(browser, url, init, (1440, 900))
    try:
        open_3d(page, url, tmp)
        expect(page.locator('[data-testid=office3d-bubble]:not([data-hidden])')).to_have_count(0, timeout=5000)
        chips, _ = check_geometry(page, '[data-testid=office3d-mood][data-mood=lunch]:not([data-hidden])', 3)
        assert len(chips) <= 6
        page.screenshot(path=str(out / 'lunch-light-1440.png'))
        assert not errors, f'Page C pageerrors: {errors}'
        print('PASS C: lunch window shows 0 bubbles on open and 3 disjoint lunch chips', flush=True)
    finally:
        page.close()


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    proc = subprocess.Popen(
        [shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'EMPTY'],
        cwd=root,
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
        run_page_b(browser, url, tmp)
        run_page_c(browser, url, tmp)
    finally:
        browser.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
