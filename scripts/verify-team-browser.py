"""Local production UI + kernel + generated CLI roster. Approval intercepted, no model invoked."""
import json, os, re, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, press_agrees, stop_fixture
from playwright.sync_api import expect, sync_playwright

root=Path(__file__).resolve().parents[1]
out=Path(sys.argv[1]).resolve()
out.mkdir(parents=True,exist_ok=True)
with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as s:
        s.bind(('127.0.0.1',0)); port=s.getsockname()[1]
    env=dict(HOME=tmp,TMPDIR=tmp,LANG='en_US.UTF-8',PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'): env['AF_KERNEL_BIN']=os.environ['AF_KERNEL_BIN']
    proc=subprocess.Popen([shutil.which('node'),'--experimental-strip-types',
        'scripts/delivery-fixture.mts',str(port),'TEAM',STOP_ON_STDIN],cwd=root,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        url=f'http://127.0.0.1:{port}/'
        browser=api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking'])
        for width in (1280,820):
            page=browser.new_page(viewport={'width':width,'height':920},locale='zh-CN')
            page.set_default_timeout(8000)
            errors=[]; approvals=[]
            page.on('pageerror',lambda e:errors.append(str(e)))
            def intercept(r):
                if not r.request.url.startswith(url): return r.abort()
                if r.request.url.endswith('/plan/approve'):
                    approvals.append(r.request.post_data_json)
                    return r.fulfill(json={'ok':True})
                r.continue_()
            page.route('**/*',intercept)
            page.goto(url,wait_until='domcontentloaded'); connect(page,tmp)
            panel=page.get_by_test_id('team-templates')
            panel.locator('summary').click()
            preview=panel.get_by_test_id('team-preview')
            confirm=page.get_by_role('button',name=re.compile('确认方案，立即派发'))
            for name in ('单人快速修复','双成员评审','多成员并行开发'):
                panel.get_by_role('button',name=name).click()
                expect(panel.locator('summary')).to_contain_text(name)
                expect(preview).to_contain_text('实际检查：test / typecheck / build')
            expect(preview).to_contain_text('gemini')
            expect(preview).to_contain_text('样本不足，不推荐')
            expect(preview).to_contain_text('5/6')
            panel.get_by_label('模板名称').fill('我的协作流程')
            expect(confirm).to_be_disabled()
            panel.get_by_role('button',name='校验并套用').click()
            expect(confirm).to_be_enabled()
            with page.expect_download() as d:
                panel.get_by_role('button',name='导出模板 JSON').click()
            data=json.loads(d.value.path().read_text(encoding='utf-8'))
            assert data['name']=='我的协作流程' and 'stamp' not in data and 'assignments' not in data
            def upload(raw):
                panel.get_by_test_id('team-import').set_input_files({'name':'test.json','mimeType':'application/json','buffer':raw})
            upload(b'{')
            expect(panel.get_by_role('alert')).to_contain_text('不是有效的 JSON')
            expect(confirm).to_be_disabled()
            upload(json.dumps({**data,'command':'not-allowed'}).encode())
            expect(panel.get_by_role('alert')).to_contain_text('模板无效')
            expect(confirm).to_be_disabled()
            upload(json.dumps(data).encode())
            expect(preview).to_contain_text('gemini')
            assert not approvals
            assert page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']==[]
            assert panel.evaluate('(p)=>p.scrollWidth<=p.clientWidth+1')
            panel.screenshot(path=out/f'team-{width}.png')
            with page.expect_response('**/plan/approve'):
                press_agrees(page, confirm)
            assert len(approvals)==1 and approvals[0]['teamChoice']['template']==data
            assert 'dispatchSelection' not in approvals[0] and not errors,errors
            print('PASS',width,'three presets, project evidence, mode edit, JSON, invalid/unknown blocked, intercepted explicit approval')
            page.close()
        browser.close()
    finally:
        stop_fixture(proc, tmp, timeout=15)  # hang guard only
