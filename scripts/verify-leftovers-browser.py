"""Real Chrome, production UI, isolated Rust kernel; no model calls.
Main page runs on real browser time (NO time.sleep, NO wait_for_timeout, NO force=True);
rushed-click paths (Path C and Path H) run on a dedicated page with page.clock.install() / pause_at()
so cooldown assertions never race wall-clock time.
Usage: python3 scripts/verify-leftovers-browser.py OUT

Verifies WP1-UI-2b (WorktreeLeftoversPanel inspect + guarded delete) on real git worktrees and disk:
  A: Real leftover member worktree -> open Settings -> 关于与更新 -> inspect -> UI `lost` matches API verbatim ->
     wait >= 1s in real time via requestAnimationFrame while asserting delete button & inspect box rects stay constant ->
     normal click delete -> UI shows 已删除 -> folder is gone on disk and project repository files are completely untouched.
  B: Inspect a real leftover member worktree -> script adds a new file to that folder on disk -> real-time wait + click ->
     kernel refuses with 409 -> UI shows kernel's verbatim error and NOT 已删除 -> folder and new file remain on disk ->
     old inspect result is collapsed (must re-inspect to delete).
  C: Rushed click on delete immediately when inspect result appears (no extra wait) -> 0 `remove` requests sent ->
     role=alert shown -> folder remains intact on disk.
  D: 60-item `lost` list genuinely overflowing the inspect box -> real-time wait + click without scrolling ->
     0 `remove` requests, role=alert shown, folder intact -> scroll to bottom + real-time wait + click ->
     real delete (200), folder gone on disk.
  E: Adversarial strings in `lost` / `unclear` (Windows-safe long spaceless + special-char filename on disk, plus
     `<img src=x onerror=window.__xss=1>`, 220-char spaceless string, and newlines) -> rendered verbatim as plain text,
     `window.__xss` unset, no `<img>` created, no horizontal overflow; screenshot saved.
  F: Real `gone` entry without registration -> expand handled records -> click strike-out -> confirm after real-time rAF wait ->
     entry removed from UI list and worktree-leftovers.json, status notice shown, other worktrees and repo untouched;
     light screenshot + grayscale screenshot of strike-out confirmation area.
  G: Real `left` entry (folder still on disk) has no strike-out button; light screenshot.
  H: Rushed click on strike-out confirm right when confirmation box appears -> 0 strike-out requests sent, role=alert shown,
     entry stays in worktree-leftovers.json; light screenshot.
  I: Real stray entry outside data_dir -> no inspect/delete button, kernel's verbatim notRemovableHere message shown; light screenshot.
  J: Main-window LeftRail reminder:
     (1) Start with leftovers without opening Settings -> reminder visible with accurate count, expanded & collapsed layout,
         light & dark theme contrast ratios (text >= 4.5:1, icon >= 3:1), normal & grayscale screenshots;
     (2) Click reminder -> Settings opens directly on 关于与更新 tab with panel visible;
     (3) After deleting/striking out in Settings and closing Settings -> main-window count updates; clearing all makes it vanish;
     (4) Second tab on the same kernel strikes out an entry -> first page does nothing and its reminder count updates via WS signal.
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from playwright.sync_api import expect, sync_playwright
from browser_session import STOP_ON_STDIN, connect, slowed, still, stop_fixture

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)


def run_git(cwd: Path, *args: str) -> str:
    env = dict(os.environ, GIT_CONFIG_NOSYSTEM='1', LC_ALL='C', LANGUAGE='C')
    res = subprocess.run(
        ['git', *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        encoding='utf-8',
        errors='replace',
        check=False,
    )
    assert res.returncode == 0, f'git {args} failed in {cwd}: {res.stdout}\n{res.stderr}'
    return res.stdout


def make_worktree_entry(repo: Path, data_dir: Path, session: str, thread: str, extra_file: str, content: str) -> tuple[Path, dict]:
    wt_dir = data_dir / 'worktrees' / session / thread
    wt_dir.parent.mkdir(parents=True, exist_ok=True)
    run_git(repo, 'worktree', 'add', '-q', '-b', f'agentoffice/{thread}', str(wt_dir), 'HEAD')
    (wt_dir / extra_file).write_text(content, encoding='utf-8')
    entry = {
        'path': str(wt_dir),
        'session': session,
        'thread': thread,
        'repository': str(repo),
        'why': '数据库里没有它的对话',
        'foundAt': 1700000000000,
        'state': 'left',
    }
    return wt_dir, entry


def wait_raf_and_assert_stable(
    page,
    min_ms: float = 1050.0,
    btn_sel: str = '[data-testid="worktree-leftover-delete"]',
    box_sel: str = '[data-testid="worktree-leftover-inspect-box"]',
) -> dict:
    """Wait >= min_ms in real browser time using requestAnimationFrame + performance.now(),
    recording target button and confirmation box rects on every frame and asserting they never move."""
    info = page.evaluate(
        """([minMs, btnSel, boxSel]) => new Promise((resolve) => {
            const start = performance.now();
            const rects = [];
            function step() {
                const del = document.querySelector(btnSel);
                const box = document.querySelector(boxSel);
                if (del && box) {
                    const dr = del.getBoundingClientRect();
                    const br = box.getBoundingClientRect();
                    rects.push({
                        t: Math.round(performance.now() - start),
                        del: [Math.round(dr.left), Math.round(dr.top), Math.round(dr.width), Math.round(dr.height)],
                        box: [Math.round(br.left), Math.round(br.top), Math.round(br.width), Math.round(br.height)],
                    });
                }
                const elapsed = performance.now() - start;
                if (elapsed >= minMs) {
                    resolve({ elapsed, rects });
                } else {
                    requestAnimationFrame(step);
                }
            }
            requestAnimationFrame(step);
        })""",
        [min_ms, btn_sel, box_sel],
    )
    rects = info['rects']
    assert len(rects) >= 2, f'expected at least 2 rAF frames, got {len(rects)}'
    first_del = rects[0]['del']
    first_box = rects[0]['box']
    for r in rects[1:]:
        assert r['del'] == first_del, f'button rect drifted during wait: first={rects[0]}, drifted={r}'
        assert r['box'] == first_box, f'box rect drifted during wait: first={rects[0]}, drifted={r}'
    return {
        'elapsed': round(info['elapsed']),
        'frames': len(rects),
        'first2': rects[:2],
        'last2': rects[-2:],
    }


def deliberate_real_click(
    page,
    btn,
    btn_sel: str = '[data-testid="worktree-leftover-delete"]',
    box_sel: str = '[data-testid="worktree-leftover-inspect-box"]',
) -> dict:
    """Move mouse away and onto button, wait >= 1s in real time via rAF (asserting rect stability), then click."""
    btn.scroll_into_view_if_needed()
    expect(btn).to_be_visible()
    expect(btn).to_be_enabled()
    box = btn.bounding_box()
    assert box is not None, 'button has no bounding box'
    cx = box['x'] + box['width'] / 2
    cy = box['y'] + box['height'] / 2
    page.mouse.move(4, 4)
    page.mouse.move(cx, cy)
    wait_info = wait_raf_and_assert_stable(page, 1050.0, btn_sel=btn_sel, box_sel=box_sel)
    page.mouse.click(cx, cy)
    return wait_info


def save_normal_and_gray(page, out_dir: Path, stem: str) -> None:
    page.screenshot(path=str(out_dir / f'{stem}.png'))
    page.evaluate("() => { document.documentElement.style.filter = 'grayscale(1)'; }")
    page.screenshot(path=str(out_dir / f'{stem}-grayscale.png'))
    page.evaluate("() => { document.documentElement.style.filter = ''; }")


def measure_reminder_contrast(page) -> dict:
    """Measure WCAG 2.1 contrast ratio of rail-leftovers-reminder text and SVG icon against its computed background."""
    return page.evaluate(
        """() => {
            function parseRgb(str) {
                const m = String(str || '').match(/rgba?\\((\\d+(?:\\.\\d+)?),\\s*(\\d+(?:\\.\\d+)?),\\s*(\\d+(?:\\.\\d+)?)(?:,\\s*(\\d+(?:\\.\\d+)?))?\\)/);
                if (!m) return null;
                return [Number(m[1]), Number(m[2]), Number(m[3]), m[4] === undefined ? 1 : Number(m[4])];
            }
            function blend(fg, bg) {
                const a = fg[3];
                return [
                    fg[0] * a + bg[0] * (1 - a),
                    fg[1] * a + bg[1] * (1 - a),
                    fg[2] * a + bg[2] * (1 - a),
                    1,
                ];
            }
            function effectiveBg(el) {
                const chain = [];
                let cur = el;
                while (cur) {
                    const c = parseRgb(getComputedStyle(cur).backgroundColor);
                    if (c && c[3] > 0) chain.push(c);
                    cur = cur.parentElement;
                }
                let acc = [255, 255, 255, 1];
                for (let i = chain.length - 1; i >= 0; i--) {
                    acc = blend(chain[i], acc);
                }
                return acc;
            }
            function lum(rgb) {
                const [r, g, b] = rgb.slice(0, 3).map((v) => {
                    const s = v / 255;
                    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
                });
                return 0.2126 * r + 0.7152 * g + 0.0722 * b;
            }
            function ratio(c1, c2) {
                const l1 = lum(c1);
                const l2 = lum(c2);
                const hi = Math.max(l1, l2);
                const lo = Math.min(l1, l2);
                return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
            }
            const btn = document.querySelector('[data-testid="rail-leftovers-reminder"]');
            if (!btn) throw new Error('rail-leftovers-reminder not found');
            const bg = effectiveBg(btn);
            const textColor = parseRgb(getComputedStyle(btn).color);
            const svg = btn.querySelector('svg');
            const iconStyle = svg ? getComputedStyle(svg) : null;
            const iconColor = parseRgb((iconStyle && iconStyle.stroke && iconStyle.stroke !== 'none' ? iconStyle.stroke : null) || (iconStyle && iconStyle.color) || getComputedStyle(btn).color);
            return {
                theme: document.documentElement.dataset.theme || 'unknown',
                textRatio: ratio(blend(textColor, bg), bg),
                iconRatio: ratio(blend(iconColor, bg), bg),
                bg: bg.slice(0, 3).map(Math.round),
                text: textColor.slice(0, 3).map(Math.round),
                icon: iconColor.slice(0, 3).map(Math.round),
            };
        }"""
    )


def assert_rail_footer_layout(page, expanded: bool) -> None:
    """Assert no button wrapping or horizontal overflow in LeftRail footer."""
    info = page.evaluate(
        """(expanded) => {
            const rail = document.querySelector('[data-testid="left-space-rail"]');
            const settings = document.querySelector('[data-testid="rail-settings-button"]');
            const reminder = document.querySelector('[data-testid="rail-leftovers-reminder"]');
            const railRect = rail.getBoundingClientRect();
            const footer = settings.parentElement;
            const footerRect = footer.getBoundingClientRect();
            const buttons = [...footer.querySelectorAll('button')].map((b) => {
                const r = b.getBoundingClientRect();
                return {
                    testId: b.getAttribute('data-testid') || b.getAttribute('aria-label') || '',
                    left: Math.round(r.left),
                    right: Math.round(r.right),
                    top: Math.round(r.top),
                    bottom: Math.round(r.bottom),
                    height: Math.round(r.height),
                };
            });
            return {
                expanded,
                railRight: Math.round(railRect.right),
                footerOverflowX: footer.scrollWidth > footer.clientWidth,
                reminderPresent: Boolean(reminder),
                buttons,
            };
        }""",
        expanded,
    )
    assert not info['footerOverflowX'], f'LeftRail footer horizontal overflow: {info}'
    for b in info['buttons']:
        assert b['right'] <= info['railRight'] + 1, f'LeftRail button overflows rail: {b} vs railRight={info["railRight"]}'
        assert b['height'] <= 36, f'LeftRail button wrapped vertically: {b}'
    if expanded:
        tops = [b['top'] for b in info['buttons']]
        assert max(tops) - min(tops) <= 4, f'Expanded LeftRail footer buttons wrapped onto multiple rows: {info["buttons"]}'


def set_theme(page, target_theme: str) -> None:
    """Switch UI theme using the real theme toggle button in LeftRail and wait for theme styles to settle."""
    for _ in range(4):
        cur = page.evaluate("() => document.documentElement.dataset.theme")
        if cur == target_theme:
            break
        page.get_by_test_id('rail-theme-button').click()
    assert page.evaluate("() => document.documentElement.dataset.theme") == target_theme, f'failed to switch theme to {target_theme}'
    expected_dark = target_theme == 'dark'
    page.wait_for_function(
        """(expectDark) => new Promise((done) => {
            const sample = () => {
                const btn = document.querySelector('[data-testid="rail-leftovers-reminder"]');
                if (!btn) return 'none';
                const cs = getComputedStyle(btn);
                return cs.backgroundColor + '|' + cs.color;
            };
            let prev = sample(), same = 0;
            const tick = () => {
                const cur = sample();
                const m = cur.split('|')[0].match(/\\d+/g);
                const lum = m ? (Number(m[0]) + Number(m[1]) + Number(m[2])) / 3 : 128;
                const matched = expectDark ? lum < 50 : lum > 230;
                same = matched && cur === prev ? same + 1 : 0;
                prev = cur;
                if (same >= 6) done(true); else requestAnimationFrame(tick);
            };
            requestAnimationFrame(tick);
        })""",
        arg=expected_dark,
    )


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    tmp_path = Path(tmp)
    data_dir = tmp_path / '.agenthub'
    data_dir.mkdir(parents=True, exist_ok=True)

    # Create a real git repository and five real member worktrees before starting the kernel.
    repo = tmp_path / 'proj-repo'
    repo.mkdir(parents=True, exist_ok=True)
    run_git(repo, 'init', '-q', '-b', 'main')
    run_git(repo, 'config', 'user.email', 'test@example.invalid')
    run_git(repo, 'config', 'user.name', 'Test')
    (repo / 'a.txt').write_text('hello from project\n', encoding='utf-8')
    (repo / 'b.txt').write_text('project file stays intact\n', encoding='utf-8')
    run_git(repo, 'add', '-A')
    run_git(repo, 'commit', '-q', '-m', 'init')

    repo_files_before = {
        'a.txt': (repo / 'a.txt').read_bytes(),
        'b.txt': (repo / 'b.txt').read_bytes(),
    }

    wt_a, entry_a = make_worktree_entry(repo, data_dir, 'sess-leftover', 'thread-a', 'untracked-a.txt', 'only in a\n')
    wt_b, entry_b = make_worktree_entry(repo, data_dir, 'sess-leftover', 'thread-b', 'untracked-b.txt', 'only in b\n')
    wt_c, entry_c = make_worktree_entry(repo, data_dir, 'sess-leftover', 'thread-c', 'untracked-c.txt', 'only in c\n')
    wt_d, entry_d = make_worktree_entry(repo, data_dir, 'sess-leftover', 'thread-d', 'untracked-d.txt', 'only in d\n')
    for i in range(60):
        (wt_d / f'extra-{i:02d}.txt').write_text(f'extra content {i}\n', encoding='utf-8')

    # Windows forbids `<` and `>` in filenames; put a Windows-safe long spaceless + special-char filename on disk
    # and augment the inspect report for thread-e with `<img src=x onerror=window.__xss=1>` and a 220-char spaceless string.
    win_adv_name = 'DISK_NOSPACE_' + ('Z' * 100) + "_&_img_src=x_onerror=window.__xss=1.txt"
    wt_e, entry_e = make_worktree_entry(repo, data_dir, 'sess-leftover', 'thread-e', win_adv_name, 'adversarial file\n')

    # Path F & H: real gone entries with no registration (folder does not exist on disk).
    wt_f_path = data_dir / 'worktrees' / 'sess-leftover' / 'thread-f'
    entry_f = {
        'path': str(wt_f_path),
        'session': 'sess-leftover',
        'thread': 'thread-f',
        'repository': str(repo),
        'why': '数据库里没有它的对话',
        'foundAt': 1700000000000,
        'state': 'gone',
        'stillRegistered': False,
    }
    wt_h_path = data_dir / 'worktrees' / 'sess-leftover' / 'thread-h'
    entry_h = {
        'path': str(wt_h_path),
        'session': 'sess-leftover',
        'thread': 'thread-h',
        'repository': str(repo),
        'why': '数据库里没有它的对话',
        'foundAt': 1700000000000,
        'state': 'gone',
        'stillRegistered': False,
    }

    # Path I: real stray directory outside data_dir so the kernel sets notRemovableHere itself.
    stray_dir = tmp_path / 'outside-stray'
    stray_dir.mkdir(parents=True, exist_ok=True)
    (stray_dir / 'stay.txt').write_text('outside data dir\n', encoding='utf-8')
    entry_i = {
        'path': str(stray_dir),
        'why': '手工记录的数据目录外条目',
        'foundAt': 1700000000000,
        'state': 'left',
    }

    list_file = data_dir / 'worktree-leftovers.json'
    list_payload = {'version': 1, 'entries': [entry_a, entry_b, entry_c, entry_d, entry_e, entry_i, entry_f, entry_h]}
    list_file.write_text(
        json.dumps(list_payload, ensure_ascii=False, indent=2),
        encoding='utf-8',
    )

    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'

    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']

    proc = subprocess.Popen(
        [
            shutil.which('node'),
            '--experimental-strip-types',
            'scripts/delivery-fixture.mts',
            str(port),
            'EMPTY',
            STOP_ON_STDIN,
        ],
        cwd=root,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    page = None
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout), 'fixture kernel did not become ready'
        browser = slowed(api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking']))
        page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
        page.set_default_timeout(30000)

        errors: list[str] = []
        inspect_requests: list[str] = []
        remove_requests: list[str] = []
        strike_requests: list[str] = []
        page.on('pageerror', lambda e: errors.append(str(e)))

        xss_str = '<img src=x onerror=window.__xss=1>'
        long_220 = 'LONG_NO_SPACE_' + ('X' * 220)
        multiline_str = '第一行内容\n第二行内容\n第三行内容'

        def handle_route(route):
            req = route.request
            if not req.url.startswith(url):
                route.abort()
                return
            if req.method == 'POST' and req.url.endswith('/api/worktree-leftovers/inspect'):
                post_data = req.post_data_json or {}
                req_path = str(post_data.get('path', ''))
                if req_path.endswith('thread-d'):
                    resp = route.fetch()
                    data = resp.json()
                    data['report']['lost'] = [
                        f'第 {i + 1:02d} 条未提交文件：src/module_{i:02d}/draft_change_{i:02d}.ts'
                        for i in range(60)
                    ]
                    route.fulfill(response=resp, json=data)
                    return
                if req_path.endswith('thread-e'):
                    resp = route.fetch()
                    data = resp.json()
                    data['report']['lost'] = [
                        *data['report'].get('lost', []),
                        xss_str,
                        long_220,
                        multiline_str,
                    ]
                    data['report']['unclear'] = [
                        '<img src=x onerror=window.__xss_unclear=1> 无法读取子目录\n换行说明',
                    ]
                    route.fulfill(response=resp, json=data)
                    return
            route.continue_()

        page.route('**/*', handle_route)

        def track_request(req):
            if req.method == 'POST' and req.url.endswith('/api/worktree-leftovers/inspect'):
                inspect_requests.append(req.url)
            elif req.method == 'POST' and req.url.endswith('/api/worktree-leftovers/remove'):
                remove_requests.append(req.url)
            elif req.method == 'POST' and req.url.endswith('/api/worktree-leftovers/strike-out'):
                strike_requests.append(req.url)

        page.on('request', track_request)

        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()

        # ---- Path J-①: Start with leftovers, do NOT open Settings -> main-window reminder visible ----
        reminder = page.get_by_test_id('rail-leftovers-reminder')
        expect(reminder).to_be_visible()
        expect(reminder).to_contain_text('残留 6')
        expect(reminder).to_have_attribute('data-icon', 'AlertTriangle')
        expect(reminder).to_have_attribute('aria-label', '有 6 个留下的成员工作目录，点这里去处理')
        expect(reminder).to_have_attribute('title', '有 6 个留下的成员工作目录，点这里去处理')
        assert reminder.locator('svg').count() == 1, 'Path J-①: reminder must contain an SVG icon'
        assert_rail_footer_layout(page, expanded=True)

        # Light theme contrast + expanded/collapsed screenshots (normal & grayscale)
        set_theme(page, 'light')
        light_contrast = measure_reminder_contrast(page)
        assert light_contrast['textRatio'] >= 4.5, f'Light text contrast < 4.5: {light_contrast}'
        assert light_contrast['iconRatio'] >= 3.0, f'Light icon contrast < 3.0: {light_contrast}'
        save_normal_and_gray(page, out, 'path-j-light-expanded')

        page.get_by_test_id('rail-expand-toggle').click()
        expect(page.get_by_test_id('left-space-rail')).to_have_attribute('data-expanded', 'false')
        still(page, '[data-testid="left-space-rail"]')
        expect(reminder).to_be_visible()
        assert reminder.inner_text().strip() == '6', f'Collapsed reminder text expected "6", got {reminder.inner_text()!r}'
        expect(reminder).to_have_attribute('aria-label', '有 6 个留下的成员工作目录，点这里去处理')
        assert reminder.locator('svg').count() == 1
        assert_rail_footer_layout(page, expanded=False)
        save_normal_and_gray(page, out, 'path-j-light-collapsed')

        # Dark theme contrast + collapsed/expanded screenshots (normal & grayscale)
        set_theme(page, 'dark')
        dark_contrast = measure_reminder_contrast(page)
        assert dark_contrast['textRatio'] >= 4.5, f'Dark text contrast < 4.5: {dark_contrast}'
        assert dark_contrast['iconRatio'] >= 3.0, f'Dark icon contrast < 3.0: {dark_contrast}'
        save_normal_and_gray(page, out, 'path-j-dark-collapsed')

        page.get_by_test_id('rail-expand-toggle').click()
        expect(page.get_by_test_id('left-space-rail')).to_have_attribute('data-expanded', 'true')
        still(page, '[data-testid="left-space-rail"]')
        expect(reminder).to_contain_text('残留 6')
        assert_rail_footer_layout(page, expanded=True)
        save_normal_and_gray(page, out, 'path-j-dark-expanded')

        set_theme(page, 'light')
        print(
            f'PASS Path J-1: main-window reminder visible without opening Settings (残留 6, collapsed "6"); '
            f'contrast light={light_contrast} dark={dark_contrast}',
            flush=True,
        )

        # ---- Path J-②: Click reminder -> Settings opens directly on 关于与更新 tab, panel visible ----
        reminder.click()
        expect(page.get_by_test_id('settings-modal')).to_be_visible()
        expect(page.get_by_test_id('settings-tab-update')).to_have_attribute('aria-selected', 'true')

        panel = page.get_by_test_id('worktree-leftovers-panel')
        expect(panel).to_be_visible()
        active_list = panel.get_by_test_id('worktree-leftovers-active-list')
        expect(active_list.get_by_test_id('worktree-leftover-entry')).to_have_count(6)
        print('PASS Path J-2: clicking rail-leftovers-reminder opens Settings directly on update tab with panel visible', flush=True)
        handled_details = panel.get_by_test_id('worktree-leftovers-handled')
        expect(handled_details.get_by_test_id('worktree-leftover-entry')).to_have_count(2)
        assert len(inspect_requests) == 0, f'opening panel must not auto-inspect: {inspect_requests}'

        def row_for(thread_name: str):
            return active_list.get_by_test_id('worktree-leftover-entry').filter(has_text=f'成员目录：{thread_name}')

        # ---- Path C & Path H: Dedicated page with controlled clock (never races wall-clock cooldown) ----
        rushed_page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
        rushed_page.clock.install()
        rushed_page.set_default_timeout(30000)
        rushed_page.on('pageerror', lambda e: errors.append(f'rushed_page: {e}'))
        rushed_page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
        rushed_page.on('request', track_request)
        try:
            rushed_page.goto(url, wait_until='domcontentloaded')
            connect(rushed_page, tmp)
            rushed_page.locator('[data-kernel-status=connected]').wait_for()
            rushed_page.get_by_test_id('rail-leftovers-reminder').click()
            rushed_panel = rushed_page.get_by_test_id('worktree-leftovers-panel')
            expect(rushed_panel).to_be_visible()
            rushed_active = rushed_panel.get_by_test_id('worktree-leftovers-active-list')
            expect(rushed_active.get_by_test_id('worktree-leftover-entry')).to_have_count(6)
            rushed_handled = rushed_panel.get_by_test_id('worktree-leftovers-handled')
            expect(rushed_handled.get_by_test_id('worktree-leftover-entry')).to_have_count(2)

            # Freeze the page clock so cooldown cannot expire regardless of machine load.
            rushed_page.clock.pause_at(rushed_page.evaluate('Date.now()'))

            # ---- Path C: Rushed click right when inspect result appears -> 0 remove requests, folder stays ----
            row_c = rushed_active.get_by_test_id('worktree-leftover-entry').filter(has_text='成员目录：thread-c')
            with rushed_page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200):
                row_c.get_by_test_id('worktree-leftover-inspect').click()

            del_c = row_c.get_by_test_id('worktree-leftover-delete')
            expect(del_c).to_be_visible()
            expect(del_c).to_have_attribute('aria-disabled', 'true')
            del_c.scroll_into_view_if_needed()
            box_c = del_c.bounding_box()
            assert box_c is not None, 'Path C: delete button has no bounding box'
            rushed_page.mouse.click(box_c['x'] + box_c['width'] / 2, box_c['y'] + box_c['height'] / 2)
            expect(row_c.get_by_test_id('worktree-leftover-press-alert')).to_be_visible()
            expect(row_c.get_by_test_id('worktree-leftover-press-alert')).to_have_attribute('role', 'alert')
            assert len(remove_requests) == 0, f'rushed click must not send remove: {remove_requests}'
            assert wt_c.exists() and (wt_c / 'untracked-c.txt').read_text(encoding='utf-8') == 'only in c\n'
            rushed_page.screenshot(path=str(out / 'path-c-rushed.png'))
            row_c.get_by_test_id('worktree-leftover-cancel-inspect').click()
            expect(row_c.get_by_test_id('worktree-leftover-inspect-box')).to_have_count(0)
            print('PASS Path C: rushed click blocked (0 remove requests, role=alert shown, folder intact on disk)', flush=True)

            # ---- Path H: Rushed click on strike-out confirm sends 0 requests and shows role=alert ----
            rushed_handled_summary = rushed_handled.locator('summary')
            rushed_handled_summary.scroll_into_view_if_needed()
            rushed_handled_summary.click()
            row_h = rushed_handled.get_by_test_id('worktree-leftover-entry').filter(has_text='成员目录：thread-h')
            expect(row_h).to_be_visible()
            row_h.scroll_into_view_if_needed()
            row_h.get_by_test_id('worktree-leftover-strike-out').click()
            confirm_h = row_h.get_by_test_id('worktree-leftover-strike-confirm')
            expect(confirm_h).to_be_visible()
            expect(confirm_h).to_have_attribute('aria-disabled', 'true')
            before_h = len(strike_requests)
            confirm_h.scroll_into_view_if_needed()
            box_h = confirm_h.bounding_box()
            assert box_h is not None, 'Path H: strike-confirm button has no bounding box'
            rushed_page.mouse.click(box_h['x'] + box_h['width'] / 2, box_h['y'] + box_h['height'] / 2)
            alert_h = row_h.get_by_test_id('worktree-leftover-strike-press-alert')
            expect(alert_h).to_be_visible()
            expect(alert_h).to_have_attribute('role', 'alert')
            assert len(strike_requests) == before_h, f'Path H: rushed strike-out click must not send request: {strike_requests}'
            list_after_h = json.loads(list_file.read_text(encoding='utf-8'))
            assert any(e.get('thread') == 'thread-h' for e in list_after_h.get('entries', [])), 'Path H: thread-h must stay in list file'
            rushed_page.screenshot(path=str(out / 'path-h-rushed-strike.png'))
            row_h.get_by_test_id('worktree-leftover-strike-cancel').click()
            expect(row_h.get_by_test_id('worktree-leftover-strike-box')).to_have_count(0)
            print('PASS Path H: rushed strike-out click blocked (0 strike-out requests, role=alert shown, list file intact)', flush=True)
        finally:
            rushed_page.close()
        page.bring_to_front()

        # ---- Path B: Mutate folder on disk after inspect -> 409 verbatim error, not deleted, report collapsed ----
        row_b = row_for('thread-b')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200):
            row_b.get_by_test_id('worktree-leftover-inspect').click()

        del_b = row_b.get_by_test_id('worktree-leftover-delete')
        expect(del_b).to_be_visible()
        expect(del_b).to_be_enabled()

        # Add a new file on disk after inspect
        added_file = wt_b / 'added-after-inspect.txt'
        added_file.write_text('fresh file added after inspect\n', encoding='utf-8')

        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/remove')) as resp_b_info:
            wait_b = deliberate_real_click(page, del_b)
        resp_b = resp_b_info.value
        assert resp_b.status == 409, f'expected 409 on mutated folder, got {resp_b.status}'
        body_b = resp_b.json()
        assert body_b.get('code') == 'WORKTREE_LEFTOVER_NOT_REMOVED', body_b
        kernel_error_text = body_b.get('error', '')
        assert kernel_error_text, f'empty kernel error in 409 body: {body_b}'

        err_box_b = row_b.get_by_test_id('worktree-leftover-action-error')
        expect(err_box_b).to_be_visible()
        expect(err_box_b).to_contain_text(kernel_error_text)
        expect(panel.get_by_test_id('worktree-leftover-removed-notice')).to_have_count(0)
        expect(row_b.get_by_test_id('worktree-leftover-inspect-box')).to_have_count(0)
        expect(row_b.get_by_test_id('worktree-leftover-delete')).to_have_count(0)
        assert wt_b.exists(), 'folder B must still exist on disk after 409'
        assert added_file.exists() and added_file.read_text(encoding='utf-8') == 'fresh file added after inspect\n'
        assert (wt_b / 'untracked-b.txt').exists()
        page.screenshot(path=str(out / 'path-b-changed-after-inspect.png'))
        print(
            f'PASS Path B: 409 verbatim kernel error shown, not marked deleted, old report collapsed, disk intact; '
            f'wait={wait_b["elapsed"]}ms frames={wait_b["frames"]} first2={wait_b["first2"]} last2={wait_b["last2"]}',
            flush=True,
        )

        # ---- Path A: Real inspect + delete -> lost matches API, UI shows 已删除, folder gone, repo intact ----
        row_a = row_for('thread-a')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200) as resp_a_inspect:
            row_a.get_by_test_id('worktree-leftover-inspect').click()
        inspect_a_json = resp_a_inspect.value.json()
        lost_items = inspect_a_json['report']['lost']
        assert len(lost_items) > 0, f'expected non-empty lost list for untracked-a.txt: {inspect_a_json}'

        lost_box_a = row_a.get_by_test_id('worktree-leftover-lost')
        expect(lost_box_a).to_be_visible()
        for item in lost_items:
            expect(lost_box_a).to_contain_text(item)

        del_a = row_a.get_by_test_id('worktree-leftover-delete')
        expect(del_a).to_be_visible()
        expect(del_a).to_be_enabled()

        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/remove')) as resp_a_remove:
            wait_a = deliberate_real_click(page, del_a)
        assert resp_a_remove.value.status == 200, f'expected 200 on remove A, got {resp_a_remove.value.status}'

        removed_notice_a = panel.get_by_test_id('worktree-leftover-removed-notice').filter(has_text='thread-a')
        expect(removed_notice_a).to_be_visible()
        expect(removed_notice_a).to_contain_text('已删除')
        assert not wt_a.exists(), f'worktree folder A should be deleted on disk: {wt_a}'
        for rel, expected_bytes in repo_files_before.items():
            assert (repo / rel).read_bytes() == expected_bytes, f'project repo file changed: {rel}'
        page.screenshot(path=str(out / 'path-a-removed.png'))
        print(
            f'PASS Path A: lost matched API verbatim, deleted on disk, project repo untouched; '
            f'wait={wait_a["elapsed"]}ms frames={wait_a["frames"]} first2={wait_a["first2"]} last2={wait_a["last2"]}',
            flush=True,
        )

        # ---- Path D: 60-item lost list overflowing inspect box -> blocked before scroll, deleted after scroll ----
        row_d = row_for('thread-d')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200):
            row_d.get_by_test_id('worktree-leftover-inspect').click()

        box_d = row_d.get_by_test_id('worktree-leftover-inspect-box')
        content_d = row_d.get_by_test_id('worktree-leftover-inspect-content')
        del_d = row_d.get_by_test_id('worktree-leftover-delete')
        expect(del_d).to_be_visible()
        box_d.scroll_into_view_if_needed()

        overflow_info = content_d.evaluate('el => ({ scrollHeight: el.scrollHeight, clientHeight: el.clientHeight })')
        assert overflow_info['scrollHeight'] > overflow_info['clientHeight'] + 50, f'Path D expected overflow: {overflow_info}'

        before_d = len(remove_requests)
        wait_d1 = deliberate_real_click(page, del_d)
        alert_d = row_d.get_by_test_id('worktree-leftover-press-alert')
        expect(alert_d).to_be_visible()
        alert_d_text = alert_d.text_content() or ''
        assert '请先看完' in alert_d_text, f'Path D unexpected alert: {alert_d_text}'
        assert len(remove_requests) == before_d, f'Path D: click before scroll must not send remove: {remove_requests}'
        assert wt_d.exists(), 'Path D: folder must remain on disk before scrolling'

        content_d.evaluate('el => { el.scrollTop = el.scrollHeight; el.dispatchEvent(new Event("scroll")); }')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/remove') and r.status == 200):
            wait_d2 = deliberate_real_click(page, del_d)
        removed_notice_d = panel.get_by_test_id('worktree-leftover-removed-notice').filter(has_text='thread-d')
        expect(removed_notice_d).to_be_visible()
        assert not wt_d.exists(), f'Path D: folder D should be deleted on disk after scroll: {wt_d}'
        for rel, expected_bytes in repo_files_before.items():
            assert (repo / rel).read_bytes() == expected_bytes, f'project repo file changed after Path D: {rel}'
        page.screenshot(path=str(out / 'path-d-overflow-removed.png'))
        print(
            f'PASS Path D: overflow={overflow_info}, blocked before scroll (0 remove), deleted after scroll; '
            f'wait1={wait_d1["elapsed"]}ms wait2={wait_d2["elapsed"]}ms frames2={wait_d2["frames"]} '
            f'first2={wait_d2["first2"]} last2={wait_d2["last2"]}',
            flush=True,
        )

        # ---- Path E: Adversarial XSS + 220-char spaceless + newlines -> verbatim text, no XSS, no horizontal overflow ----
        row_e = row_for('thread-e')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200):
            row_e.get_by_test_id('worktree-leftover-inspect').click()
        box_e = row_e.get_by_test_id('worktree-leftover-inspect-box')
        expect(box_e).to_be_visible()
        box_e.scroll_into_view_if_needed()

        e_check = box_e.evaluate(
            """(el) => ({
                xss: Boolean(window.__xss || window.__xss_unclear),
                imgCount: el.querySelectorAll('img').length,
                text: el.textContent || '',
                boxScrollW: el.scrollWidth,
                boxClientW: el.clientWidth,
                contentScrollW: el.querySelector('[data-testid="worktree-leftover-inspect-content"]').scrollWidth,
                contentClientW: el.querySelector('[data-testid="worktree-leftover-inspect-content"]').clientWidth,
            })"""
        )
        assert not e_check['xss'], f'Path E XSS executed: {e_check}'
        assert e_check['imgCount'] == 0, f'Path E img rendered as HTML: {e_check}'
        assert win_adv_name in e_check['text'], 'Path E disk adversarial filename missing from UI'
        assert xss_str in e_check['text'], 'Path E XSS string missing from UI'
        assert long_220 in e_check['text'], 'Path E 220-char spaceless string missing from UI'
        assert multiline_str in e_check['text'], 'Path E multiline string missing from UI'
        assert e_check['boxScrollW'] <= e_check['boxClientW'], f'Path E box horizontal overflow: {e_check}'
        assert e_check['contentScrollW'] <= e_check['contentClientW'], f'Path E content horizontal overflow: {e_check}'
        page.screenshot(path=str(out / 'path-e-adversarial.png'))
        print(
            f'PASS Path E: verbatim text, xss={e_check["xss"]}, imgCount={e_check["imgCount"]}, '
            f'boxW={e_check["boxScrollW"]}/{e_check["boxClientW"]}, '
            f'contentW={e_check["contentScrollW"]}/{e_check["contentClientW"]}',
            flush=True,
        )

        # ---- Path G: Entry whose folder still exists on disk has no strike-out button ----
        row_g = row_for('thread-c')
        row_g.scroll_into_view_if_needed()
        expect(row_g).to_be_visible()
        expect(row_g.get_by_test_id('worktree-leftover-strike-out')).to_have_count(0)
        assert wt_c.exists(), 'Path G: folder C must still exist on disk'
        page.screenshot(path=str(out / 'path-g-no-strike-on-left.png'))
        print('PASS Path G: left entry with folder on disk has no strike-out button', flush=True)

        # ---- Path I: Real stray entry outside data_dir has no inspect/delete button and shows kernel notRemovableHere verbatim ----
        row_i = active_list.locator('[data-testid="worktree-leftover-entry"][data-kind="stray"]')
        expect(row_i).to_have_count(1)
        row_i.scroll_into_view_if_needed()
        expect(row_i.get_by_test_id('worktree-leftover-inspect')).to_have_count(0)
        expect(row_i.get_by_test_id('worktree-leftover-delete')).to_have_count(0)
        not_rem = row_i.get_by_test_id('worktree-leftover-not-removable')
        expect(not_rem).to_be_visible()
        expect(not_rem).to_contain_text('它不在程序放成员工作目录的地方，不能从这里删')
        assert stray_dir.exists() and (stray_dir / 'stay.txt').exists()
        page.screenshot(path=str(out / 'path-i-not-removable.png'))
        print('PASS Path I: stray entry outside data_dir hides inspect/delete and shows kernel notRemovableHere verbatim', flush=True)

        # ---- Expand handled records for Path F ----
        handled_summary = handled_details.locator('summary')
        handled_summary.scroll_into_view_if_needed()
        handled_summary.click()

        # ---- Path F: Real gone unregistered entry -> strike-out -> confirm -> gone from UI and list file, disk/repo untouched ----
        row_f = handled_details.get_by_test_id('worktree-leftover-entry').filter(has_text='成员目录：thread-f')
        expect(row_f).to_be_visible()
        row_f.scroll_into_view_if_needed()
        row_f.get_by_test_id('worktree-leftover-strike-out').click()
        box_f = row_f.get_by_test_id('worktree-leftover-strike-box')
        expect(box_f).to_be_visible()
        box_f.scroll_into_view_if_needed()

        # Grayscale screenshot of the strike-out confirmation area (color-blind verification)
        page.evaluate("() => { document.documentElement.style.filter = 'grayscale(1)'; }")
        page.screenshot(path=str(out / 'path-f-strike-confirm-grayscale.png'))
        page.evaluate("() => { document.documentElement.style.filter = ''; }")

        confirm_f = row_f.get_by_test_id('worktree-leftover-strike-confirm')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/strike-out')) as resp_f_info:
            wait_f = deliberate_real_click(
                page,
                confirm_f,
                btn_sel='[data-testid="worktree-leftover-strike-confirm"]',
                box_sel='[data-testid="worktree-leftover-strike-box"]',
            )
        assert resp_f_info.value.status == 200, f'Path F expected 200, got {resp_f_info.value.status}'
        expect(handled_details.get_by_test_id('worktree-leftover-entry').filter(has_text='成员目录：thread-f')).to_have_count(0)
        struck_notice_f = panel.get_by_test_id('worktree-leftover-struck-notice').filter(has_text='thread-f')
        expect(struck_notice_f).to_be_visible()
        expect(struck_notice_f).to_have_attribute('role', 'status')
        expect(struck_notice_f).to_contain_text('已从清单里划掉')

        list_after_f = json.loads(list_file.read_text(encoding='utf-8'))
        assert not any(e.get('thread') == 'thread-f' for e in list_after_f.get('entries', [])), (
            f'Path F: thread-f must be removed from list file: {list_after_f}'
        )
        assert wt_b.exists() and wt_c.exists() and wt_e.exists() and stray_dir.exists()
        for rel, expected_bytes in repo_files_before.items():
            assert (repo / rel).read_bytes() == expected_bytes, f'project repo file changed after Path F: {rel}'
        page.screenshot(path=str(out / 'path-f-struck-out.png'))
        print(
            f'PASS Path F: gone entry struck out (removed from UI and list file, status shown, other folders and repo untouched); '
            f'wait={wait_f["elapsed"]}ms frames={wait_f["frames"]} first2={wait_f["first2"]} last2={wait_f["last2"]}',
            flush=True,
        )

        # ---- Path J-③: Close Settings after deletions in A & D -> main-window reminder reflects updated count (4) ----
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('settings-modal')).to_have_count(0)
        expect(reminder).to_be_visible()
        expect(reminder).to_contain_text('残留 4')
        print('PASS Path J-3a: after closing Settings, main-window reminder reflects updated count (残留 4)', flush=True)

        # ---- Path J-④: Second tab on the same kernel strikes out an active entry -> first page updates via WS signal ----
        page2 = browser.new_page(viewport={'width': 1280, 'height': 800}, locale='zh-CN')
        page2.set_default_timeout(30000)
        page2.on('pageerror', lambda e: errors.append(f'page2: {e}'))
        page2.goto(url, wait_until='domcontentloaded')
        connect(page2, tmp)
        page2.locator('[data-kernel-status=connected]').wait_for()
        expect(page2.get_by_test_id('rail-leftovers-reminder')).to_contain_text('残留 4')

        fixture_token = (Path(tmp) / 'fixture-session').read_text().strip()

        def strike_out_from_page2(target_path: Path) -> None:
            resp = page2.request.post(
                f'{url}api/worktree-leftovers/strike-out',
                headers={'Authorization': f'Bearer {fixture_token}'},
                data={'path': str(target_path)},
                max_redirects=0,
            )
            assert resp.status == 200, f'page2 strike-out of {target_path} returned {resp.status}: {resp.text()}'

        # Remove thread-b on disk and strike it out from page2; page1 does NOTHING and must update 4 -> 3 via WS signal.
        shutil.rmtree(wt_b)
        run_git(repo, 'worktree', 'prune', '--expire', 'now')
        strike_out_from_page2(wt_b)
        expect(reminder).to_contain_text('残留 3')
        expect(reminder).to_have_attribute('aria-label', '有 3 个留下的成员工作目录，点这里去处理')
        print('PASS Path J-4: second tab struck out thread-b and first page updated 残留 4 -> 残留 3 via WS signal', flush=True)

        # Clear remaining active entries (thread-c, thread-e, stray_dir) from page2 -> reminder vanishes on page1.
        for leftover_dir in (wt_c, wt_e, stray_dir):
            shutil.rmtree(leftover_dir)
        run_git(repo, 'worktree', 'prune', '--expire', 'now')
        for leftover_dir in (wt_c, wt_e, stray_dir):
            strike_out_from_page2(leftover_dir)
        expect(reminder).to_have_count(0)
        assert_rail_footer_layout(page, expanded=True)
        rail_text = page.get_by_test_id('left-space-rail').inner_text()
        assert '没有残留' not in rail_text and '没有发现残留' not in rail_text, f'Rail must never say no leftovers: {rail_text}'
        page2.close()
        print('PASS Path J-3b: after all active leftovers cleared, main-window reminder disappears cleanly', flush=True)

        assert not errors, f'page errors: {errors}'
        browser.close()
    except Exception:
        if page:
            page.screenshot(path=str(out / 'failed.png'))
        raise
    finally:
        stop_fixture(proc, tmp, timeout=15)
