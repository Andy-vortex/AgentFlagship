"""Real Chrome, production renderer and local kernel; no model calls. Only generated projects."""
import os, shutil, socket, subprocess, sys, tempfile
from contextlib import contextmanager
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, slowed, stop_fixture
from held_form_checks import check_held_forms, check_held_shortcuts, check_injection_across_runs, check_live_injection, check_system_text
from held_key_checks import check_held_keys
from world_name_checks import check_names_hold
from playwright.sync_api import expect, sync_playwright

def fixture_env(tmp):
    env=dict(HOME=tmp,TMPDIR=tmp,LANG='en_US.UTF-8',PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'): env['AF_KERNEL_BIN']=os.environ['AF_KERNEL_BIN']
    return env

def open_from_tag(page,tag):
    # A name tag opens the member's card; the card's 「去处理」 button does the navigation.
    tag.click()
    page.get_by_test_id('office3d-card-action').click()

# Member state as one word with an icon (office3d/logic/members.ts memberStatus): the name tag, the keyboard
# list, the card and the roster (名单 view) must all say the same word. Ends back in the 3D view, card closed.
STATES={'REVIEWING':('reviewing','验收中'),'REWORKING':('reworking','返工中'),'DESK_FAILURE':('failed','出错了')}
# Zone the member is in now (name tag data-zone = the layout's zoneOf, office3d/logic/officePlan.ts). The view has
# no room save yet, so the hall is locked and has no meeting table: 验收中 stays at the desk; 出错了 goes to the board.
ZONES={'REVIEWING':'desks','REWORKING':'desks','DESK_FAILURE':'board'}
def check_state(page,tag,member,key,word):
    expect(tag).to_have_attribute('data-status',key)
    expect(tag.locator('.o3d-tag__status')).to_have_text(word)
    expect(tag.locator('.o3d-tag__status svg')).to_have_count(1)
    expect(page.locator(f'[data-testid=office3d-member-key][data-member="{member}"]')).to_contain_text('，'+word)
    tag.click()
    card=page.get_by_test_id('office3d-card')
    expect(card.locator('.o3d-chip')).to_have_text(word)
    expect(card.locator('.o3d-chip')).to_have_attribute('data-status',key)
    card.get_by_role('button',name='关闭名片').click()
    expect(card).to_have_count(0)
    page.get_by_test_id('view-tab-list').click()
    chip=page.get_by_test_id(f'directory-agent-status-{member}')
    expect(chip).to_have_text(word)
    expect(chip).to_have_attribute('data-status',key)
    expect(chip.locator('svg')).to_have_count(1)
    page.get_by_test_id('view-tab-3d').click()
    expect(tag).to_be_visible(timeout=20000)

# Camera keys and the 「?」 help (office3d/logic/shortcuts.ts). 1–5 jump to the zones in ZONE_IDS order, 0 back
# to the whole room. The view says where the camera ended up in data-camera-zone / data-camera-target, so
# nothing here compares pixels. The fixture office has no hall yet: key 3 (meeting) must not move the camera.
ZONES=['desks','board','meeting','lounge','shop']
def check_camera_keys(page):
    view=page.get_by_test_id('office3d')
    zone=lambda: view.get_attribute('data-camera-zone')
    expect(view).to_have_attribute('data-camera-zone','home')
    # Tab reaches the new toolbar buttons right after the existing ones.
    # On the Rust kernel, the `x-kernel: rust-only` /api/world routes (docs/kernel-contract/README.md,
    # world-operations.json) are active, so the 商店 and 换装 buttons sit between 布置 and the zone buttons.
    world_btns=['office3d-shop-btn','office3d-wardrobe-btn']
    page.get_by_test_id('office3d-arrange-btn').focus()
    for name in world_btns+[f'office3d-zone-{z}' for z in ZONES]+['office3d-shortcuts-btn']:
        page.keyboard.press('Tab'); expect(page.get_by_test_id(name)).to_be_focused()
    # The fixture office is level 0: the terrace, lobby and executive buttons only appear once those rooms are bought.
    for z in ('terrace', 'lobby', 'executive'): expect(page.get_by_test_id(f'office3d-zone-{z}')).to_have_count(0)
    targets={}
    for i,z in enumerate(ZONES):
        page.keyboard.press(str(i+1))
        if z=='meeting':
            expect(page.get_by_test_id('office3d-camera-note')).to_contain_text('会议区还没解锁')
            page.wait_for_timeout(1200); assert zone()=='board',zone()
            continue
        expect(view).to_have_attribute('data-camera-zone',z)
        targets[z]=view.get_attribute('data-camera-target')
    assert len(set(targets.values()))==4,targets
    page.keyboard.press('0'); expect(view).to_have_attribute('data-camera-zone','home')
    page.get_by_test_id('office3d-zone-board').click(); expect(view).to_have_attribute('data-camera-zone','board')
    # Typing into a field inside the view types the digits and leaves the camera alone.
    # (A plain text field added for this check only; the view has none of its own yet.)
    probe=view.evaluate_handle("v=>{const i=document.createElement('input');i.type='text';v.appendChild(i);return i}").as_element()
    probe.focus(); page.keyboard.type('104')
    assert probe.input_value()=='104',probe.input_value(); page.wait_for_timeout(1200); assert zone()=='board',zone()
    probe.evaluate('i=>i.remove()')
    # Keys inside a panel of the view belong to the panel.
    page.get_by_test_id('office3d-arrange-btn').click()
    panel=page.get_by_test_id('office3d-arrange'); panel.locator('input[type=checkbox]').first.focus()
    page.keyboard.press('4'); page.keyboard.press('ArrowLeft'); page.wait_for_timeout(1200); assert zone()=='board',zone()
    panel.get_by_role('button',name='关闭布置').click(); expect(panel).to_have_count(0)
    # 「?」: a real dialog; focus goes in, Tab stays in, Esc closes it and focus returns to the button.
    btn=page.get_by_test_id('office3d-shortcuts-btn'); btn.click()
    dialog=page.get_by_role('dialog',name='3D 办公室的快捷键')
    expect(dialog).to_be_visible(); expect(dialog).to_be_focused()
    expect(dialog.locator('[data-shortcut]')).to_have_count(23)
    expect(dialog.locator('[data-shortcut=zone-meeting]')).to_contain_text('还没解锁')
    for key in ['Tab']*3+['Shift+Tab']*3:
        page.keyboard.press(key); assert dialog.evaluate('d=>d.contains(document.activeElement)'),key
    page.keyboard.press('Escape'); expect(dialog).to_have_count(0); expect(btn).to_be_focused()
    expect(view).to_be_visible()
    page.keyboard.press('?'); expect(dialog).to_be_focused()
    dialog.get_by_test_id('office3d-shortcuts-done').click(); expect(dialog).to_have_count(0); expect(btn).to_be_focused()
    assert zone()=='board',zone()

# Idle moves (B5: office3d/logic/idle.ts, hooks/useIdleMotion.ts) on the 20-person stand-in team, own fixture kernel.
# With the test idle clock below, droid (resting on the sofa) sets off about 4 s after the view opens; the
# value is pinned by packages/ui/test/office3d/idle.test.ts, change both together. Motion on: droid's name tag
# moves. Reduced motion: once the models are in, nothing moves and the canvas draws nothing (WebGL draw calls
# counted in the page), although the schedule would have droid walk in that time.
IDLE_CLOCK=1797595349383
IDLE_DRAWS=("(()=>{const c={draws:0};window.__AO_B5_DRAWS__=c;for(const P of [WebGL2RenderingContext.prototype,"
    "WebGLRenderingContext.prototype])for(const k of ['drawElements','drawArrays','drawElementsInstanced','drawArraysInstanced'])"
    "{const f=P[k];if(f)P[k]=function(...a){c.draws++;return f.apply(this,a)}}})();")
def check_idle_motion(browser,root,out):
    import time
    with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as tmp:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
        url=f'http://127.0.0.1:{port}/'
        proc=subprocess.Popen([shutil.which('node'),'--experimental-strip-types',
            'scripts/delivery-fixture.mts',str(port),'EMPTY',STOP_ON_STDIN],cwd=root,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,
            env=fixture_env(tmp))
        try:
            assert any(line.startswith('AF_READY') for line in proc.stdout)
            for reduced in (False,True):
                ctx=browser.new_context(viewport={'width':1440,'height':900},locale='zh-CN',reduced_motion='reduce' if reduced else 'no-preference')
                page=ctx.new_page(); page.set_default_timeout(12000)
                errors=[]; page.on('pageerror',lambda e:errors.append(str(e)))
                page.route('**/*',lambda route:route.continue_() if route.request.url.startswith(url) else route.abort())
                page.add_init_script(f'window.__AO_OFFICE3D_TEAM__=20;window.__AO_OFFICE3D_CLOCK__=720;window.__AO_OFFICE3D_IDLE_CLOCK__={IDLE_CLOCK};'+IDLE_DRAWS)
                name='idle-reduced' if reduced else 'idle-walk'
                try:
                    page.goto(url,wait_until='domcontentloaded'); connect(page,tmp)
                    page.locator('[data-kernel-status=connected]').wait_for()
                    page.get_by_test_id('view-tab-3d').click()
                    expect(page.get_by_test_id('desk-tag')).to_have_count(20,timeout=30000)
                    opened=time.monotonic()
                    tags=lambda: page.evaluate("()=>Object.fromEntries([...document.querySelectorAll('[data-testid=desk-tag]')]"
                        ".map(t=>{const r=t.getBoundingClientRect();return [t.dataset.member,Math.round(r.x)+','+Math.round(r.y)]}))")
                    draws=lambda: page.evaluate('()=>window.__AO_B5_DRAWS__.draws')
                    if not reduced:
                        # Settled first (camera framing, tag layout), then droid moves while most tags stay put.
                        start=tags(); page.wait_for_timeout(1000)
                        while tags()!=start and time.monotonic()-opened<12:
                            start=tags(); page.wait_for_timeout(1000)
                        moved=None
                        while moved is None and time.monotonic()-opened<22:
                            page.wait_for_timeout(500)
                            now=tags(); changed=[k for k in start if now.get(k)!=start[k]]
                            if 'droid' in changed and len(changed)<10: moved=round(time.monotonic()-opened,1)
                        page.screenshot(path=str(out/(name+'.png')))
                        assert moved is not None,'droid never left the sofa'
                        print('PASS idle walk: droid moved',moved,'s after the view opened',flush=True)
                    else:
                        # Wait until the models are in and nothing draws any more, then watch through droid's slot.
                        last=-1
                        while draws()!=last and time.monotonic()-opened<25:
                            last=draws(); page.wait_for_timeout(1500)
                        began=round(time.monotonic()-opened,1); before=tags(); d0=draws()
                        page.wait_for_timeout(8000)
                        after=tags(); d1=draws()
                        page.screenshot(path=str(out/(name+'.png')))
                        assert began<12,('still drawing at',began)
                        assert d1==d0,('reduced motion drew',d1-d0,'calls')
                        assert after==before,[k for k in before if before[k]!=after.get(k)]
                        print('PASS idle reduced motion: nothing moved or drew from',began,'s to',began+8,'s',flush=True)
                    assert not errors,errors
                except Exception:
                    page.screenshot(path=str(out/(name+'-failed.png')))
                    raise
                finally:
                    ctx.close()
        finally:
            stop_fixture(proc,tmp)

@contextmanager
def fixture(scenario):
    # A fixture kernel of its own: its address, and what connects a page to it.
    with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as tmp:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
        proc=subprocess.Popen([shutil.which('node'),'--experimental-strip-types',
            'scripts/delivery-fixture.mts',str(port),scenario,STOP_ON_STDIN],cwd=root,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,
            env=fixture_env(tmp))
        try:
            assert any(line.startswith('AF_READY') for line in proc.stdout)
            yield f'http://127.0.0.1:{port}/',lambda page: connect(page,tmp)
        finally:
            stop_fixture(proc,tmp)

root=Path(__file__).resolve().parents[1]
out=Path(sys.argv[1]).resolve()
out.mkdir(parents=True,exist_ok=True)
with sync_playwright() as api:
    browser=slowed(api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking','--enable-unsafe-swiftshader']))
    # case, the inbox label (deskSignals), and the member whose name tag carries it with the line the new office
    # says over that person (office3d/README.md): 「方案等你确认」 for the supervisor's plan, 「……，等你看看」 for a failed
    # thread, 「……，等你处理」 for a receipt, 「做完了」 (beside the state word 歇着) once the batch is merged and nothing waits.
    for case,label,member,line in [('TARGET_CHANGED','待合入','codex','待合入，等你处理'),('ADVICE','待审批','claude','方案等你确认'),
                       ('DESK_FAILURE','执行异常','gemini','执行异常，等你看看'),('CHECK_PERMISSION','待授权验证','codex','待授权验证，等你处理'),
                       ('MISSING_DEPENDENCY','缺少依赖','codex','缺少依赖，等你处理'),('AWAITING_MERGE','待合入','codex','待合入，等你处理'),
                       ('INCOMPLETE_DIFF','差异不完整','codex','差异不完整，等你处理'),('MERGED','已合入','codex','做完了'),
                       ('REVIEWING',None,'codex','检查重复预约'),('REWORKING',None,'codex','检查重复预约')]:
        with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as tmp:
            with socket.socket() as sock:
                sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
            url=f'http://127.0.0.1:{port}/'
            proc=subprocess.Popen([shutil.which('node'),'--experimental-strip-types',
                'scripts/delivery-fixture.mts',str(port),'AWAITING_MERGE' if case=='TARGET_CHANGED' else case,STOP_ON_STDIN],cwd=root,
                stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,
                env=fixture_env(tmp))
            page=browser.new_page(viewport={'width':1440,'height':960},locale='zh-CN')
            page.set_default_timeout(12000)
            errors=[]; mutations=[]
            page.on('pageerror',lambda e:errors.append(str(e)))
            def local(route):
                req=route.request
                if not req.url.startswith(url): return route.abort()
                if req.method!='GET' and any(x in req.url for x in ['/approve','/confirm','/merge','/retry','/check-delivery']):
                    mutations.append(req.url.split('?')[0]); return route.abort()
                route.continue_()
            page.route('**/*',local)
            try:
                assert any(line.startswith('AF_READY') for line in proc.stdout)
                page.goto(url,wait_until='domcontentloaded'); connect(page,tmp)
                page.locator('[data-kernel-status=connected]').wait_for()
                page.get_by_test_id('view-tab-3d').click()
                inbox=page.get_by_test_id('desk-inbox')
                tags=page.get_by_test_id('desk-tag')
                tag=page.locator(f'[data-testid=desk-tag][data-member="{member}"]')
                expect(tag).to_be_visible(timeout=20000)
                expect(tag.locator('.o3d-tag__line')).to_have_text(line)
                page.wait_for_timeout(500)
                page.screenshot(path=str(out/(case+'.png')))
                if case in ZONES: expect(tag).to_have_attribute('data-zone',ZONES[case])
                if case in STATES: check_state(page,tag,member,*STATES[case])
                if case=='ADVICE':
                    expect(inbox.locator('[data-desk-target=approval]')).to_have_count(1)
                    expect(inbox.locator('[data-desk-target=approval]')).to_contain_text(label)
                    expect(tag).to_have_attribute('data-desk-action','approval')
                    open_from_tag(page,tag)
                    expect(page.locator('[id^="approval-"]:focus')).to_have_count(1)
                elif case=='DESK_FAILURE':
                    expect(inbox.locator('[data-desk-target=thread]')).to_have_count(1)
                    expect(inbox.locator('[data-desk-target=thread]')).to_contain_text(label)
                    expect(tag).to_have_attribute('data-desk-action','thread')
                    open_from_tag(page,tag)
                    expect(page.get_by_test_id('terminal-live-status')).to_be_visible()
                elif case in ('REVIEWING','REWORKING'):
                    # Work in progress: nothing waits for the user, so no inbox and no desk action.
                    expect(inbox).to_have_count(0)
                    expect(page.locator('[data-desk-action]')).to_have_count(0)
                elif case=='MERGED':
                    expect(inbox).to_have_count(0)
                    expect(page.locator('[data-desk-action]')).to_have_count(0)
                    check_camera_keys(page)
                    page.screenshot(path=str(out/'camera-keys.png'))
                    print('PASS camera keys',flush=True)
                else:
                    target=inbox.locator('[data-desk-target=receipt]')
                    expect(target).to_have_count(1)
                    expect(target).to_contain_text(label)
                    expect(tag).to_have_attribute('data-desk-action','receipt')
                    if case=='TARGET_CHANGED':
                        # Advance the actual checkout while the office is already open. No kernel event or page reload.
                        repo=Path(tmp)/'last-seat'
                        def git(*args):
                            return subprocess.check_output(['git',*args],cwd=repo,env=dict(HOME=tmp,PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1'),text=True).strip()
                        base=git('rev-parse','HEAD')
                        (repo/'advance.txt').write_text('human update')
                        git('add','advance.txt'); git('commit','-qm','advance target while looking at the desk')
                        advanced=git('rev-parse','HEAD'); assert advanced!=base
                        print('3D TARGET_CHANGED',base,advanced,flush=True)
                    if case in ('INCOMPLETE_DIFF','AWAITING_MERGE'): target.click()
                    else: open_from_tag(page,tag)
                    expect(page.locator('[data-delivery-run="run_plan_demo"]:focus')).to_have_attribute('data-reason',case)
                    if case=='TARGET_CHANGED':
                        card=page.locator('[data-delivery-run="run_plan_demo"]:focus')
                        expect(card).to_contain_text('目标已变或无法核对')
                        expect(card).not_to_contain_text('验收通过，待合入')
                        expect(card.get_by_text('只核对目标',exact=True)).to_have_count(0)
                        assert git('rev-parse','HEAD')==advanced and (repo/'notes.txt').read_text()=='draft'
                        page.screenshot(path=str(out/'after-target-change.png'))
                    if case=='MISSING_DEPENDENCY':
                        # Navigating to the receipt closes the dock. Reopen before severing the real socket.
                        page.get_by_test_id('view-tab-3d').click()
                        expect(tag).to_be_visible(timeout=20000)
                        stop_fixture(proc,tmp)
                        expect(inbox).to_contain_text('离线快照')
                        expect(inbox.locator('button')).to_have_count(0)
                        expect(tags.first).to_be_disabled()
                assert not errors and not mutations,(errors,mutations)
                print('PASS',case,'no implicit action',flush=True)
            except Exception:
                print(case,'tags',page.get_by_test_id('desk-tag').all_text_contents(),'inbox',page.get_by_test_id('desk-inbox').all_text_contents())
                page.screenshot(path=str(out/(case+'-failed.png')))
                raise
            finally:
                page.close()
                stop_fixture(proc,tmp)
    check_held_keys(browser,fixture,out)
    check_held_forms(browser,fixture,out)
    check_live_injection(browser,fixture,out)
    check_injection_across_runs(browser,fixture,out)
    check_held_shortcuts(browser,fixture,out)
    check_system_text(browser,fixture,out)
    check_idle_motion(browser,root,out)
    check_names_hold(browser,fixture,out)
    browser.close()
