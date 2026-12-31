"""Focused browser check for Q9 (keyboard-only E2E + ARIA audit) and Q8 (300 conflict files).
Usage: python3 scripts/acc_conflict_kb300.py OUT
"""
import hashlib
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from playwright.sync_api import expect, sync_playwright
from browser_session import STOP_ON_STDIN, connect, press_agrees, press_agrees_key, stop_fixture

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)


def git(cwd, *args):
    res = subprocess.run(['git', *args], cwd=cwd, capture_output=True, text=True, check=False)
    assert res.returncode == 0, f'git {args} failed: {res.stderr}'
    return res.stdout.strip()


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
    raise AssertionError('not ready')


def setup_conflict_round(page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, run_id, base_files, member_files, user_edits):
    for rel, content in base_files.items():
        fp = work_dir / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_bytes(content.encode('utf-8'))
    assert page.request.post(url + f'api/local-projects/{project_id}/refresh', headers=auth, data='{}').ok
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
        policy = page.request.put(url + 'api/routing-policy', headers={**auth, 'Content-Type': 'application/json'}, data=json.dumps(policy)).json()['policy']

    goal = f'键盘测试 {run_id}'
    task = {'id': 't1', 'agentId': 'codex', 'title': '改文件', 'executionSpec': '改', 'targetFiles': sorted(member_files.keys())}
    plan_payload = {'planId': plan_id, 'runId': run_id, 'status': 'APPROVED', 'revisionCount': 0, 'originalGoal': goal, 'planMarkdown': goal, 'proposedTasks': [task], 'attachmentIds': [], 'disablePrerequisites': True}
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
            'attempts': [{'taskId': 't1', 'threadId': thread_id, 'agentId': 'codex', 'input': orig_sha, 'before': orig_sha, 'after': cand_sha, 'exitCode': 0, 'exitedAt': now_ms, 'receipt': 'PASSED', 'dependencies': {}, 'path': str(cand_dir), 'branch': branch}],
        }
        with conn:
            conn.execute('''INSERT OR REPLACE INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, progress, execution_spec, target_files_json, attachments_json, latest_line, log_snapshot, receipt_json, attempt, max_attempts, rework_reason, worktree_path, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)''',
                         (thread_id, session_id, 'codex', 'Codex', '改文件', 'DONE', 100.0, '改', json.dumps(sorted(member_files.keys())), '[]', '完成', '', json.dumps({'status': 'PASSED'}), 1, 3, None, str(cand_dir), now_ms, now_ms))
            conn.execute('INSERT OR REPLACE INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
                         (f'msg_{plan_id}', session_id, sup_id, '主控', 'PLAN_PROPOSAL', goal, '[]', json.dumps(plan_payload, ensure_ascii=False), now_ms))
            conn.execute('INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)',
                         (f'orchestration_run:{run_id}', json.dumps(run_doc, ensure_ascii=False), now_ms))
    finally:
        conn.close()
    for rel, content in user_edits.items():
        (work_dir / rel).write_bytes(content.encode('utf-8'))
    recs = page.request.get(url + f'api/sessions/{session_id}/recoveries', headers={**auth, 'X-Delivery-View': '1'}).json()
    rec = next(r for r in recs['recoveries'] if r['runId'] == run_id)
    pub_res = page.request.post(url + f'api/sessions/{session_id}/recoveries/{run_id}', headers={**auth, 'Content-Type': 'application/json'},
                                data=json.dumps({'action': 'publish', 'revision': rec['revision'], 'expectedSha': rec['expectedSha'], 'idempotencyKey': f'pub-{run_id}', 'shown': rec['shown']}))
    assert pub_res.status == 409 and pub_res.json().get('code') == 'WRITEBACK_CONFLICT', pub_res.text()


def reload_and_open(page, url, tmp):
    page.goto(url, wait_until='domcontentloaded')
    connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()
    page.get_by_text('键盘与压测会话').first.click()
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
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN],
                            cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
    page = browser.new_page(viewport={'width': 1280, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(20000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())

    work_dir = Path(tmp) / 'kb-project'
    work_dir.mkdir(parents=True, exist_ok=True)
    db_path = Path(tmp) / '.agenthub' / 'history.db'

    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout), 'fixture not ready'
        token = (Path(tmp) / 'fixture-session').read_text()
        auth = {'Authorization': 'Bearer ' + token}
        (work_dir / 'init.txt').write_bytes(b'init\n')
        assert page.request.post(url + 'api/local-projects/inspect', headers={**auth, 'Content-Type': 'application/json'}, data=json.dumps({'path': str(work_dir)})).ok
        project_id = page.request.post(url + 'api/local-projects', headers={**auth, 'Content-Type': 'application/json'},
                                       data=json.dumps({'path': str(work_dir), 'consent': {'accepted': True, 'textHash': hashlib.sha256(b'kb').hexdigest()}})).json()['project']['id']
        wait_local_ready(page, url, auth, project_id)
        conn = sqlite3.connect(db_path, timeout=20)
        try:
            mirror_path = Path(conn.execute('SELECT mirror_path FROM local_projects WHERE id = ?', (project_id,)).fetchone()[0])
        finally:
            conn.close()
        sess_obj = page.request.post(url + 'api/sessions?timeline=1', headers={**auth, 'Content-Type': 'application/json'},
                                     data=json.dumps({'title': '键盘与压测会话', 'workspacePath': str(work_dir)})).json()['session']
        session_id = (sess_obj.get('session') or sess_obj)['id']

        # PART 7: Q9 (Keyboard-only E2E + ARIA audit)
        setup_conflict_round(page, url, auth, db_path, work_dir, project_id, mirror_path, session_id, 'run_p7',
                             base_files={'KA.txt': 'base-KA\n', 'KB.txt': 'base-KB\n'},
                             member_files={'KA.txt': 'member-KA\n', 'KB.txt': 'member-KB\n'},
                             user_edits={'KA.txt': 'user-KA\n', 'KB.txt': 'user-KB\n'})
        decide = reload_and_open(page, url, tmp)
        initial_focus_tid = page.evaluate("() => document.activeElement?.getAttribute('data-testid')")
        aria_audit = decide.evaluate("""(el) => ({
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

        def move_focus_by_key(target_locator, key_name, max_steps=15):
            h = target_locator.element_handle()
            for _ in range(max_steps):
                if page.evaluate("(el) => document.activeElement === el", h):
                    return True
                page.keyboard.press(key_name)
            return False

        row_ka = decide.locator('[data-testid="conflict-row"][data-conflict-path="KA.txt"]')
        row_kb = decide.locator('[data-testid="conflict-row"][data-conflict-path="KB.txt"]')
        # Initial focus is on conflict-cancel-btn at bottom -> Shift+Tab backwards to row KA view btn
        assert move_focus_by_key(row_ka.get_by_test_id('conflict-view-btn'), 'Shift+Tab'), 'Shift+Tab to KA view failed'
        page.keyboard.press('Enter')
        expect(row_ka.get_by_test_id('conflict-sides')).to_be_visible()
        assert move_focus_by_key(row_ka.get_by_test_id('conflict-use-member-btn'), 'Tab'), 'Tab to KA useMember failed'
        page.keyboard.press('Space')
        expect(row_ka.get_by_test_id('conflict-row-status')).to_contain_text('用成员的')
        assert move_focus_by_key(row_kb.get_by_test_id('conflict-keep-mine-btn'), 'Tab'), 'Tab to KB keepMine failed'
        page.keyboard.press('Enter')
        expect(row_kb.get_by_test_id('conflict-row-status')).to_contain_text('留我的')
        press_agrees_key(page, decide.get_by_test_id('conflict-confirm-submit'), key='Enter')
        decide.wait_for(state='detached')
        assert (work_dir / 'KA.txt').read_bytes() == b'member-KA\n'
        assert (work_dir / 'KB.txt').read_bytes() == b'user-KB\n'
        print(f'PASS PART7 (Q9): keyboard-only E2E succeeded; initial_focus={initial_focus_tid}; aria_audit={json.dumps(aria_audit, ensure_ascii=False)}', flush=True)

        # PART 8: Q8 (300 conflict files)
        conflicts_300 = [{'path': f'dir-{i // 50:02d}/file-{i:03d}.txt', 'text': '你也改了它', 'canUseMember': True} for i in range(300)]
        mock_rec_300 = [{
            'sessionId': session_id, 'workspace': str(work_dir), 'runId': 'run-300',
            'goal': '300 冲突压测', 'phase': 'REVIEWED', 'revision': 5, 'expectedSha': 'b' * 40,
            'reason': '300 个冲突', 'tasks': [], 'actions': ['end', 'publish', 'overwrite'],
            'targetKind': 'localFolder', 'shown': 'shown-300',
            'writeBack': {'id': 'wb-300', 'state': 'conflict', 'at': 1798000000000, 'message': '300 冲突', 'conflicts': conflicts_300, 'canOverwrite': True},
        }]
        captured_300 = []
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries$'),
                   lambda route: route.fulfill(json={'recoveries': mock_rec_300, 'deliveries': []}))
        def cap_300(route):
            captured_300.append(json.loads(route.request.post_data or '{}'))
            route.fulfill(json={'ok': True, 'duplicate': False})
        page.route(re.compile(f'/api/sessions/{re.escape(session_id)}/recoveries/run-300$'), cap_300)

        t0 = time.monotonic()
        decide = reload_and_open(page, url, tmp)
        expect(decide.get_by_test_id('conflict-row')).to_have_count(300)
        render_ms = round((time.monotonic() - t0) * 1000)
        assert decide.get_by_test_id('conflict-list').evaluate('e => e.scrollHeight > e.clientHeight')
        decide.get_by_test_id('conflict-keep-all-mine').click()
        expect(decide.get_by_test_id('conflict-progress-count')).to_contain_text('共 300 个，已决定 300 个')
        decide.get_by_test_id('conflict-confirm-bar').scroll_into_view_if_needed()
        press_agrees(page, decide.get_by_test_id('conflict-confirm-submit'))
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
        if (Path(tmp) / 'kernel.pid').exists():
            stop_fixture(proc, tmp)
        elif proc.poll() is None:
            proc.stdin.close()
            proc.wait(timeout=10)
        browser.close()
