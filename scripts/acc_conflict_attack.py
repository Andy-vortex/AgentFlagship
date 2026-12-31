"""Independent acceptance attack suite for ACCL9CUI (real Chrome, production UI, real Rust kernel, real local folder).
Usage: python3 scripts/acc_conflict_attack.py OUT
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
from browser_session import STOP_ON_STDIN, connect, press_agrees, still, stop_fixture

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
shots_dir = Path('D:/Agent-Office/logs/agy/accl9cui/shots')
shots_dir.mkdir(parents=True, exist_ok=True)

# Independent contrast checker: measures ALL visible non-disabled text, svg icons, and alerts/notices/banners.
INDEP_CONTRAST_JS = """(el) => {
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
  const badText = [], badIcon = [], special = [];
  let count = 0;
  for (const node of [el, ...el.querySelectorAll('*')]) {
    const style = getComputedStyle(node);
    if (style.visibility === 'hidden' || style.display === 'none' || parseFloat(style.opacity) === 0) continue;
    const rect = node.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) continue;
    if (node.closest(':disabled')) continue;
    const isSvg = node.localName === 'svg';
    const hasText = !isSvg && [...node.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (!isSvg && !hasText) continue;
    const back = bgAt(node);
    const front = over(rgba(style.color), back);
    const r = ratioOf(front, back);
    const tid = node.closest('[data-testid]')?.getAttribute('data-testid') || '';
    const label = isSvg
      ? 'icon:' + ([...(node.classList || [])].find((k) => k.startsWith('lucide-')) || 'svg') + '@' + tid
      : node.textContent.trim().slice(0, 28) + '@' + tid;
    count++;
    if (['conflict-row-notice', 'conflict-not-meant', 'conflict-banner', 'conflict-row-incomplete', 'conflict-row-not-allowed', 'conflict-row-status'].includes(tid)) {
      special.push({ kind: isSvg ? 'icon' : 'text', tid, label, ratio: r });
    }
    if (isSvg) {
      if (r < minIcon) minIcon = r;
      if (r < 3.0) badIcon.push({ label, ratio: r });
    } else {
      if (r < minText) minText = r;
      if (r < 4.5) badText.push({ label, ratio: r });
    }
  }
  return { minText, minIcon, badText, badIcon, count, special };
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


def end_run_if_present(page, url, auth, session_id, run_id):
    recs = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()['recoveries']
    rec = next((r for r in recs if r['runId'] == run_id), None)
    if rec:
        res = page.request.post(
            url + f'api/sessions/{session_id}/recoveries/{run_id}',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'action': 'end', 'revision': rec['revision'], 'expectedSha': rec['expectedSha'], 'idempotencyKey': f'end-{run_id}-{time.time_ns()}'}),
        )
        assert res.ok, res.text()


def setup_conflict_round(
    page, url, auth, db_path, work_dir: Path, project_id: str, mirror_path: Path,
    session_id: str, run_id: str, base_files: dict, member_files: dict, user_edits: dict,
    readonly_paths=(),
):
    for p in list(work_dir.rglob('*')):
        if p.is_file():
            make_writable(p)
            p.unlink()
    for rel, content in base_files.items():
        fp = work_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))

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

    goal = f'独立验收 {run_id}'
    task = {
        'id': 't1', 'agentId': 'codex', 'title': '改文件', 'executionSpec': '修改测试文件',
        'targetFiles': sorted(member_files.keys()),
    }
    plan_payload = {
        'planId': plan_id, 'runId': run_id, 'status': 'APPROVED', 'revisionCount': 0,
        'originalGoal': goal, 'planMarkdown': goal, 'proposedTasks': [task],
        'attachmentIds': [], 'disablePrerequisites': True,
    }
    conn = sqlite3.connect(db_path, timeout=20)
    try:
        sup_id = conn.execute('SELECT supervisor_agent_id FROM sessions WHERE id = ?', (session_id,)).fetchone()[0]
        now_ms = int(time.time() * 1000)
        thread_id = f'thr_{plan_id}_t1'
        run_doc = {
            'runId': run_id, 'planId': plan_id, 'sessionId': session_id, 'revision': 1, 'revisionCount': 0,
            'schemaVersion': 1, 'phase': 'REVIEWED', 'settled': True, 'goal': goal,
            'workspace': str(mirror_path), 'repository': repo_common, 'workspaceKey': str(work_dir),
            'userWorkspace': str(work_dir), 'supervisorId': sup_id, 'allowAutoPublish': True, 'policy': policy,
            'targetKind': 'localFolder', 'localProjectId': project_id, 'originalSha': orig_sha,
            'originalBranch': orig_branch, 'candidateSha': cand_sha, 'candidateBranch': branch,
            'candidatePath': str(cand_dir), 'publishIntent': cand_sha, 'qualityRequired': False,
            'disablePrerequisites': True, 'attachmentIds': [], 'threadIds': [thread_id],
            'taskThreads': {'t1': thread_id}, 'tasks': [task],
            'review': {'sha': cand_sha, 'passed': True, 'checks': ['test'], 'reasons': ['符合要求']},
            'attempts': [{
                'taskId': 't1', 'threadId': thread_id, 'agentId': 'codex', 'input': orig_sha,
                'before': orig_sha, 'after': cand_sha, 'exitCode': 0, 'exitedAt': now_ms,
                'receipt': 'PASSED', 'dependencies': {}, 'path': str(cand_dir), 'branch': branch,
            }],
        }
        with conn:
            conn.execute(
                '''INSERT OR REPLACE INTO thread_nodes
                   (id, session_id, agent_id, agent_name, title, status, progress, execution_spec,
                    target_files_json, attachments_json, latest_line, log_snapshot, receipt_json,
                    attempt, max_attempts, rework_reason, worktree_path, created_at, updated_at)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)''',
                (thread_id, session_id, 'codex', 'Codex', '改文件', 'DONE', 100.0, '修改测试文件',
                 json.dumps(sorted(member_files.keys())), '[]', '完成', '', json.dumps({'status': 'PASSED'}),
                 1, 3, None, str(cand_dir), now_ms, now_ms),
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

    for rel, content in user_edits.items():
        fp = work_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))
    for rel in readonly_paths:
        os.chmod(work_dir / rel, stat.S_IREAD)

    recs = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()
    rec = next(r for r in recs['recoveries'] if r['runId'] == run_id)
    pub_res = page.request.post(
        url + f'api/sessions/{session_id}/recoveries/{run_id}',
        headers={**auth, 'Content-Type': 'application/json'},
        data=json.dumps({
            'action': 'publish', 'revision': rec['revision'], 'expectedSha': rec['expectedSha'],
            'idempotencyKey': f'pub-{run_id}', 'shown': rec['shown'],
        }),
    )
    assert pub_res.status == 409 and pub_res.json().get('code') == 'WRITEBACK_CONFLICT', pub_res.text()
    return cand_sha


def safe_press_agrees(page, decide, btn):
    decide.get_by_test_id('conflict-confirm-bar').scroll_into_view_if_needed()
    page.mouse.move(10, 10)
    press_agrees(page, btn)
    page.wait_for_timeout(150)
    nm = decide.locator('[data-testid="conflict-not-meant"]')
    if nm.count() > 0:
        print('DIAG_NOT_MEANT:', nm.first.inner_text(), flush=True)
    ns = decide.locator('[data-testid="conflict-not-submitted"]')
    if ns.count() > 0:
        print('DIAG_NOT_SUBMITTED:', ns.first.inner_text(), flush=True)
    bn = decide.locator('[data-testid="conflict-banner"]')
    if bn.count() > 0:
        print('DIAG_BANNER:', bn.first.inner_text(), flush=True)


def reload_and_open(page, url, tmp):
    page.goto(url, wait_until='domcontentloaded')
    connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()
    page.get_by_text('独立验收会话').first.click()
    open_btn = page.get_by_role('button', name='处理冲突的文件', exact=True)
    open_btn.wait_for(state='visible')
    open_btn.click()
    decide = page.get_by_test_id('conflict-decide')
    expect(decide).to_be_visible()
    return decide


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
        cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    page = browser.new_page(viewport={'width': 1280, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(20000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())

    work_dir = Path(tmp) / 'acc-project'
    work_dir.mkdir(parents=True, exist_ok=True)
    db_path = Path(tmp) / '.agenthub' / 'history.db'

    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout), 'fixture not ready'
        token = (Path(tmp) / 'fixture-session').read_text()
        auth = {'Authorization': 'Bearer ' + token}

        (work_dir / 'init.txt').write_bytes(b'init\n')
        assert page.request.post(url + 'api/local-projects/inspect', headers={**auth, 'Content-Type': 'application/json'}, data=json.dumps({'path': str(work_dir)})).ok
        create_res = page.request.post(
            url + 'api/local-projects', headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'path': str(work_dir), 'consent': {'accepted': True, 'textHash': hashlib.sha256(b'acc').hexdigest()}}),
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
            url + 'api/sessions?timeline=1', headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'title': '独立验收会话', 'workspacePath': str(work_dir)}),
        )
        assert sess_res.ok, sess_res.text()
        sess_obj = sess_res.json()['session']
        session_id = (sess_obj.get('session') or sess_obj)['id']

        # =====================================================================
        # PART 1: Q3 (Mixed + mtime_ns + replaced backup + real undo) + Shots + Independent Contrast
        # =====================================================================
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_p1',
            base_files={'A.txt': 'base-A\n', 'B.txt': 'base-B\n', 'C.txt': 'base-C\n', 'D.txt': 'base-D\n', 'RO.txt': 'base-RO\n'},
            member_files={'A.txt': 'member-A\n', 'B.txt': 'member-B\n', 'C.txt': 'member-C\n', 'D.txt': 'member-D\n', 'RO.txt': 'member-RO\n'},
            user_edits={'A.txt': 'user-A\n', 'B.txt': 'user-B\n', 'D.txt': 'user-D-v1\n', 'RO.txt': 'user-RO\n'},
            readonly_paths=('RO.txt',),
        )
        decide = reload_and_open(page, url, tmp)

        # Put A=useMember, B=keepMine, D=viewed then mutated then reloaded (shows "内容变了，请重新决定" + undecided), RO=not-allowed (undecided)
        row_a = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
        row_b = decide.locator('[data-testid="conflict-row"][data-conflict-path="B.txt"]')
        row_d = decide.locator('[data-testid="conflict-row"][data-conflict-path="D.txt"]')
        row_ro = decide.locator('[data-testid="conflict-row"][data-conflict-path="RO.txt"]')

        row_a.get_by_test_id('conflict-view-btn').click()
        expect(row_a.get_by_test_id('conflict-sides')).to_be_visible()
        row_a.get_by_test_id('conflict-use-member-btn').click()

        row_b.get_by_test_id('conflict-keep-mine-btn').click()

        row_d.get_by_test_id('conflict-view-btn').click()
        expect(row_d.get_by_test_id('conflict-sides')).to_be_visible()
        row_d.get_by_test_id('conflict-use-member-btn').click()
        (work_dir / 'D.txt').write_bytes(b'user-D-v2-changed\n')
        row_d.get_by_test_id('conflict-reload-btn').click()
        expect(row_d.get_by_test_id('conflict-row-notice')).to_contain_text('内容变了，请重新决定')
        expect(row_d.get_by_test_id('conflict-row-status')).to_contain_text('还没决定')

        # Capture light / dark / grayscale shots of the mixed-state panel into D:/Agent-Office/logs/agy/accl9cui/shots/
        contrast_report = {}
        for theme in ('light', 'dark'):
            set_theme(page, theme)
            decide.screenshot(path=shots_dir / f'conflict-mixed-{theme}.png')
            cr = decide.evaluate(INDEP_CONTRAST_JS)
            contrast_report[theme] = cr
        set_theme(page, 'light')
        page.evaluate("() => { document.documentElement.style.filter = 'grayscale(100%)'; }")
        still(page, 'body')
        decide.screenshot(path=shots_dir / 'conflict-mixed-gray.png')
        page.evaluate("() => { document.documentElement.style.filter = ''; }")
        still(page, 'body')
        print('PART1_CONTRAST:', json.dumps(contrast_report, ensure_ascii=False), flush=True)

        # Finish deciding D=keepMine, RO=keepMine, record exact bytes & mtime_ns before confirm
        row_d.get_by_test_id('conflict-keep-mine-btn').click()
        row_ro.get_by_test_id('conflict-keep-mine-btn').click()
        b_mtime_before = (work_dir / 'B.txt').stat().st_mtime_ns
        d_mtime_before = (work_dir / 'D.txt').stat().st_mtime_ns
        ro_mtime_before = (work_dir / 'RO.txt').stat().st_mtime_ns

        safe_press_agrees(page, decide, decide.get_by_test_id('conflict-confirm-submit'))
        decide.wait_for(state='detached')

        assert (work_dir / 'A.txt').read_bytes() == b'member-A\n'
        assert (work_dir / 'C.txt').read_bytes() == b'member-C\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-B\n'
        assert (work_dir / 'D.txt').read_bytes() == b'user-D-v2-changed\n'
        assert (work_dir / 'RO.txt').read_bytes() == b'user-RO\n'
        assert (work_dir / 'B.txt').stat().st_mtime_ns == b_mtime_before
        assert (work_dir / 'D.txt').stat().st_mtime_ns == d_mtime_before
        assert (work_dir / 'RO.txt').stat().st_mtime_ns == ro_mtime_before

        # Inspect delivery receipt for `replaced` backup and `undoAvailable`
        snap = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()
        dlv = next(d for d in snap['deliveries'] if d['runId'] == 'run_p1')
        wb = dlv['writeBack']
        replaced_dir = wb.get('replaced')
        replaced_exists = bool(replaced_dir and (Path(replaced_dir) / 'A.txt').exists())
        replaced_bytes = (Path(replaced_dir) / 'A.txt').read_bytes().decode() if replaced_exists else None
        assert replaced_exists and replaced_bytes == 'user-A\n', f'replaced backup missing/wrong: {replaced_dir}'
        assert wb.get('undoAvailable') is True, f'undoAvailable not true: {wb}'

        # Perform real undo and verify disk restored accurately without touching B/D/RO
        undo_res = page.request.post(
            url + f'api/sessions/{session_id}/deliveries/run_p1/undo',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'revision': dlv['revision'], 'writeBackId': wb['id']}),
        )
        assert undo_res.ok, undo_res.text()
        assert (work_dir / 'A.txt').read_bytes() == b'user-A\n'
        assert (work_dir / 'C.txt').read_bytes() == b'base-C\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-B\n' and (work_dir / 'B.txt').stat().st_mtime_ns == b_mtime_before
        assert (work_dir / 'RO.txt').read_bytes() == b'user-RO\n' and (work_dir / 'RO.txt').stat().st_mtime_ns == ro_mtime_before
        print(f'PASS PART1 (Q3): mixed writeback + mtime_ns intact + replaced={replaced_dir} has user-A + real undo restored A/C without touching B/RO', flush=True)

        # =====================================================================
        # PART 2: Q4 (All keepMine with NO other non-conflict files)
        # =====================================================================
        cand_sha_p2 = setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_p2',
            base_files={'K1.txt': 'base-K1\n', 'K2.txt': 'base-K2\n'},
            member_files={'K1.txt': 'member-K1\n', 'K2.txt': 'member-K2\n'},
            user_edits={'K1.txt': 'user-K1\n', 'K2.txt': 'user-K2\n'},
        )
        decide = reload_and_open(page, url, tmp)
        k1_mtime = (work_dir / 'K1.txt').stat().st_mtime_ns
        k2_mtime = (work_dir / 'K2.txt').stat().st_mtime_ns
        decide.get_by_test_id('conflict-keep-all-mine').click()
        p2_summary = decide.get_by_test_id('conflict-confirm-summary').inner_text()
        safe_press_agrees(page, decide, decide.get_by_test_id('conflict-confirm-submit'))
        decide.wait_for(state='detached')

        assert (work_dir / 'K1.txt').read_bytes() == b'user-K1\n' and (work_dir / 'K1.txt').stat().st_mtime_ns == k1_mtime
        assert (work_dir / 'K2.txt').read_bytes() == b'user-K2\n' and (work_dir / 'K2.txt').stat().st_mtime_ns == k2_mtime
        # Verify member work still exists in mirror commit
        member_k1_in_git = git(mirror_path, 'show', f'{cand_sha_p2}:K1.txt')
        assert member_k1_in_git == 'member-K1', f'member work lost: {member_k1_in_git}'
        snap2 = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()
        dlv2 = next(d for d in snap2['deliveries'] if d['runId'] == 'run_p2')
        print(f'PASS PART2 (Q4): all-keepMine (no other files); summary="{p2_summary}"; receipt.state={dlv2["writeBack"]["state"]}; receipt.msg="{dlv2["writeBack"]["message"]}"; undoAvailable={dlv2["writeBack"].get("undoAvailable")}; memberWorkInMirror=OK', flush=True)

        # =====================================================================
        # PART 3: Q1 (Case mismatch a.txt vs A.txt, extra file, missing file against real kernel)
        # =====================================================================
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_p3',
            base_files={'A.txt': 'base-A\n', 'B.txt': 'base-B\n'},
            member_files={'A.txt': 'member-A\n', 'B.txt': 'member-B\n'},
            user_edits={'A.txt': 'user-A\n', 'B.txt': 'user-B\n'},
        )
        recs3 = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()['recoveries']
        rec3 = next(r for r in recs3 if r['runId'] == 'run_p3')
        view_a3 = page.request.post(
            url + f'api/sessions/{session_id}/recoveries/run_p3/conflict-content',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({'path': 'A.txt'}),
        ).json()
        # 3a: Case mismatch a.txt instead of A.txt
        res_case = page.request.post(
            url + f'api/sessions/{session_id}/recoveries/run_p3',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({
                'action': 'overwrite', 'revision': rec3['revision'], 'expectedSha': rec3['expectedSha'],
                'idempotencyKey': 'case-mismatch', 'shown': rec3['shown'],
                'decisions': [
                    {'path': 'a.txt', 'choice': 'useMember', 'seen': view_a3['seen']},
                    {'path': 'B.txt', 'choice': 'keepMine'},
                ],
            }),
        )
        assert res_case.status == 409 and res_case.json().get('code') == 'OVERWRITE_SELECTION_MISMATCH', res_case.text()
        assert (work_dir / 'A.txt').read_bytes() == b'user-A\n'
        # 3b: Extra file D.txt
        res_extra = page.request.post(
            url + f'api/sessions/{session_id}/recoveries/run_p3',
            headers={**auth, 'Content-Type': 'application/json'},
            data=json.dumps({
                'action': 'overwrite', 'revision': rec3['revision'], 'expectedSha': rec3['expectedSha'],
                'idempotencyKey': 'extra-file', 'shown': rec3['shown'],
                'decisions': [
                    {'path': 'A.txt', 'choice': 'keepMine'},
                    {'path': 'B.txt', 'choice': 'keepMine'},
                    {'path': 'D.txt', 'choice': 'keepMine'},
                ],
            }),
        )
        assert res_extra.status == 409 and res_extra.json().get('code') == 'OVERWRITE_SELECTION_MISMATCH', res_extra.text()
        print(f'PASS PART3 (Q1): kernel rejected case-mismatch ({res_case.status} {res_case.json()["code"]}) and extra-file ({res_extra.status} {res_extra.json()["code"]}); disk untouched', flush=True)

        # =====================================================================
        # PART 4: Q5 (Anti-mispress 7 scenarios on real Chrome, counting requests)
        # =====================================================================
        decide = reload_and_open(page, url, tmp)
        ow_count = []
        def count_ow(req):
            if req.method == 'POST' and f'/api/sessions/{session_id}/recoveries/run_p3' in req.url and not req.url.endswith('/conflict-content'):
                ow_count.append(req.url)
        page.on('request', count_ow)

        # 5.1: Immediately after deciding last item (during cooling) -> click confirm -> 0 reqs + cooling cue visible
        decide.get_by_test_id('conflict-keep-all-mine').click()
        submit_btn = decide.get_by_test_id('conflict-confirm-submit')
        cooling_aria = submit_btn.get_attribute('aria-disabled')
        cooling_cls = submit_btn.get_attribute('class') or ''
        # Click immediately within cooling
        box = submit_btn.bounding_box()
        page.mouse.click(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        c_after_cooling_click = len(ow_count)
        assert c_after_cooling_click == 0, f'cooling click sent {c_after_cooling_click}'

        # 5.2: Rapid 6 clicks on confirm button -> 0 reqs
        for _ in range(6):
            page.mouse.click(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        c_after_rapid6 = len(ow_count)
        assert c_after_rapid6 == 0, f'rapid 6 clicks sent {c_after_rapid6}'

        # 5.3: Held Enter 600ms + Held Space 600ms on confirm button -> 0 reqs
        submit_btn.focus()
        page.keyboard.down('Enter')
        page.wait_for_timeout(600)
        page.keyboard.up('Enter')
        page.keyboard.down('Space')
        page.wait_for_timeout(600)
        page.keyboard.up('Space')
        c_after_held_keys = len(ow_count)
        assert c_after_held_keys == 0, f'held Enter/Space sent {c_after_held_keys}'

        # 5.4: Change one choice after cooling -> immediately click confirm -> 0 reqs
        row_a3 = decide.locator('[data-testid="conflict-row"][data-conflict-path="A.txt"]')
        row_a3.get_by_test_id('conflict-view-btn').click()
        expect(row_a3.get_by_test_id('conflict-sides')).to_be_visible()
        page.wait_for_timeout(600)
        row_a3.get_by_test_id('conflict-use-member-btn').click()
        box = submit_btn.bounding_box()
        page.mouse.move(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        page.mouse.click(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        c_after_change_click = len(ow_count)
        assert c_after_change_click == 0, f'click right after choice change sent {c_after_change_click}'

        # 5.5: Tab onto confirm button and press Enter immediately (within cooling) -> 0 reqs
        decide.get_by_test_id('conflict-cancel-btn').focus()
        page.keyboard.press('Tab')
        page.keyboard.press('Enter')
        c_after_tab_immediate = len(ow_count)
        assert c_after_tab_immediate == 0, f'Tab+Enter within cooling sent {c_after_tab_immediate}'

        # 5.6: Click while submitting (intercept slow response 1.2s, click 3 times during flight) -> 1 req total
        in_flight_reqs = [0]
        def slow_handler(route):
            in_flight_reqs[0] += 1
            time.sleep(1.2)
            route.fulfill(status=500, json={'error': '模拟慢响应500', 'code': 'INTERNAL_ERROR'})
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'), slow_handler)
        safe_press_agrees(page, decide, submit_btn)
        for _ in range(3):
            page.mouse.click(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        expect(decide.get_by_test_id('conflict-banner')).to_be_visible()
        assert in_flight_reqs[0] == 1, f'expected 1 req during submit, got {in_flight_reqs[0]}'
        page.unroute(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'))
        print(f'PASS PART4 (Q5): cooling_aria={cooling_aria}, border_dashed={"border-dashed" in cooling_cls}, cooling_click=0, rapid6=0, held_keys=0, after_change=0, tab_immediate=0, during_submit={in_flight_reqs[0]}', flush=True)

        # =====================================================================
        # PART 5: Q6 (Mid-flight 422 / 500 / network abort -> truthful UI, no auto-resend, not stuck)
        # =====================================================================
        # 6a: 422
        c422 = [0]
        def h422(route):
            c422[0] += 1
            route.fulfill(status=422, json={'error': '参数校验未通过(422)'})
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'), h422)
        safe_press_agrees(page, decide, decide.get_by_test_id('conflict-confirm-submit'))
        expect(decide.get_by_test_id('conflict-banner')).to_contain_text('422')
        page.wait_for_timeout(400)
        assert c422[0] == 1, f'422 resent: {c422[0]}'
        page.unroute(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'))

        # 6b: Network abort -> unsure, must NOT say 失败, must NOT auto-resend
        cnet = [0]
        def hnet(route):
            cnet[0] += 1
            route.abort('failed')
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'), hnet)
        safe_press_agrees(page, decide, decide.get_by_test_id('conflict-confirm-submit'))
        banner_net = decide.get_by_test_id('conflict-banner')
        expect(banner_net).to_contain_text('不知道写没写成')
        net_text = banner_net.inner_text()
        assert '失败' not in net_text, f'unsure banner said 失败: {net_text}'
        page.wait_for_timeout(400)
        assert cnet[0] == 1, f'network abort resent: {cnet[0]}'
        page.unroute(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run_p3$'))
        print(f'PASS PART5 (Q6): 422 banner ok (reqs={c422[0]}); network abort banner="{net_text}" (reqs={cnet[0]}, no 失败, not stuck)', flush=True)

        # =====================================================================
        # PART 6: Q7 (Concurrent exit: another window ends the run while ConflictDecide is open)
        # =====================================================================
        end_run_if_present(page, url, auth, session_id, 'run_p3')
        # Live WS refresh immediately closes the stale ConflictDecide panel and updates receipt; disk untouched
        decide.wait_for(state='detached')
        assert (work_dir / 'A.txt').read_bytes() == b'user-A\n'
        assert (work_dir / 'B.txt').read_bytes() == b'user-B\n'
        print('PASS PART6 (Q7): run ended elsewhere while ConflictDecide open -> panel auto-closed via live refresh, disk untouched', flush=True)

        # =====================================================================
        # PART 7: Q9 (Keyboard-only end-to-end + ARIA audit on real kernel)
        # =====================================================================
        setup_conflict_round(
            page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_p7',
            base_files={'KA.txt': 'base-KA\n', 'KB.txt': 'base-KB\n'},
            member_files={'KA.txt': 'member-KA\n', 'KB.txt': 'member-KB\n'},
            user_edits={'KA.txt': 'user-KA\n', 'KB.txt': 'user-KB\n'},
        )
        decide = reload_and_open(page, url, tmp)
        initial_focus_tid = page.evaluate("() => document.activeElement?.getAttribute('data-testid')")
        aria_audit = decide.evaluate("""(el) => ({
          sectionRole: el.getAttribute('role'),
          sectionAriaLabel: el.getAttribute('aria-label'),
          progressAriaLive: el.querySelector('[data-testid="conflict-progress-count"]')?.getAttribute('aria-live'),
          summaryAriaLive: el.querySelector('[data-testid="conflict-confirm-summary"]')?.getAttribute('aria-live'),
          hasAriaExpanded: [...el.querySelectorAll('button')].some(b => b.hasAttribute('aria-expanded')),
          ariaPressedCount: el.querySelectorAll('[aria-pressed]').length,
          duplicateButtonNames: (() => {
            const names = [...el.querySelectorAll('button')].map(b => b.textContent.trim());
            const counts = {};
            for (const n of names) counts[n] = (counts[n] || 0) + 1;
            return Object.entries(counts).filter(([, c]) => c > 1);
          })(),
        })""")

        # Keyboard-only flow: Shift+Tab / Tab to row KA view -> Enter -> Tab to useMember -> Space -> Tab to KB keepMine -> Enter -> Tab to confirm -> wait SEEN -> Enter
        def tab_to(target_locator, max_tabs=30):
            target_handle = target_locator.element_handle()
            for _ in range(max_tabs):
                is_same = page.evaluate("(el) => document.activeElement === el", target_handle)
                if is_same:
                    return True
                page.keyboard.press('Tab')
            # Try Shift+Tab from current
            for _ in range(max_tabs):
                is_same = page.evaluate("(el) => document.activeElement === el", target_handle)
                if is_same:
                    return True
                page.keyboard.press('Shift+Tab')
            return False

        row_ka = decide.locator('[data-testid="conflict-row"][data-conflict-path="KA.txt"]')
        row_kb = decide.locator('[data-testid="conflict-row"][data-conflict-path="KB.txt"]')
        assert tab_to(row_ka.get_by_test_id('conflict-view-btn')), 'could not Tab to KA view btn'
        page.keyboard.press('Enter')
        expect(row_ka.get_by_test_id('conflict-sides')).to_be_visible()
        assert tab_to(row_ka.get_by_test_id('conflict-use-member-btn')), 'could not Tab to KA useMember btn'
        page.keyboard.press('Space')
        expect(row_ka.get_by_test_id('conflict-row-status')).to_contain_text('用成员的')
        assert tab_to(row_kb.get_by_test_id('conflict-keep-mine-btn')), 'could not Tab to KB keepMine btn'
        page.keyboard.press('Enter')
        expect(row_kb.get_by_test_id('conflict-row-status')).to_contain_text('留我的')
        assert tab_to(decide.get_by_test_id('conflict-confirm-submit')), 'could not Tab to confirm submit btn'
        # Wait past SEEN cooldown (650ms) and press Enter
        page.wait_for_timeout(700)
        page.keyboard.press('Enter')
        decide.wait_for(state='detached')
        assert (work_dir / 'KA.txt').read_bytes() == b'member-KA\n'
        assert (work_dir / 'KB.txt').read_bytes() == b'user-KB\n'
        print(f'PASS PART7 (Q9): keyboard-only E2E succeeded; initial_focus={initial_focus_tid}; aria_audit={json.dumps(aria_audit, ensure_ascii=False)}', flush=True)

        # =====================================================================
        # PART 8: Q8 (300 conflict files stress + exact 300-item payload verification)
        # =====================================================================
        conflicts_300 = [{'path': f'dir-{i // 50:02d}/file-{i:03d}.txt', 'text': '你也改了它', 'canUseMember': True} for i in range(300)]
        mock_rec_300 = [{
            'sessionId': session_id, 'workspace': str(work_dir), 'runId': 'run-300',
            'goal': '300 冲突压测', 'phase': 'REVIEWED', 'revision': 5, 'expectedSha': 'b' * 40,
            'reason': '300 个冲突', 'tasks': [], 'actions': ['end', 'publish', 'overwrite'],
            'targetKind': 'localFolder', 'shown': 'shown-300',
            'writeBack': {'id': 'wb-300', 'state': 'conflict', 'at': 1798000000000, 'message': '300 冲突', 'conflicts': conflicts_300, 'canOverwrite': True},
        }]
        captured_300 = []
        page.route(
            re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries$'),
            lambda route: route.fulfill(json={'recoveries': mock_rec_300, 'deliveries': []}),
        )
        def cap_300(route):
            captured_300.append(json.loads(route.request.post_data or '{}'))
            route.fulfill(json={'ok': True, 'duplicate': False})
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run-300$'), cap_300)

        t0 = time.monotonic()
        decide = reload_and_open(page, url, tmp)
        expect(decide.get_by_test_id('conflict-row')).to_have_count(300)
        render_ms = round((time.monotonic() - t0) * 1000)
        list_el = decide.get_by_test_id('conflict-list')
        assert list_el.evaluate('e => e.scrollHeight > e.clientHeight')
        decide.get_by_test_id('conflict-keep-all-mine').click()
        expect(decide.get_by_test_id('conflict-progress-count')).to_contain_text('共 300 个，已决定 300 个')
        safe_press_agrees(page, decide, decide.get_by_test_id('conflict-confirm-submit'))
        decide.wait_for(state='detached')
        assert len(captured_300) == 1
        sent_decs = captured_300[0]['decisions']
        assert len(sent_decs) == 300
        assert [d['path'] for d in sent_decs] == [c['path'] for c in conflicts_300]
        assert all(d['choice'] == 'keepMine' and 'seen' not in d for d in sent_decs)
        print(f'PASS PART8 (Q8): 300 conflict files rendered+opened in {render_ms}ms, exact 300-item payload matched 1-to-1', flush=True)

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
