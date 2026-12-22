"""Production UI, actual isolated kernel and MCP SDK. No model or external plugin process."""
import os, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, stop_fixture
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
        'scripts/delivery-fixture.mts',str(port),'PLUGINS',STOP_ON_STDIN],cwd=root,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        def invoke(expected):
            proc.stdin.write('call\n');proc.stdin.flush()
            line=next(l for l in proc.stdout if l.startswith('PLUGIN_'))
            assert line.strip()==expected,line
        url=f'http://127.0.0.1:{port}/'
        browser=api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking'])
        page=browser.new_page(viewport={'width':1280,'height':860},locale='zh-CN')
        page.set_default_timeout(8500)
        errors=[]
        page.on('pageerror',lambda e:errors.append(str(e)))
        page.route('**/*',lambda r:r.continue_() if r.request.url.startswith(url) else r.abort())
        page.goto(url,wait_until='domcontentloaded');connect(page,tmp)
        page.locator('[data-testid=rail-settings-button]:visible').first.click()
        page.get_by_test_id('settings-tab-skills').click()
        panel=page.get_by_test_id('plugin-panel')
        expect(panel.get_by_test_id('plugin-item')).to_have_count(11)
        panel.get_by_label('搜索插件').fill('search_conversation_history')
        row=panel.get_by_test_id('plugin-item')
        expect(row).to_have_count(1)
        row.get_by_role('button',name='启用').click()
        expect(row).to_contain_text('确认新增权限')
        row.get_by_role('button',name='取消').click();invoke('PLUGIN_DENIED')
        row.get_by_role('button',name='启用').click()
        row.get_by_role('button',name='确认授权').click()
        expect(row.get_by_role('button',name='禁用')).to_be_enabled();invoke('PLUGIN_OK')
        row.get_by_role('button',name='禁用').click()
        expect(row.get_by_role('button',name='启用')).to_be_enabled();invoke('PLUGIN_DENIED')
        panel.get_by_role('button',name='刷新清单').click()
        expect(row).to_contain_text('调用 1 · 失败 0 · 拒绝 2')
        panel.get_by_role('button',name='调用回执').click()
        expect(panel).to_contain_text('成功');expect(panel).to_contain_text('拒绝')
        expect(panel).not_to_contain_text('private-search-needle')
        panel.screenshot(path=out/'receipts.png')
        panel.get_by_role('button',name='Skill 授权').click()
        skill=panel.get_by_test_id('plugin-item').first
        skill.get_by_role('button',name='启用').click()
        skill.get_by_role('button',name='确认授权').click()
        expect(skill.get_by_role('button',name='禁用')).to_be_enabled()
        page.set_viewport_size({'width':820,'height':840})
        expect(skill).to_be_visible()
        assert panel.evaluate('(d)=>d.scrollWidth<=d.clientWidth+1')
        page.screenshot(path=out/'skills.png')
        skill.get_by_role('button',name='禁用').click()
        expect(skill.get_by_role('button',name='启用')).to_be_enabled()
        assert not errors,errors
        print('PASS Chrome: 11 MCP tools, cancel/enable/revoke on live SDK connection, history counts, redacted receipts, Skill grant/revoke 1280/820')
        browser.close()
    finally:
        stop_fixture(proc, tmp, timeout=15)  # hang guard only
