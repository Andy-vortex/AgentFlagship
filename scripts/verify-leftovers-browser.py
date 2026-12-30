"""Real Chrome, production UI, isolated Rust kernel; no model calls.
NO page.clock, NO time.sleep, NO wait_for_timeout, NO force=True.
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
from browser_session import STOP_ON_STDIN, connect, slowed, stop_fixture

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

        # Open Settings -> 关于与更新
        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-update').click()

        panel = page.get_by_test_id('worktree-leftovers-panel')
        expect(panel).to_be_visible()
        active_list = panel.get_by_test_id('worktree-leftovers-active-list')
        expect(active_list.get_by_test_id('worktree-leftover-entry')).to_have_count(6)
        handled_details = panel.get_by_test_id('worktree-leftovers-handled')
        expect(handled_details.get_by_test_id('worktree-leftover-entry')).to_have_count(2)
        assert len(inspect_requests) == 0, f'opening panel must not auto-inspect: {inspect_requests}'

        def row_for(thread_name: str):
            return active_list.get_by_test_id('worktree-leftover-entry').filter(has_text=f'成员目录：{thread_name}')

        # ---- Path C: Rushed click right when inspect result appears -> 0 remove requests, folder stays ----
        row_c = row_for('thread-c')
        with page.expect_response(lambda r: r.url.endswith('/api/worktree-leftovers/inspect') and r.status == 200):
            row_c.get_by_test_id('worktree-leftover-inspect').click()

        del_c = row_c.get_by_test_id('worktree-leftover-delete')
        expect(del_c).to_be_visible()
        expect(del_c).to_be_enabled()
        # Click immediately without any extra waiting -> pressOrigin must block it
        del_c.click()
        expect(row_c.get_by_test_id('worktree-leftover-press-alert')).to_be_visible()
        expect(row_c.get_by_test_id('worktree-leftover-press-alert')).to_have_attribute('role', 'alert')
        assert len(remove_requests) == 0, f'rushed click must not send remove: {remove_requests}'
        assert wt_c.exists() and (wt_c / 'untracked-c.txt').read_text(encoding='utf-8') == 'only in c\n'
        page.screenshot(path=str(out / 'path-c-rushed.png'))
        row_c.get_by_test_id('worktree-leftover-cancel-inspect').click()
        expect(row_c.get_by_test_id('worktree-leftover-inspect-box')).to_have_count(0)
        print('PASS Path C: rushed click blocked (0 remove requests, role=alert shown, folder intact on disk)', flush=True)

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

        # ---- Expand handled records for Paths H and F ----
        handled_summary = handled_details.locator('summary')
        handled_summary.scroll_into_view_if_needed()
        handled_summary.click()

        # ---- Path H: Rushed click on strike-out confirm sends 0 requests and shows role=alert ----
        row_h = handled_details.get_by_test_id('worktree-leftover-entry').filter(has_text='成员目录：thread-h')
        expect(row_h).to_be_visible()
        row_h.scroll_into_view_if_needed()
        row_h.get_by_test_id('worktree-leftover-strike-out').click()
        confirm_h = row_h.get_by_test_id('worktree-leftover-strike-confirm')
        expect(confirm_h).to_be_visible()
        expect(confirm_h).to_be_enabled()
        before_h = len(strike_requests)
        confirm_h.click()
        alert_h = row_h.get_by_test_id('worktree-leftover-strike-press-alert')
        expect(alert_h).to_be_visible()
        expect(alert_h).to_have_attribute('role', 'alert')
        assert len(strike_requests) == before_h, f'Path H: rushed strike-out click must not send request: {strike_requests}'
        list_after_h = json.loads(list_file.read_text(encoding='utf-8'))
        assert any(e.get('thread') == 'thread-h' for e in list_after_h.get('entries', [])), 'Path H: thread-h must stay in list file'
        page.screenshot(path=str(out / 'path-h-rushed-strike.png'))
        row_h.get_by_test_id('worktree-leftover-strike-cancel').click()
        expect(row_h.get_by_test_id('worktree-leftover-strike-box')).to_have_count(0)
        print('PASS Path H: rushed strike-out click blocked (0 strike-out requests, role=alert shown, list file intact)', flush=True)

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

        assert not errors, f'page errors: {errors}'
        browser.close()
    except Exception:
        if page:
            page.screenshot(path=str(out / 'failed.png'))
        raise
    finally:
        stop_fixture(proc, tmp, timeout=15)
