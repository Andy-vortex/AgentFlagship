"""Real Chrome, production UI, real Rust kernel + real local folder; no model calls.
Usage: python3 scripts/verify-conflict-decide-browser.py OUT

Verifies L9C-UI (per-file write-back conflict resolution) routes A through J:
  A. 3-file conflict (A, B changed by both; C changed only by member) -> recovery card shows
     「处理冲突的文件」 -> opens 2 rows, both 「还没决定」, confirm disabled.
  B. Row A 「用成员的」 disabled before viewing -> 「查看两边内容」 shows exact user & member
     contents -> 「用成员的」 enabled & selected; Row B 「留我的」 directly -> summary shows 1 and 1.
  C. Confirm via press_agrees -> receipt shows written & keptByUser group has B -> on disk A & C
     are member version, B bytes unchanged.
  D. New round: view A, mutate A on disk, confirm -> server OVERWRITE_SEEN_STALE shown, A resets
     to 「还没决定」, disk A has mutated bytes, B & C untouched.
  E. New round: 「全部留我的」 -> confirm -> verify receipt & disk behavior for A, B, C.
  F. Read-only file row (canUseMember=false, Windows only; skipped with note elsewhere):
     「用成员的」 disabled with inline reason; keepMine -> rest written.
  G. Anti-mispress: 6 rapid clicks at choice button positions + 1s held Enter -> 0 overwrite
     requests; confirm button bounding box disjoint from all choice buttons.
  H. 60 conflict files: list scrolls while confirm bar stays in viewport; 「全部留我的」 works.
  I. Contrast (light & dark: text >= 4.5, icons/borders >= 3.0) + light/dark/grayscale shots.
  J. Narrow viewport (960x640): two columns do not overlap; long path does not overflow.
"""
import hashlib
import json
import os
import re
import shutil
import socket
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from playwright.sync_api import expect, sync_playwright
from browser_session import STOP_ON_STDIN, connect, press_agrees, still, stop_fixture, wait_press_ready

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
shots_dir = out / 'shots'
shots_dir.mkdir(parents=True, exist_ok=True)

CONTRAST_JS = """(el) => {
  const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (text) => {
    c.clearRect(0, 0, 1, 1);
    c.fillStyle = text;
    c.fillRect(0, 0, 1, 1);
    const d = c.getImageData(0, 0, 1, 1).data;
    return [d[0], d[1], d[2], d[3] / 255];
  };
  const over = (a, b) => [0, 1, 2].map((i) => a[i] * a[3] + b[i] * (1 - a[3]));
  const lum = (v) => {
    const [r, g, b] = v.map((x) => {
      x /= 255;
      return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const ratioOf = (fg, bg) => {
    const [a, b] = [lum(fg), lum(bg)];
    return Math.round(((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)) * 100) / 100;
  };
  const bgAt = (node) => {
    const layers = [];
    for (let p = node; p; p = p.parentElement) {
      const bg = rgba(getComputedStyle(p).backgroundColor);
      if (bg[3]) layers.push(bg);
      if (bg[3] === 1) break;
    }
    let back = [255, 255, 255];
    for (const layer of layers.reverse()) back = over(layer, back);
    return back;
  };
  let minText = 99, minIcon = 99;
  const badText = [], badIcon = [], items = [];
  for (const node of [el, ...el.querySelectorAll('*')]) {
    const style = getComputedStyle(node);
    if (style.visibility === 'hidden' || style.display === 'none') continue;
    const rect = node.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) continue;
    const disabled = !!node.closest(':disabled');
    if (disabled) continue;
    const isSvg = node.localName === 'svg';
    const hasText = !isSvg && [...node.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (!isSvg && !hasText) continue;
    const back = bgAt(node);
    const front = over(rgba(style.color), back);
    const r = ratioOf(front, back);
    const label = isSvg
      ? 'icon:' + ([...(node.classList || [])].find((k) => k.startsWith('lucide-')) || 'svg')
      : node.textContent.trim().slice(0, 24);
    items.push({ kind: isSvg ? 'icon' : 'text', label, ratio: r });
    if (isSvg) {
      if (r < minIcon) minIcon = r;
      if (r < 3.0) badIcon.push({ label, ratio: r });
    } else {
      if (r < minText) minText = r;
      if (r < 4.5) badText.push({ label, ratio: r });
    }
  }
  return { minText, minIcon, badText, badIcon, count: items.length };
}"""


def git(cwd, *args):
    res = subprocess.run(['git', *args], cwd=cwd, capture_output=True, text=True, check=False)
    assert res.returncode == 0, f'git {args} failed: {res.stderr}'
    return res.stdout.strip()


def make_writable(path: Path):
    if path.exists():
        os.chmod(path, stat.S_IWRITE | stat.S_IREAD)


def set_theme(page, theme):
    page.evaluate(
        """t => {
            const d = document.documentElement;
            d.dataset.theme = t;
            d.classList.toggle('dark', t === 'dark');
            d.style.colorScheme = t;
        }""",
        theme,
    )
    still(page, 'body')


def take_trio(page, locator, stem):
    """Captures light, dark, and grayscale screenshots of `locator` into `shots_dir`."""
    for theme in ('light', 'dark'):
        set_theme(page, theme)
        locator.screenshot(path=shots_dir / f'{stem}-{theme}.png')
    set_theme(page, 'light')
    page.evaluate("() => { document.documentElement.style.filter = 'grayscale(100%)'; }")
    still(page, 'body')
    locator.screenshot(path=shots_dir / f'{stem}-gray.png')
    page.evaluate("() => { document.documentElement.style.filter = ''; }")
    still(page, 'body')


def wait_local_ready(page, url, auth, project_id):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        res = page.request.get(url + f'api/local-projects/{project_id}', headers=auth)
        assert res.ok, res.text()
        data = res.json()
        proj = data.get('project', data)
        if proj.get('status') == 'READY' and proj.get('hasCopy'):
            return proj
        time.sleep(0.1)
    raise AssertionError(f'local project {project_id} did not become READY')


def setup_conflict_round(
    page, url, auth, db_path, work_dir: Path, project_id: str, mirror_path: Path,
    session_id: str, run_id: str, base_files: dict, member_files: dict, user_edits: dict,
    readonly_paths=(),
):
    """Creates a real local-folder conflict round in the real Rust kernel & real mirror."""
    # Restore writable permissions before updating base files
    for p in work_dir.rglob('*'):
        if p.is_file():
            make_writable(p)
    for rel, content in base_files.items():
        fp = work_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))

    # Sync mirror to base_files via real kernel refresh endpoint
    res = page.request.post(url + f'api/local-projects/{project_id}/refresh', headers=auth, data='{}')
    assert res.ok, res.text()
    wait_local_ready(page, url, auth, project_id)

    orig_sha = git(mirror_path, 'rev-parse', 'HEAD')
    orig_branch = git(mirror_path, 'symbolic-ref', 'HEAD')
    repo_common = str((mirror_path / '.git').resolve())
    plan_id = run_id.removeprefix('run_')
    tail = hashlib.sha256(run_id.encode()).hexdigest()[:6]
    branch = f'agentoffice/run-{run_id}-{tail}'
    scratch_dir = mirror_path.parent / f'agentoffice-run-{run_id}-{tail}'
    cand_dir = scratch_dir / 'checkout'
    if scratch_dir.exists():
        shutil.rmtree(scratch_dir)
    scratch_dir.mkdir(parents=True, exist_ok=True)
    git(mirror_path, 'worktree', 'add', '-q', '-b', branch, str(cand_dir), orig_sha)
    for rel, content in member_files.items():
        fp = cand_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))
    git(cand_dir, 'add', '-A')
    git(cand_dir, 'commit', '-q', '-m', f'member {run_id}')
    cand_sha = git(cand_dir, 'rev-parse', 'HEAD')

    # Read current routing policy and authorize ['test'] for this workspace so review passes has_review
    policy = page.request.get(url + 'api/routing-policy', headers=auth).json()['policy']
    approved_map = dict(policy.get('approvedVerificationChecksByWorkspace') or {})
    if approved_map.get(str(work_dir)) != ['test']:
        approved_map[str(work_dir)] = ['test']
        policy['approvedVerificationChecksByWorkspace'] = approved_map
        put_res = page.request.put(
            url + 'api/routing-policy',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps(policy),
        )
        assert put_res.ok, put_res.text()
        policy = put_res.json()['policy']
    goal = f'冲突测试 {run_id}'
    task = {
        'id': 't1',
        'agentId': 'codex',
        'title': '改文件',
        'executionSpec': '修改测试文件',
        'targetFiles': sorted(member_files.keys()),
    }
    plan_payload = {
        'planId': plan_id,
        'runId': run_id,
        'status': 'APPROVED',
        'revisionCount': 0,
        'originalGoal': goal,
        'planMarkdown': goal,
        'proposedTasks': [task],
        'attachmentIds': [],
        'disablePrerequisites': True,
    }
    conn = sqlite3.connect(db_path, timeout=20)
    try:
        sup_id = conn.execute('SELECT supervisor_agent_id FROM sessions WHERE id = ?', (session_id,)).fetchone()[0]
        now_ms = int(time.time() * 1000)
        thread_id = f'thr_{plan_id}_t1'
        run_doc = {
            'runId': run_id,
            'planId': plan_id,
            'sessionId': session_id,
            'revision': 1,
            'revisionCount': 0,
            'schemaVersion': 1,
            'phase': 'REVIEWED',
            'settled': True,
            'goal': goal,
            'workspace': str(mirror_path),
            'repository': repo_common,
            'workspaceKey': str(work_dir),
            'userWorkspace': str(work_dir),
            'supervisorId': sup_id,
            'allowAutoPublish': True,
            'policy': policy,
            'targetKind': 'localFolder',
            'localProjectId': project_id,
            'originalSha': orig_sha,
            'originalBranch': orig_branch,
            'candidateSha': cand_sha,
            'candidateBranch': branch,
            'candidatePath': str(cand_dir),
            'publishIntent': cand_sha,
            'qualityRequired': False,
            'disablePrerequisites': True,
            'attachmentIds': [],
            'threadIds': [thread_id],
            'taskThreads': {'t1': thread_id},
            'tasks': [task],
            'review': {'sha': cand_sha, 'passed': True, 'checks': ['test'], 'reasons': ['符合要求']},
            'attempts': [{
                'taskId': 't1',
                'threadId': thread_id,
                'agentId': 'codex',
                'input': orig_sha,
                'before': orig_sha,
                'after': cand_sha,
                'exitCode': 0,
                'exitedAt': now_ms,
                'receipt': 'PASSED',
                'dependencies': {},
                'path': str(cand_dir),
                'branch': branch,
            }],
        }
        with conn:
            conn.execute(
                '''INSERT OR REPLACE INTO thread_nodes
                   (id, session_id, agent_id, agent_name, title, status, progress, execution_spec,
                    target_files_json, attachments_json, latest_line, log_snapshot, receipt_json,
                    attempt, max_attempts, rework_reason, worktree_path, created_at, updated_at)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)''',
                (
                    thread_id, session_id, 'codex', 'Codex', '改文件', 'DONE', 100.0, '修改测试文件',
                    json.dumps(sorted(member_files.keys())), '[]', '完成', '', json.dumps({'status': 'PASSED'}),
                    1, 3, None, str(cand_dir), now_ms, now_ms,
                ),
            )
            conn.execute(
                'INSERT OR REPLACE INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
                (f'msg_{plan_id}', session_id, sup_id, '主控', 'PLAN_PROPOSAL', goal, '[]', json.dumps(plan_payload, ensure_ascii=False), now_ms),
            )
            conn.execute(
                'INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)',
                (f'orchestration_run:{run_id}', json.dumps(run_doc, ensure_ascii=False), now_ms),
            )
    finally:
        conn.close()

    # Apply user edits on disk + optional read-only flag
    for rel, content in user_edits.items():
        fp = work_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))
    for rel in readonly_paths:
        os.chmod(work_dir / rel, stat.S_IREAD)

    # Trigger real publish -> real kernel produces WRITEBACK_CONFLICT
    recs = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()
    rec = next(r for r in recs['recoveries'] if r['runId'] == run_id)
    assert 'shown' in rec, f'missing shown in rec: {rec}'
    pub_body = {
        'action': 'publish',
        'revision': rec['revision'],
        'expectedSha': rec['expectedSha'],
        'idempotencyKey': f'pub-{run_id}',
        'shown': rec['shown'],
    }
    pub_res = page.request.post(
        url + f'api/sessions/{session_id}/recoveries/{run_id}',
        headers={**auth, 'Content-Type': 'application/json'},
        data=json.dumps(pub_body),
    )
    assert pub_res.status == 409, f'expected 409 WRITEBACK_CONFLICT, got {pub_res.status}: {pub_res.text()}'
    assert pub_res.json().get('code') == 'WRITEBACK_CONFLICT', pub_res.text()


def reload_and_open_session(page, url, tmp):
    page.goto(url, wait_until='domcontentloaded')
    connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    proc = subprocess.Popen(
        [shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN],
        cwd=root,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    page = browser.new_page(viewport={'width': 1280, 'height': 860}, locale='zh-CN')
    page.set_default_timeout(20000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())

    work_dir = Path(tmp) / 'conflict-project'
    work_dir.mkdir(parents=True, exist_ok=True)
    db_path = Path(tmp) / '.agenthub' / 'history.db'

    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout), 'fixture did not become ready'
        token = (Path(tmp) / 'fixture-session').read_text()
        auth = {'Authorization': 'Bearer ' + token}

        # Seed initial files and register local project through real kernel API
        for name, body in (('A.txt', 'base-A\n'), ('B.txt', 'base-B\n'), ('C.txt', 'base-C\n')):
            (work_dir / name).write_bytes(body.encode('utf-8'))

        inspect_res = page.request.post(
            url + 'api/local-projects/inspect',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'path': str(work_dir)}),
        )
        assert inspect_res.ok, inspect_res.text()
        create_res = page.request.post(
            url + 'api/local-projects',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({
                'path': str(work_dir),
                'consent': {'accepted': True, 'textHash': hashlib.sha256(b'test-consent').hexdigest()},
            }),
        )
        assert create_res.ok, create_res.text()
        project_id = create_res.json()['project']['id']
        wait_local_ready(page, url, auth, project_id)

        conn = sqlite3.connect(db_path, timeout=20)
        try:
            mirror_path = Path(conn.execute('SELECT mirror_path FROM local_projects WHERE id = ?', (project_id,)).fetchone()[0])
        finally:
            conn.close()

        sess_res = page.request.post(
            url + 'api/sessions?timeline=1',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'title': '写回冲突测试', 'workspacePath': str(work_dir)}),
        )
        assert sess_res.ok, sess_res.text()
        sess_obj = sess_res.json()['session']
        session_id = (sess_obj.get('session') or sess_obj)['id']

        # ---------------- Route A + B + C ----------------
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_abc',
            base_files={'A.txt': 'base-A\n', 'B.txt': 'base-B\n', 'C.txt': 'base-C\n'},
            member_files={'A.txt': 'member-A-v1\n', 'B.txt': 'member-B-v1\n', 'C.txt': 'member-C-v1\n'},
            user_edits={'A.txt': 'user-A-v1\n', 'B.txt': 'user-B-v1\n'},
        )
        reload_and_open_session(page, url, tmp)
        # Switch to our local folder session
        page.get_by_text('写回冲突测试').first.click()
        open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
        open_btn.wait_for(state='visible')
        open_btn.click()

        decide = page.get_by_test_id('conflict-decide')
        expect(decide).to_be_visible()
        rows = decide.get_by_test_id('conflict-row')
        expect(rows).to_have_count(2)
        expect(decide.get_by_test_id('conflict-progress-count')).to_contain_text('共 2 个，已决定 0 个')
        for i in range(2):
            expect(rows.nth(i).get_by_test_id('conflict-row-status')).to_contain_text('还没决定')
        submit_btn = decide.get_by_test_id('conflict-confirm-submit')
        expect(submit_btn).to_be_disabled()
        take_trio(page, decide, 'list')
        print('PASS A: 3-file conflict opens 2 undecided rows and disabled confirm', flush=True)

        row_a = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
        row_b = decide.locator('[data-testid="conflict-row"][data-conflict-path="B.txt"]')
        expect(row_a.get_by_test_id('conflict-use-member-btn')).to_be_disabled()
        row_a.get_by_test_id('conflict-view-btn').click()
        expect(row_a.get_by_test_id('conflict-sides')).to_be_visible()
        expect(row_a.get_by_test_id('conflict-side-user')).to_contain_text('你的文件夹里现在的')
        expect(row_a.get_by_test_id('conflict-side-member')).to_contain_text('成员交回的')
        assert row_a.get_by_test_id('conflict-side-user').get_by_test_id('conflict-side-content').inner_text() == 'user-A-v1\n'
        assert row_a.get_by_test_id('conflict-side-member').get_by_test_id('conflict-side-content').inner_text() == 'member-A-v1\n'
        take_trio(page, row_a, 'two-sides')

        expect(row_a.get_by_test_id('conflict-use-member-btn')).to_be_enabled()
        row_a.get_by_test_id('conflict-use-member-btn').click()
        expect(row_a.get_by_test_id('conflict-row-status')).to_contain_text('用成员的')

        row_b.get_by_test_id('conflict-keep-mine-btn').click()
        expect(row_b.get_by_test_id('conflict-row-status')).to_contain_text('留我的')
        expect(decide.get_by_test_id('conflict-progress-count')).to_contain_text('共 2 个，已决定 2 个')
        bc_summary_el = decide.get_by_test_id('conflict-confirm-summary')
        expect(bc_summary_el).to_contain_text('将把 1 个文件换成成员的版本')
        expect(bc_summary_el).to_contain_text('保留 1 个你的版本')
        expect(bc_summary_el).to_contain_text('其他文件照常写进你的文件夹')
        bc_summary = bc_summary_el.inner_text()
        assert '不会改动你的文件夹' not in bc_summary, f'unexpected false summary in B: {bc_summary}'
        take_trio(page, decide.get_by_test_id('conflict-confirm-bar'), 'confirm-bar')
        print('PASS B: view two sides, enable useMember for A, keepMine for B, summary 1 and 1 + non-conflict note', flush=True)

        # Route I (part 1): Contrast on ConflictDecide (mixed states + confirm bar) in light & dark
        contrast_results = {}
        for theme in ('light', 'dark'):
            set_theme(page, theme)
            cr = decide.evaluate(CONTRAST_JS)
            contrast_results[f'conflict-decide-{theme}'] = cr
            assert not cr['badText'] and not cr['badIcon'], f'contrast fail {theme}: {cr}'

        # Route G: Anti-mispress (6 rapid clicks on choice buttons + 1s held Enter -> 0 overwrite requests; disjoint bboxes)
        overwrite_reqs = []
        def track_req(req):
            if req.method == 'POST' and f'/api/sessions/{session_id}/recoveries/' in req.url and not req.url.endswith('/conflict-content'):
                overwrite_reqs.append(req.url)
        page.on('request', track_req)

        submit_box = submit_btn.bounding_box()
        assert submit_box is not None
        for btn in decide.locator('[data-testid="conflict-keep-mine-btn"], [data-testid="conflict-use-member-btn"]').all():
            b = btn.bounding_box()
            assert b is not None
            disjoint = (
                b['x'] + b['width'] <= submit_box['x']
                or submit_box['x'] + submit_box['width'] <= b['x']
                or b['y'] + b['height'] <= submit_box['y']
                or submit_box['y'] + submit_box['height'] <= b['y']
            )
            assert disjoint, f'choice button {b} intersects confirm button {submit_box}'

        for btn in (row_a.get_by_test_id('conflict-use-member-btn'), row_b.get_by_test_id('conflict-keep-mine-btn')):
            b = btn.bounding_box()
            cx, cy = b['x'] + b['width'] / 2, b['y'] + b['height'] / 2
            for _ in range(6):
                page.mouse.click(cx, cy)
        row_b.get_by_test_id('conflict-keep-mine-btn').focus()
        page.keyboard.down('Enter')
        page.wait_for_timeout(1000)
        page.keyboard.up('Enter')
        assert len(overwrite_reqs) == 0, f'unexpected overwrite requests during rapid clicks / held Enter: {overwrite_reqs}'
        print('PASS G: 6 rapid clicks and 1s held Enter sent 0 overwrite requests; confirm bbox disjoint', flush=True)

        # Route C: Confirm via press_agrees -> receipt + disk check
        press_agrees(page, submit_btn)
        decide.wait_for(state='detached')
        kept_group = page.get_by_test_id('wb-group-keptByUser').first
        expect(kept_group).to_be_visible()
        expect(kept_group).to_contain_text('按你的选择保留了你的版本（成员的改动没有写进去）')
        expect(kept_group).to_contain_text('B.txt')
        take_trio(page, kept_group, 'receipt-kept-by-user')
        for theme in ('light', 'dark'):
            set_theme(page, theme)
            cr = kept_group.evaluate(CONTRAST_JS)
            contrast_results[f'keptByUser-{theme}'] = cr
            assert not cr['badText'] and not cr['badIcon'], f'keptByUser contrast fail {theme}: {cr}'

        assert (work_dir / 'A.txt').read_bytes() == b'member-A-v1\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-B-v1\n'
        assert (work_dir / 'C.txt').read_bytes() == b'member-C-v1\n'
        replaced_cnt = sum(1 for p, exp in (('A.txt', b'member-A-v1\n'), ('B.txt', b'member-B-v1\n')) if (work_dir / p).read_bytes() == exp)
        kept_cnt = sum(1 for p, exp in (('A.txt', b'user-A-v1\n'), ('B.txt', b'user-B-v1\n')) if (work_dir / p).read_bytes() == exp)
        assert f'将把 {replaced_cnt} 个文件换成成员的版本' in bc_summary
        assert f'保留 {kept_cnt} 个你的版本' in bc_summary
        assert ((work_dir / 'C.txt').read_bytes() == b'member-C-v1\n') == ('其他文件照常写进你的文件夹' in bc_summary)
        print('PASS C: confirmed overwrite; keptByUser has B; disk A/C=member, B=user unchanged and matches B summary', flush=True)

        # ---------------- Route D: Stale seen after viewing A ----------------
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_d',
            base_files={'A.txt': 'base-A2\n', 'B.txt': 'base-B2\n', 'C.txt': 'base-C2\n'},
            member_files={'A.txt': 'member-A2\n', 'B.txt': 'member-B2\n', 'C.txt': 'member-C2\n'},
            user_edits={'A.txt': 'user-A2\n', 'B.txt': 'user-B2\n'},
        )
        reload_and_open_session(page, url, tmp)
        page.get_by_text('写回冲突测试').first.click()
        open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
        open_btn.wait_for(state='visible')
        open_btn.click()
        decide = page.get_by_test_id('conflict-decide')
        row_a = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
        row_b = decide.locator('[data-testid="conflict-row"][data-conflict-path="B.txt"]')
        row_a.get_by_test_id('conflict-view-btn').click()
        expect(row_a.get_by_test_id('conflict-sides')).to_be_visible()
        row_a.get_by_test_id('conflict-use-member-btn').click()
        row_b.get_by_test_id('conflict-keep-mine-btn').click()

        # Mutate A.txt on disk after viewing
        (work_dir / 'A.txt').write_bytes(b'user-A2-edited-after-view\n')
        press_agrees(page, decide.get_by_test_id('conflict-confirm-submit'))
        decide.get_by_test_id('conflict-banner').wait_for(state='visible')
        expect(decide.get_by_test_id('conflict-banner')).to_contain_text('看过之后又变了')
        expect(row_a.get_by_test_id('conflict-row-status')).to_contain_text('还没决定')
        expect(row_a.get_by_test_id('conflict-sides')).to_have_count(0)
        assert (work_dir / 'A.txt').read_bytes() == b'user-A2-edited-after-view\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-B2\n'
        assert (work_dir / 'C.txt').read_bytes() == b'base-C2\n'
        print('PASS D: OVERWRITE_SEEN_STALE shown, A reset & collapsed, disk A=mutated, B/C untouched', flush=True)

        # ---------------- Route E: Keep all mine ----------------
        # End run_d first so local project is free for refresh and run_e is the active recovery card
        recs_now = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()['recoveries']
        rec_d = next((r for r in recs_now if r['runId'] == 'run_d'), None)
        if rec_d:
            end_res = page.request.post(
                url + f'api/sessions/{session_id}/recoveries/run_d',
                headers={**auth, 'Content-Type': 'application/json'},
                data=json.dumps({'action': 'end', 'revision': rec_d['revision'], 'expectedSha': rec_d['expectedSha'], 'idempotencyKey': 'end-d'}),
            )
            assert end_res.ok, end_res.text()
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_e',
            base_files={'A.txt': 'base-A3\n', 'B.txt': 'base-B3\n', 'C.txt': 'base-C3\n'},
            member_files={'A.txt': 'member-A3\n', 'B.txt': 'member-B3\n', 'C.txt': 'member-C3\n'},
            user_edits={'A.txt': 'user-A3\n', 'B.txt': 'user-B3\n'},
        )
        reload_and_open_session(page, url, tmp)
        page.get_by_text('写回冲突测试').first.click()
        open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
        open_btn.wait_for(state='visible')
        open_btn.click()
        decide = page.get_by_test_id('conflict-decide')
        decide.get_by_test_id('conflict-keep-all-mine').click()
        e_summary_el = decide.get_by_test_id('conflict-confirm-summary')
        expect(e_summary_el).to_contain_text('将保留 2 个你的版本')
        expect(e_summary_el).to_contain_text('其他文件照常写进你的文件夹')
        e_summary = e_summary_el.inner_text()
        assert '不会改动你的文件夹' not in e_summary, f'unexpected false summary in E: {e_summary}'
        press_agrees(page, decide.get_by_test_id('conflict-confirm-submit'))
        decide.wait_for(state='detached')
        a_bytes = (work_dir / 'A.txt').read_bytes()
        b_bytes = (work_dir / 'B.txt').read_bytes()
        c_bytes = (work_dir / 'C.txt').read_bytes()
        assert a_bytes == b'user-A3\n' and b_bytes == b'user-B3\n'
        # Non-conflicting C.txt is written to member version by kernel publish.rs, matching the pre-confirm summary.
        assert c_bytes == b'member-C3\n', f'unexpected C.txt bytes: {c_bytes!r}'
        assert (c_bytes == b'member-C3\n') == ('其他文件照常写进你的文件夹' in e_summary)
        print(f'PASS E: keep-all-mine confirmed; A=user, B=user, C={c_bytes.decode().strip()} matches pre-confirm summary', flush=True)

        # ---------------- Route F: Read-only file (Windows only) ----------------
        if os.name == 'nt':
            setup_conflict_round(
                page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_f',
                base_files={'A.txt': 'base-A4\n', 'RO.txt': 'base-RO\n'},
                member_files={'A.txt': 'member-A4\n', 'RO.txt': 'member-RO\n'},
                user_edits={'A.txt': 'user-A4\n', 'RO.txt': 'user-RO\n'},
                readonly_paths=('RO.txt',),
            )
            reload_and_open_session(page, url, tmp)
            page.get_by_text('写回冲突测试').first.click()
            open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
            expect(open_btn).to_be_visible()
            open_btn.click()
            decide = page.get_by_test_id('conflict-decide')
            row_ro = decide.locator('[data-testid="conflict-row"][data-conflict-path="RO.txt"]')
            row_a = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
            expect(row_ro.get_by_test_id('conflict-use-member-btn')).to_be_disabled()
            expect(row_ro.get_by_test_id('conflict-row-not-allowed')).to_be_visible()
            take_trio(page, row_ro, 'not-allowed-row')
            for theme in ('light', 'dark'):
                set_theme(page, theme)
                cr = row_ro.evaluate(CONTRAST_JS)
                contrast_results[f'not-allowed-{theme}'] = cr
                assert not cr['badText'] and not cr['badIcon'], f'not-allowed contrast fail {theme}: {cr}'

            row_ro.get_by_test_id('conflict-keep-mine-btn').click()
            row_a.get_by_test_id('conflict-view-btn').click()
            expect(row_a.get_by_test_id('conflict-sides')).to_be_visible()
            row_a.get_by_test_id('conflict-use-member-btn').click()
            press_agrees(page, decide.get_by_test_id('conflict-confirm-submit'))
            decide.wait_for(state='detached')
            assert (work_dir / 'RO.txt').read_bytes() == b'user-RO\n'
            assert (work_dir / 'A.txt').read_bytes() == b'member-A4\n'
            make_writable(work_dir / 'RO.txt')
            print('PASS F: read-only row disabled with visible reason; keepMine + rest written', flush=True)
        else:
            print('PASS F: skipped on non-Windows platform (read-only attribute check is Windows-specific)', flush=True)

        # ---------------- Route K (CDSIG): PositionNotice + ConflictDecide overlay ----------------
        # Note: on this base (b3ac3d04), crates/kernel/src/org/routes.rs has ENFORCEABLE = false
        # (and effective.rs has APPLIED = routes::ENFORCEABLE || cfg!(test)), so PUT /api/org refuses
        # enforced=true with 409 ORG_NOT_READY and the release kernel cannot emit positionNotice itself.
        # Closest real combination: real local-folder conflict round in the real Rust kernel + real
        # conflict-content + real overwrite write-back to disk, with page.route overlaying positionNotice
        # and shown version on GET /recoveries and restoring the kernel's real shown on final POST.
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_k',
            base_files={'A.txt': 'base-AK\n', 'B.txt': 'base-BK\n', 'C.txt': 'base-CK\n'},
            member_files={'A.txt': 'member-AK\n', 'B.txt': 'member-BK\n', 'C.txt': 'member-CK\n'},
            user_edits={'A.txt': 'user-AK\n', 'B.txt': 'user-BK\n'},
        )
        pos_state = {'version': 1, 'real_shown': None}
        notice_v1 = [{
            'taskId': 't1',
            'files': ['A.txt', 'C.txt'],
            'reason': '成员「Codex」现在的职位只允许修改 docs/**，不能改这些文件',
        }]
        notice_v2 = [{
            'taskId': 't1',
            'files': ['A.txt', 'B.txt', 'C.txt'],
            'reason': '成员「Codex」现在的职位已收窄为只读，不能改任何文件',
        }]
        k_overwrite_reqs = []

        def handle_k_recoveries(route):
            resp = route.fetch()
            data = resp.json()
            for rec in data.get('recoveries', []):
                if rec.get('runId') == 'run_k':
                    pos_state['real_shown'] = rec.get('shown')
                    rec['positionNotice'] = notice_v1 if pos_state['version'] == 1 else notice_v2
                    rec['shown'] = f"{pos_state['real_shown']}-pos{pos_state['version']}"
            route.fulfill(response=resp, json=data)

        def handle_k_confirm(route):
            if route.request.method == 'POST':
                body = json.loads(route.request.post_data or '{}')
                if body.get('action') == 'overwrite':
                    k_overwrite_reqs.append(body)
                    if body.get('shown') == f"{pos_state['real_shown']}-pos2":
                        body['shown'] = pos_state['real_shown']
                        route.continue_(post_data=json.dumps(body))
                        return
            route.continue_()

        rec_pattern = re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries$')
        confirm_pattern = re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_k$')
        page.route(rec_pattern, handle_k_recoveries)
        page.route(confirm_pattern, handle_k_confirm)

        reload_and_open_session(page, url, tmp)
        page.get_by_text('写回冲突测试').first.click()
        open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
        open_btn.wait_for(state='visible')
        open_btn.click()

        decide = page.get_by_test_id('conflict-decide')
        expect(decide).to_be_visible()
        pos_notice = decide.get_by_test_id('position-notice')
        expect(pos_notice).to_be_visible()
        expect(pos_notice).to_contain_text('职位限制提醒')
        expect(pos_notice).to_contain_text('A.txt')
        expect(pos_notice).to_contain_text('C.txt')
        expect(decide.get_by_test_id('conflict-row')).to_have_count(2)
        # Non-color distinction: PositionNotice has its own icon + heading; conflict rows have badge icons + text.
        assert pos_notice.locator('svg').count() >= 1, 'position-notice must render a shape icon'
        assert decide.get_by_test_id('conflict-row').first.get_by_test_id('conflict-row-status').locator('svg').count() >= 1

        take_trio(page, decide, 'position-notice-conflict')
        for theme in ('light', 'dark'):
            set_theme(page, theme)
            cr = decide.evaluate(CONTRAST_JS)
            contrast_results[f'position-notice-conflict-{theme}'] = cr
            assert not cr['badText'] and not cr['badIcon'], f'position-notice-conflict contrast fail {theme}: {cr}'

        row_a = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
        row_b = decide.locator('[data-testid="conflict-row"][data-conflict-path="B.txt"]')
        row_a.get_by_test_id('conflict-view-btn').click()
        expect(row_a.get_by_test_id('conflict-sides')).to_be_visible()
        row_a.get_by_test_id('conflict-use-member-btn').click()
        row_b.get_by_test_id('conflict-keep-mine-btn').click()

        submit_btn = decide.get_by_test_id('conflict-confirm-submit')
        guard_before = submit_btn.get_attribute('data-agrees-to')
        assert guard_before and 'pos1' in guard_before, f'unexpected guard_before: {guard_before}'

        # ACCCDSIG Q9: user's own row edit must NOT shout "内容变了", but MUST restart cooldown because summary changed.
        wait_press_ready(page, submit_btn)
        expect(submit_btn).not_to_have_attribute('aria-disabled', 'true')
        row_a.get_by_test_id('conflict-keep-mine-btn').click()
        expect(decide.get_by_test_id('conflict-not-meant')).to_have_count(0)
        guard_self_edit = submit_btn.get_attribute('data-agrees-to')
        assert guard_self_edit and guard_self_edit != guard_before, 'user row edit must update guardName'
        expect(submit_btn).to_have_attribute('aria-disabled', 'true')
        row_a.get_by_test_id('conflict-use-member-btn').click()
        expect(decide.get_by_test_id('conflict-not-meant')).to_have_count(0)
        wait_press_ready(page, submit_btn)

        # ACCCDSIG Q5: measure button bboxes before/after conflict-not-meant appears at 1280px.
        cancel_btn_k = decide.get_by_test_id('conflict-cancel-btn')
        c_box_k_before = cancel_btn_k.bounding_box()
        s_box_k_before = submit_btn.bounding_box()

        # Position changes while panel is open -> refresh recoveries to deliver v2 notice + shown.
        # Guard must restart cooldown, tell user "内容变了" with an icon, and send 0 overwrite requests.
        pos_state['version'] = 2
        page.get_by_role('button', name='重新核对').first.click()
        expect(pos_notice).to_contain_text('只读')
        expect(pos_notice).to_contain_text('B.txt')
        not_meant = decide.get_by_test_id('conflict-not-meant')
        expect(not_meant).to_be_visible()
        expect(not_meant).to_contain_text('内容变了')
        expect(not_meant).to_contain_text('作废')
        assert not_meant.locator('svg').count() >= 1, 'conflict-not-meant must render a shape icon'
        c_box_k_after = cancel_btn_k.bounding_box()
        s_box_k_after = submit_btn.bounding_box()
        assert c_box_k_before and c_box_k_after and s_box_k_before and s_box_k_after
        k_cancel_dx = abs(c_box_k_after['x'] - c_box_k_before['x'])
        k_cancel_dy = abs(c_box_k_after['y'] - c_box_k_before['y'])
        k_submit_dx = abs(s_box_k_after['x'] - s_box_k_before['x'])
        k_submit_dy = abs(s_box_k_after['y'] - s_box_k_before['y'])
        print(f'ACCCDSIG CD-SHIFT-1280: cancel=({k_cancel_dx:.2f},{k_cancel_dy:.2f}) submit=({k_submit_dx:.2f},{k_submit_dy:.2f})', flush=True)
        assert max(k_cancel_dx, k_cancel_dy, k_submit_dx, k_submit_dy) <= 0.5, (
            f'ConflictDecide buttons shifted on not-meant: cancel={c_box_k_before}->{c_box_k_after}, submit={s_box_k_before}->{s_box_k_after}'
        )
        # Capture ACCCDSIG shots of ConflictDecide with positionNotice + not-meant visible
        take_trio(page, decide, 'acccdsig-conflict-not-meant')

        guard_after = submit_btn.get_attribute('data-agrees-to')
        assert guard_after and guard_after != guard_before and 'pos2' in guard_after, (
            f'guardName must change on positionNotice/shown update: before={guard_before}, after={guard_after}'
        )
        assert len(k_overwrite_reqs) == 0, f'position change must not trigger overwrite: {k_overwrite_reqs}'

        # ACCCDSIG Q5: observe confirm/cancel button widths & positions during 「正在提交…」 frame.
        page.evaluate("""() => {
          window.__cdSubmitMeasure = null;
          const sub = document.querySelector('[data-testid="conflict-confirm-submit"]');
          const can = document.querySelector('[data-testid="conflict-cancel-btn"]');
          if (!sub || !can) return;
          const beforeSub = sub.getBoundingClientRect();
          const beforeSubOw = sub.offsetWidth;
          const beforeCan = can.getBoundingClientRect();
          const obs = new MutationObserver(() => {
            if ((sub.textContent || '').includes('正在提交')) {
              const duringSub = sub.getBoundingClientRect();
              const duringSubOw = sub.offsetWidth;
              const duringCan = can.getBoundingClientRect();
              window.__cdSubmitMeasure = {
                beforeSub: { x: beforeSub.x, y: beforeSub.y, w: beforeSub.width, ow: beforeSubOw, h: beforeSub.height },
                duringSub: { x: duringSub.x, y: duringSub.y, w: duringSub.width, ow: duringSubOw, h: duringSub.height },
                beforeCan: { x: beforeCan.x, y: beforeCan.y, w: beforeCan.width, h: beforeCan.height },
                duringCan: { x: duringCan.x, y: duringCan.y, w: duringCan.width, h: duringCan.height },
              };
              obs.disconnect();
            }
          });
          obs.observe(sub, { childList: true, subtree: true, characterData: true });
        }""")

        # First press after cooldown expires with unchanged v2 content -> succeeds directly in 1 press
        # (no false "还有没看过的…第一下不算" prompt when everything is visible).
        press_agrees(page, submit_btn)
        decide.wait_for(state='detached')
        cd_sub_measure = page.evaluate('() => window.__cdSubmitMeasure')
        print('ACCCDSIG CD-SUBMIT-WIDTH: ' + json.dumps(cd_sub_measure, ensure_ascii=False), flush=True)
        assert cd_sub_measure, 'expected to observe ConflictDecide submitting state width'
        cd_sub_dw = abs(cd_sub_measure['duringSub']['ow'] - cd_sub_measure['beforeSub']['ow'])
        cd_can_dx = abs(cd_sub_measure['duringCan']['x'] - cd_sub_measure['beforeCan']['x'])
        assert cd_sub_dw <= 0.5 and cd_can_dx <= 0.5, f'ConflictDecide submit shifted buttons: {cd_sub_measure}'
        assert len(k_overwrite_reqs) == 1, f'expected exactly 1 overwrite request, got {len(k_overwrite_reqs)}'
        assert (work_dir / 'A.txt').read_bytes() == b'member-AK\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-BK\n'
        assert (work_dir / 'C.txt').read_bytes() == b'member-CK\n'
        page.unroute(rec_pattern, handle_k_recoveries)
        page.unroute(confirm_pattern, handle_k_confirm)
        print('PASS K: PositionNotice + conflict overlay restarted guard and announced change on v1->v2; 1st press after cooldown succeeded directly, disk A/C=member B=user', flush=True)

        # ---------------- Route H (60 conflicts) + Route J (960x640 narrow + long path) ----------------
        long_path = 'very-long-directory-segment/' * 6 + 'conflict-file-with-an-extremely-long-name-for-layout-check.txt'
        sixty_conflicts = [{'path': long_path, 'text': '你也改了它', 'canUseMember': True}] + [
            {'path': f'batch/file-{i:02d}.txt', 'text': '你也改了它', 'canUseMember': True} for i in range(1, 60)
        ]
        mock_wb = {
            'id': 'wb-60',
            'state': 'conflict',
            'at': 1798000000000,
            'message': '有 60 个冲突文件，没有写回。',
            'conflicts': sixty_conflicts,
            'canOverwrite': True,
        }
        mock_recoveries = [{
            'sessionId': session_id,
            'workspace': str(work_dir),
            'runId': 'run-60',
            'goal': '60 冲突演示',
            'phase': 'REVIEWED',
            'revision': 9,
            'expectedSha': 'a' * 40,
            'reason': '写回遇到 60 个冲突',
            'tasks': [],
            'actions': ['end', 'publish', 'overwrite'],
            'targetKind': 'localFolder',
            'writeBack': mock_wb,
            'shown': 'shown-60',
        }]
        page.route(
            re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries$'),
            lambda route: route.fulfill(json={'recoveries': mock_recoveries, 'deliveries': []}),
        )
        page.route(
            re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run-60/conflict-content$'),
            lambda route: route.fulfill(json={
                'path': long_path,
                'conflictReason': '你也改了它',
                'canUseMember': True,
                'seen': 'f' * 64,
                'seenUnavailableReason': None,
                'user': {'status': 'present', 'size': 40, 'content': 'user-side-narrow-check-line\n' * 3, 'truncated': False, 'reason': None},
                'member': {'status': 'present', 'size': 42, 'content': 'member-side-narrow-check-line\n' * 3, 'truncated': False, 'reason': None},
            }),
        )
        reload_and_open_session(page, url, tmp)
        page.get_by_text('写回冲突测试').first.click()
        open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
        open_btn.wait_for(state='visible')
        open_btn.click()
        decide = page.get_by_test_id('conflict-decide')
        expect(decide.get_by_test_id('conflict-row')).to_have_count(60)
        list_el = decide.get_by_test_id('conflict-list')
        confirm_bar = decide.get_by_test_id('conflict-confirm-bar')
        assert list_el.evaluate('e => e.scrollHeight > e.clientHeight'), '60-row list must scroll'
        confirm_bar.scroll_into_view_if_needed()
        vp = page.viewport_size
        bar_box = confirm_bar.bounding_box()
        assert bar_box and bar_box['y'] >= 0 and bar_box['y'] + bar_box['height'] <= vp['height'] + 1, f'confirm bar out of viewport: {bar_box}'
        decide.get_by_test_id('conflict-keep-all-mine').click()
        expect(decide.get_by_test_id('conflict-progress-count')).to_contain_text('共 60 个，已决定 60 个')
        expect(decide.get_by_test_id('conflict-confirm-submit')).to_be_enabled()
        # ACCCDSIG Q9: 60-row scroll to bottom and back to top -> "还有没看过的" never appears.
        list_el.evaluate('e => { e.scrollTop = e.scrollHeight; }')
        still(page, '[data-testid="conflict-decide"]')
        list_el.evaluate('e => { e.scrollTop = 0; }')
        still(page, '[data-testid="conflict-decide"]')
        assert '还有没看过' not in decide.inner_text(), 'ConflictDecide must not falsely say 还有没看过'
        print('PASS H: 60 conflict files scroll cleanly with confirm bar in viewport; keep-all-mine decides all 60; no false unread prompt', flush=True)

        # Route J: Narrow viewport 960x640 -> two columns do not overlap; long path does not overflow
        page.set_viewport_size({'width': 960, 'height': 640})
        still(page, '[data-testid="conflict-decide"]')
        first_row = decide.get_by_test_id('conflict-row').first
        first_row.get_by_test_id('conflict-view-btn').click()
        expect(first_row.get_by_test_id('conflict-sides')).to_be_visible()
        u_box = first_row.get_by_test_id('conflict-side-user').bounding_box()
        m_box = first_row.get_by_test_id('conflict-side-member').bounding_box()
        assert u_box and m_box and u_box['x'] + u_box['width'] <= m_box['x'] + 1, f'columns overlap at 960x640: user={u_box}, member={m_box}'
        assert first_row.evaluate('e => e.scrollWidth <= e.clientWidth + 1'), 'long path overflows horizontally at 960x640'
        print('PASS J: 960x640 two columns disjoint and long path does not overflow', flush=True)

        # Print contrast summary for Route I
        print('PASS I: contrast summary ' + json.dumps(contrast_results, ensure_ascii=False), flush=True)
        assert not errors, f'page errors: {errors}'
        page.close()
    finally:
        for p in work_dir.rglob('*'):
            if p.is_file():
                make_writable(p)
        if (Path(tmp) / 'kernel.pid').exists():
            stop_fixture(proc, tmp)
        elif proc.poll() is None:
            proc.stdin.close()
            proc.wait(timeout=10)
        browser.close()
