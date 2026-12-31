"""先 pnpm build；使用 Python Playwright 和本机 Chrome 在临时目录验证合成数据。"""
import os, re, sys, shutil, json, subprocess, tempfile, socket, time
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, press_agrees, press_agrees_key, stop_fixture, wait_press_ready
from playwright.sync_api import sync_playwright, expect

root=Path(__file__).resolve().parents[1]
out=Path(sys.argv[1]).resolve() if len(sys.argv)>1 else Path(tempfile.mkdtemp())
out.mkdir(exist_ok=True,parents=True)
cases=['QUALITY','QUALITY_PASS','RELAY','INSIGHTS','ADVICE','EMPTY','MERGED','CHECK_PERMISSION','MISSING_DEPENDENCY','INCOMPLETE_DIFF','AWAITING_MERGE','LOCAL_PLAN']

def verify_bench(page,width):
    page.locator('[data-testid=rail-settings-button]:visible').first.click()
    page.get_by_test_id('settings-tab-bench').click()
    desk=page.get_by_test_id('bench-desk')
    expect(desk).to_contain_text('0 / 15 已记录')
    expect(desk).to_contain_text('未启动')
    def download(name):
        with page.expect_download() as dl:
            desk.get_by_role('button',name=name).click()
        return json.loads(dl.value.path().read_text(encoding='utf-8'))
    def upload(data):
        desk.locator('input[type=file]').set_input_files({'name':'private.json','mimeType':'application/json',
            'buffer':json.dumps(data).encode() if not isinstance(data,bytes) else data})
    def cli(*args):
        return json.loads(subprocess.check_output(['node','scripts/bench/run.mjs',*args],cwd=root))
    assert download('空白模板')==cli('template','pilot')
    legacy=cli('template','pilot')
    legacy['protocolHash']='48dcd211d92357c8cc3d19b05b0dbb1b641202d1825e585293c2ba7683c1816e'
    upload(legacy)
    expect(desk).to_contain_text('Beta 1 · 只读归档')
    assert download('导出脱敏汇总')['next']['hold']
    desk.get_by_text('清空视图').click()
    desk.get_by_role('button',name='正式 · 180 次').click()
    assert download('空白模板')==cli('template','full')
    desk.get_by_text('逐题对照 · 20 题').click()
    expect(desk.get_by_test_id('bench-matrix').locator('tbody tr')).to_have_count(20)
    desk.get_by_text('逐题对照 · 20 题').click()
    desk.get_by_role('button',name='试跑 · 15 次').click()
    desk.get_by_text('为新模板填写三组预算').click()
    expect(desk.get_by_text('导出预算模板')).to_be_disabled()
    for field in desk.get_by_role('spinbutton').all():
        field.fill('40')
    template=download('导出预算模板')
    assert not template['approved'] and template['limits']['fixed']['calls']==40
    desk.get_by_text('为新模板填写三组预算').click()
    page.wait_for_timeout(250)
    page.screenshot(path=str(out/f'bench-blank-{width}.png'))
    # Synthetic input for testing the offline inspector only. Never run an external tool.
    template['approved']=True
    record=template['records'][0]
    record.update(status='completed',firstPass=True,finalPass=True,checks=[0],calls=1,elapsedSeconds=20,
        currency='CNY',cost=0.5,humanMinutes=1,usageSource='DO_NOT_EXPORT',models='DO_NOT_EXPORT',
        environment='demo',baseSha='a'*40,candidateSha='b'*40,targetSha='b'*40,evidence='/DO_NOT_EXPORT',
        reviewer='DO_NOT_EXPORT',lostChanges=False,unneededDispatch=False,duplicateCard=False,criticalMiss=False)
    upload(template)
    expect(desk).to_contain_text('下一条：A1 · 固定组合')
    expect(desk).to_contain_text('1 / 15 已记录')
    record.update(duplicateCard=True,cost=None)
    upload(template)
    expect(desk).to_contain_text('停止试验')
    expect(desk).to_contain_text('金额未知')
    desk.get_by_text('需核对 1 条记录').click()
    expect(desk).to_contain_text('#1 · A1')
    page.screenshot(path=str(out/f'bench-stop-{width}.png'))
    desk.get_by_label('比较题型').select_option('D')
    expect(desk).to_contain_text('0 / 2')
    desk.get_by_text('逐题对照 · 5 题').click()
    expect(desk.get_by_test_id('bench-matrix').locator('tbody tr').first).to_contain_text('通过')
    summary=download('导出脱敏汇总')
    assert 'DO_NOT_EXPORT' not in json.dumps(summary)
    assert summary['decision']=='stop' and summary['next']['hold'] and not summary['autoRouting']
    with tempfile.TemporaryDirectory() as t:
        sheet=Path(t)/'test.json'
        sheet.write_text(json.dumps(template))
        assert cli('summary',str(sheet))==summary
    for data,reason in [(dict(template,protocolHash='bad'),'指纹'),(b'invalid','无法读取 JSON'),(b'a'*2097153,'超过 2 MiB')]:
        upload(data)
        expect(desk.get_by_role('alert')).to_contain_text(reason)
        expect(desk).to_contain_text('1 / 15 已记录')
        expect(desk.get_by_text('导出脱敏汇总')).to_be_disabled()
    desk.get_by_text('清空视图').click()
    expect(desk).to_contain_text('0 / 15 已记录')
    assert desk.evaluate('(el)=>el.scrollWidth<=el.clientWidth+1')
    print('PASS local benchmark: templates, legacy, caps, CLI parity, abort, private data, bad files',width,flush=True)
    page.keyboard.press('Escape')

def verify_insights(page, url, width, empty):
    page.locator('[data-testid=rail-settings-button]:visible').first.click()
    page.get_by_test_id('settings-tab-insights').click()
    panel=page.get_by_test_id('project-insights')
    export=panel.get_by_role('button',name='导出实绩摘要')
    if empty:
        expect(panel).to_contain_text('还没有可统计的交付')
        expect(export).to_be_disabled()
    else:
        expect(panel).to_contain_text('样本不足')
        rows=panel.get_by_test_id('member-profiles').locator('tbody tr')
        expect(rows).to_have_count(3)
        page.screenshot(path=str(out/f'insights-{width}.png'))
        panel.get_by_label('筛选任务角色').select_option('docs')
        expect(rows).to_have_count(2)
        with page.expect_download() as dl:
            export.click()
        text=dl.value.path().read_text(encoding='utf-8')
        assert all(x not in text for x in ['private','DO_NOT_EXPORT','agentId','workspace','taskId','sessionId'])
        report=json.loads(text)
        sid=page.kernel_get(url+'api/bootstrap').json()['activeSession']['session']['id']
        response=page.kernel_get(url+f'api/sessions/{sid}/project-insights')
        assert response.headers['cache-control']=='no-store' and report==response.json()
        assert report['single']['runs']==report['team']['runs']==3
        assert report['single']['retried']==1 and report['team']['merged']==2
        assert len(report['matched'])==1 and report['team']['medianMs']==40000
        assert page.kernel_get(url+'api/sessions/no-session/project-insights').status==404
        page.route('**/project-insights',lambda route:route.fulfill(status=503,body='{}'))
        panel.get_by_role('button',name='刷新').click()
        expect(panel.get_by_role('alert')).to_be_visible()
        expect(export).to_be_disabled()
        page.unroute('**/project-insights')
        panel.get_by_role('button',name='刷新').click()
        expect(rows).to_have_count(3)
    assert panel.evaluate('(el)=>el.scrollWidth<=el.clientWidth+1')
    page.keyboard.press('Escape')
    expect(panel).to_have_count(0)
    print('PASS project insights',width,'empty' if empty else 'match, filter, download, failure and retry',flush=True)

def verify_dispatch(page,url,width):
    page.locator('[data-testid=rail-settings-button]:visible').first.click()
    page.get_by_test_id('settings-tab-insights').click()
    panel=page.get_by_test_id('project-insights')
    expect(panel.get_by_test_id('decision-totals')).to_contain_text('采纳 0')
    lesson=panel.get_by_test_id('project-lesson')
    lesson.locator('summary').click()
    lesson.get_by_role('textbox').fill('预约接口先验证幂等与并发')
    lesson.get_by_role('button',name='保存到当前项目').click()
    expect(lesson).to_contain_text('已保存')
    page.keyboard.press('Escape')
    expect(panel).to_have_count(0)
    card=page.get_by_test_id('dispatch-advice')
    card.locator('summary').click()
    expect(card).to_contain_text('建议 codex')
    expect(card).to_contain_text('一次回传 5/6')
    expect(card).to_contain_text('样本不足')
    expect(card).to_contain_text('预约接口先验证幂等与并发')
    composer=page.get_by_test_id('composer-textarea')
    composer.fill('草稿：只检查，不执行')
    choice=card.get_by_label('任务 api 派工选择')
    choice.select_option('accept')
    expect(page.get_by_text('待确认：api → 锁定 codex')).to_be_visible()
    card.locator('summary').click()
    expect(composer).to_have_value('草稿：只检查，不执行')
    card.locator('summary').click()
    expect(choice).to_have_value('accept')
    expect(page.get_by_text('待确认：api → 锁定 codex')).to_have_count(1)
    print('PASS characterization: draft and dispatch choice survive collapse',width,flush=True)
    composer.fill('')
    card.scroll_into_view_if_needed()
    page.screenshot(path=str(out/f'dispatch-{width}.png'))
    choice.select_option('decline')
    expect(page.get_by_text('待确认：api → 不采纳，默认调度')).to_be_visible()
    choice.select_option('gemini')
    expect(page.get_by_text('待确认：api → 锁定 gemini')).to_be_visible()
    expect(page.get_by_text('待锁定 Gemini CLI',exact=True)).to_be_visible()
    page.get_by_role('button',name='清空选择').click()
    expect(choice).to_have_value('')
    choice.select_option('accept')
    assert not page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']
    # Inspect the request without starting a real CLI in this synthetic UI scenario.
    captured=[]
    def inspect(route):
        captured.append(route.request.post_data_json)
        route.fulfill(status=409,json={'error':'fixture stop'})
    page.route('**/plan/approve',inspect)
    with page.expect_response('**/plan/approve'):
        press_agrees(page, page.get_by_role('button', name=re.compile('确认方案，立即派发')))
    assert len(captured)==1 and 'editedTasks' not in captured[0]
    decision=captured[0]['dispatchSelection']
    assert decision['choices']==[{'taskId':'api','action':'accept','member':'codex'}] and len(decision['stamp'])==64
    assert not page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']
    print('PASS project history, lesson, accept, decline, override, reset, approval payload',width,flush=True)

def verify_quality(page, case, width):
    card=page.get_by_test_id('delivery-card').first
    panel=card.get_by_test_id('quality-matrix')
    panel.locator('summary').first.click()
    passed=case=='QUALITY_PASS'
    expect(panel).to_contain_text('3/3 通过' if passed else '0/3 通过')
    expect(panel).to_contain_text('重复请求不再次扣减名额')
    expect(panel).to_contain_text('文档包含失败示例')
    jump=panel.get_by_role('button',name='定位下游')
    jump.click()
    panel.get_by_role('button',name='取消高亮').click()
    panel.get_by_text('任务交付差异',exact=False).first.click()
    expect(panel.get_by_text('api.txt',exact=True)).to_be_visible()
    panel.screenshot(path=str(out/f'{case}-{width}.png'))
    if not passed:
        expect(panel).to_contain_text('缺 test')
        panel.get_by_role('button',name='只看缺口').click()
        expect(panel).not_to_contain_text('文档包含失败示例')
        expect(panel).to_contain_text('重复请求不再次扣减名额')
        panel.get_by_role('button',name='显示全部').click()
    with page.expect_download() as dl:
        card.get_by_text('导出接班单').click()
    text=dl.value.path().read_text(encoding='utf-8')
    assert all(k not in text for k in ['重复请求','预约接口','交付说明','文档包含','api.txt','SAMPLE_ONLY','合成验收样例','/tmp/'])
    report=json.loads(text)['quality']
    assert len(report['rows'])==3 and report['tasks'][0]['downstream']==[2]
    assert report['state']==('passed' if passed else 'incomplete')
    print('PASS',case,width,'matrix, gaps, graph, file paths, redacted export',flush=True)

LIST,CONFIRM=r'/recoveries$',r'/recoveries/[^/]+$'
LIMIT=6000  # ms, for one step of the page or the kernel

def threads(page, url):
    return page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']

def states(rows):
    return [(t['agentId'],t['title'],t['status']) for t in rows]

def answered(page, url, path, since=0):
    """Returns once the page has the kernel's answer to a request for `path` it made after `since` (its own clock), with
    the time of the answer. The kernel reads the project with Git for it: what the page gets to show it starts here.
    The limit counts from `since`, so a click made after it is inside, as with expect_response."""
    seen=page.evaluate("""([path,since,limit])=>new Promise(done=>{
      const late=setTimeout(()=>done(null),since?Math.max(0,since+limit-performance.now()):limit);
      new PerformanceObserver((list,me)=>{
        const e=list.getEntries().find(e=>e.startTime>=since&&new RegExp(path).test(new URL(e.name).pathname));
        if(e){me.disconnect();clearTimeout(late);done([e.responseStatus,e.responseEnd]);}
      }).observe({type:'resource',buffered:true});
    })""",[path,since,LIMIT])
    assert seen,f'the kernel did not answer the request for {path} within {LIMIT} ms; its threads: {states(threads(page,url))}'
    assert seen[0]==200,(path,seen[0])
    return seen[1]

def watch_threads(page):
    """`page.moves` gets every change of a thread's state the kernel sends to the page: (kernel's ms, member, title, state)."""
    page.moves,last=[],{}
    def look(frame):
        event=json.loads(frame)
        thread=event.get('thread') if isinstance(event,dict) else None
        if isinstance(thread,dict) and 'status' in thread and last.get(thread['id'])!=thread['status']:
            last[thread['id']]=thread['status']
            page.moves.append((thread['updatedAt'],thread['agentId'],thread['title'],thread['status']))
    page.on('websocket',lambda ws:ws.on('framereceived',look))

def verify_relay(page, url, width):
    worker1, worker2 = ('codex', 'gemini')
    card=page.locator('article:visible').filter(has=page.get_by_role('heading',name='断点接力'))
    answered(page,url,LIST)
    expect(card).to_have_count(1)
    expect(card).to_contain_text('已核对 1 项 · 待执行 1 项')
    expect(card).to_contain_text(f'{worker1} 退出码 17')
    expect(card).to_contain_text('剩余 2 到 5 次')
    card.get_by_label('选择改派成员').select_option(worker2)
    expect(card.get_by_role('button',name='继续剩余任务')).to_be_disabled()
    card.scroll_into_view_if_needed()
    card.screenshot(path=str(out/f'relay-{width}.png'))
    card.get_by_role('button',name='改派成员',exact=True).click()
    expect(card).to_contain_text('改派后仍需另行确认续做')
    now=page.evaluate('performance.now()')
    card.get_by_role('button',name='确认改派').click()
    answered(page,url,CONFIRM,now)
    expect(card).to_contain_text(f'接手人 {worker2}')
    assert len(page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads'])==2
    card.get_by_role('button',name='继续剩余任务').click()
    expect(card).to_contain_text('合入需要单独确认')
    card.screenshot(path=str(out/f'confirm-{width}.png'))
    now=page.evaluate('performance.now()')
    pressed=time.time()*1000
    card.get_by_role('button',name='确认继续').click()
    answered(page,url,CONFIRM,now)
    expect(card).to_have_count(0)
    for _ in range(80):
        rows=page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']
        if len(rows)==3 and any(t['agentId']==worker2 and t['status']=='DONE' for t in rows):break
        page.wait_for_timeout(100)
    moves=[f'{(at-pressed)/1000:.1f} s {who} {title}: {state}' for at,who,title,state in page.moves if at>=pressed]
    assert len(rows)==3 and sum(t['status']=='DONE' for t in rows)==2,f'{states(rows)}; {(time.time()*1000-pressed)/1000:.1f} s after 确认继续; changes since then: {moves}'
    assert sum(t['title']=='实现预约接口' for t in rows)==1
    print('PASS relay browser → reassign only → confirm continuation → 1 reused / 1 new',width,flush=True)

def picture_plan(page, name, width):
    """The plan card in both themes, at the approve button."""
    for theme in ('light','dark'):
        page.emulate_media(color_scheme=theme)
        page.wait_for_function('t=>document.documentElement.dataset.theme===t',arg=theme)
        page.get_by_role('button',name=re.compile('确认方案，立即派发')).scroll_into_view_if_needed()
        page.wait_for_timeout(300)
        page.screenshot(path=str(out/f'local-plan-{name}-{theme}-{width}.png'))

def verify_folder_states(page, url, temp, width):
    """What the card says while the kernel is asked, when it cannot tell, for a disk that takes no changes, and after a change."""
    confirm=page.get_by_role('button',name=re.compile('确认方案，立即派发'))
    notice=page.get_by_test_id('local-folder-notice')
    asking=page.get_by_test_id('local-folder-asking')
    unknown=page.get_by_test_id('local-folder-unknown')
    retry=page.get_by_role('button',name='重试',exact=True)
    held=[]
    approvals=[]
    mode={'now':'hold'}
    def inspect(route):
        now=mode['now']
        if now=='hold': held.append(route); return
        if now=='fail': route.fulfill(status=500,json={'error':'fixture failure'}); return
        body=route.fetch().json()
        if now=='git': body.update(kind='git',project=None)
        if now=='no': body['volume'].update(writeBack='no',fileSystem='exFAT')
        route.fulfill(json=body)
    def answer(now):
        mode['now']=now
        while held: inspect(held.pop())
    def refuse(route):
        approvals.append(1)
        route.fulfill(status=409,json={'error':'fixture stop'})
    page.route('**/plan/*/card*',inspect)
    page.route('**/plan/approve',refuse)
    page.reload()
    connect(page,temp)
    expect(asking).to_have_text('正在确认这个项目的类型')
    expect(page.get_by_role('status').filter(has_text='正在确认这个项目的类型')).to_have_count(1)
    expect(confirm).to_be_disabled()
    expect(notice).to_have_count(0)
    confirm.click(force=True)
    picture_plan(page,'asking',width)
    # Enter is down while the button becomes available: it neither takes the focus nor is pressed.
    page.evaluate('document.activeElement.blur()')
    page.keyboard.down('Enter')
    answer('fail')
    expect(unknown).to_be_visible()
    expect(confirm).to_be_enabled()
    for _ in range(3): page.keyboard.down('Enter')
    page.keyboard.up('Enter')
    assert not confirm.evaluate('(b)=>b===document.activeElement'),'the approve button took the focus'
    assert confirm.get_attribute('aria-describedby')==unknown.get_attribute('id')
    expect(notice).to_have_count(0)
    picture_plan(page,'unknown',width)
    # Asked again by the keyboard: the place is kept while it runs, and never handed to the approve button.
    mode['now']='hold'
    retry.focus()
    page.keyboard.press('Enter')
    expect(asking).to_be_visible()
    expect(confirm).to_be_disabled()
    expect(retry).to_be_focused()
    answer('no')
    expect(notice).to_contain_text('（exFAT 格式）不支持安全写回')
    expect(notice).not_to_contain_text('直接写进')
    expect(retry).to_have_count(0)
    expect(confirm).to_be_enabled()
    assert not confirm.evaluate('(b)=>b===document.activeElement'),'the approve button took the focus'
    picture_plan(page,'no',width)
    # The kernel's own event (this call changes nothing) makes a card on screen ask again, also with the button focused.
    project=page.kernel_get(url+'api/local-projects').json()['projects'][0]['id']
    def changed():
        assert page.kernel_post(url+f'api/local-projects/{project}/cancel').ok
    confirm.focus()
    mode['now']='hold'
    changed()
    expect(confirm).to_be_disabled()
    answer('git')
    expect(confirm).to_be_enabled()
    expect(notice).to_have_count(0)
    expect(asking).to_have_count(0)
    page.keyboard.press('Enter')
    assert not confirm.evaluate('(b)=>b===document.activeElement'),'the approve button took the focus back'
    # An answer that is there before the next frame: a browser takes the focus from a disabled button only with that frame.
    page.evaluate('''()=>{ const ask=window.fetch; window.fetch=(url,how)=>{
        if(!/\\/plan\\/[^/]+\\/card/.test(String(url.url||url))) return ask(url,how);
        window.fetch=ask; window.answeredAtOnce=true;
        return Promise.resolve(new Response(JSON.stringify({digest:'fixture',kind:'git',project:null,volume:{writeBack:'unknown',fileSystem:null},cost:{workerConcurrency:3},limits:null}),{headers:{'content-type':'application/json'}}));
    }; }''')
    confirm.focus()
    changed()
    page.wait_for_function('()=>window.answeredAtOnce')
    expect(confirm).to_be_enabled()
    page.keyboard.press('Enter')
    assert not confirm.evaluate('(b)=>b===document.activeElement'),'the approve button kept the focus while it was asked'
    # Not lost on the page either: on the group of the notice and the buttons, from where Tab comes to the approve button.
    group=page.get_by_role('group',name='确认这个方案')
    expect(group).to_be_focused()
    page.screenshot(path=str(out/f'local-plan-asked-again-{width}.png'))
    page.keyboard.press('Tab')
    expect(confirm).to_be_focused()
    # Enter goes down while the button is off and is still down when it is back.
    mode['now']='hold'
    changed()
    expect(confirm).to_be_disabled()
    expect(group).to_be_focused()
    page.keyboard.down('Enter')
    answer('git')
    expect(confirm).to_be_enabled()
    confirm.focus()
    for _ in range(3): page.keyboard.down('Enter')
    page.keyboard.up('Enter')
    # A button that is off while it saves, anywhere else: the focus waits on the nearest place with a name, and Tab goes on from the button.
    page.evaluate('''()=>{ const box=document.createElement('section'); box.id='saving'; box.setAttribute('aria-label','保存示例');
        box.innerHTML='<button>前</button><button>保存</button><button>后</button>'; document.body.prepend(box); }''')
    saving=page.locator('#saving')
    for still_off in (False,True):
        for key,name in (('Tab','后'),('Shift+Tab','前')):
            save=saving.get_by_role('button',name='保存',exact=True)
            save.focus()
            save.evaluate('(b)=>{ b.disabled=true; }')
            expect(saving).to_be_focused()
            if not still_off: save.evaluate('(b)=>{ b.disabled=false; }')
            expect(saving).to_be_focused()
            page.keyboard.press(key)
            expect(saving.get_by_role('button',name=name,exact=True)).to_be_focused()
            save.evaluate('(b)=>{ b.disabled=false; }')
            assert saving.evaluate('(box)=>box.children.length')==3,'something was left behind'
    saving.evaluate('(box)=>box.remove()')
    mode['now']='ok'
    changed()
    expect(notice).to_contain_text('直接写进你的文件夹')
    page.wait_for_timeout(300)
    assert approvals==[],approvals
    page.unroute('**/plan/approve')
    page.unroute('**/plan/*/card*')
    print('PASS local folder plan: asking, unknown, retry, no write-back, changed on screen',width,flush=True)

def verify_outdated_yes(page, url, width):
    """The kernel's own gate: a yes to what the card said before is refused, the card says so and asks for a new one."""
    confirm=page.get_by_role('button',name=re.compile('确认方案，立即派发'))
    told=page.get_by_test_id('plan-asked-again')
    session=page.kernel_get(url+'api/bootstrap').json()['activeSession']
    card=next(m for m in session['messages'] if (m.get('planPayload') or {}).get('status')=='PENDING')
    plan=card['planPayload']['planId']
    facts=url+f"api/sessions/{session['session']['id']}/plan/{plan}/card?messageId={card['id']}"
    before=page.kernel_get(facts).json()
    # The page is kept on the old answer while the rules behind the cost change in the kernel.
    page.route('**/plan/*/card*',lambda route:route.fulfill(json=before))
    with page.expect_response('**/plan/*/card*'):
        assert page.kernel_put(url+'api/routing-policy',{'workerConcurrency':before['cost']['workerConcurrency']%6+1}).ok
    expect(confirm).to_be_enabled()
    page.unroute('**/plan/*/card*')
    with page.expect_response('**/plan/approve') as refused:
        press_agrees_key(page, confirm, 'Enter')
    assert (refused.value.status,refused.value.json()['code'])==(409,'SHOWN_CHANGED'),refused.value.text()
    expect(told).to_contain_text('内容变了，请重新确认')
    expect(told).to_contain_text('派工的费用和并行设置')
    expect(told).to_be_focused()
    expect(confirm).to_be_enabled()
    page.keyboard.press('Enter')
    assert told.evaluate('(n)=>n===document.activeElement'),'the approve button took the focus'
    assert told.bounding_box()['y']+told.bounding_box()['height']<=confirm.bounding_box()['y']
    assert told.evaluate('(n)=>n.scrollWidth<=n.clientWidth')
    picture_plan(page,'asked-again',width)
    # The next yes is for what holds now. It is stopped here: it would start a member.
    now=page.kernel_get(facts).json()['digest']
    approvals=[]
    def stop(route):
        approvals.append(route.request.post_data_json['shown'])
        route.fulfill(status=409,json={'error':'fixture stop'})
    page.route('**/plan/approve',stop)
    with page.expect_response('**/plan/approve'):
        press_agrees(page, confirm)
    assert approvals==[now] and now!=before['digest'],approvals
    expect(told).to_have_count(0)
    # The mouse goes down on one content and comes up on another: that click agrees to nothing, and says so.
    approvals.clear()
    concurrency=page.kernel_get(facts).json()['cost']['workerConcurrency']
    confirm.scroll_into_view_if_needed()
    confirm.hover()
    # Which button the pointer hits in every frame from here on: the same one until the mouse comes up, whatever its size
    # (it gets smaller while it is pressed, index.css).
    box=confirm.bounding_box()
    page.evaluate('''([x,y])=>{ const own=[...document.querySelectorAll('button')].find(b=>b.textContent.includes('确认方案，立即派发'));
        const at=()=>{ const n=document.elementFromPoint(x,y); const b=n&&n.closest('button'); return b===own?'own':(b||n)?.textContent.slice(0,40)??'nothing'; };
        window.hits=[at()]; const look=()=>{ if(!window.hits) return; if(window.hits.at(-1)!==at()) window.hits.push(at()); requestAnimationFrame(look); }; look(); }''',
        [box['x']+box['width']/2,box['y']+box['height']/2])
    held=[]
    page.route('**/plan/*/card*',lambda route:held.append(route))
    page.mouse.down()
    with page.expect_request('**/plan/*/card*'):
        assert page.kernel_put(url+'api/routing-policy',{'workerConcurrency':concurrency%6+1}).ok
    expect(page.get_by_test_id('local-folder-asking')).to_be_visible()
    expect(confirm).to_be_disabled()
    page.unroute('**/plan/*/card*')
    for route in held: route.continue_()
    expect(confirm).to_be_enabled()
    hits=page.evaluate('()=>{ const all=window.hits; window.hits=null; return all; }')
    assert hits==['own'],('something else came under the pointer',hits)
    page.mouse.up()
    expect(told).to_contain_text('这一下没有算数')
    assert approvals==[],approvals
    page.unroute('**/plan/approve')
    assert not page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']
    print('PASS outdated yes: refused by the kernel, told, focused, nothing started',width,flush=True)

def verify_feedback(page, url, width):
    """Feedback that is refused keeps its form; a double click sends it once, and never presses what comes in its place."""
    did=[]
    answer={}
    def hear(route):
        did.append(route.request.url.split('/plan/')[1])
        route.fulfill(**answer)
    for path in ('revise','cancel','approve'): page.route('**/plan/'+path,hear)
    field=page.get_by_test_id('plan-feedback-textarea')
    send=page.get_by_role('button',name='把意见交给它')
    # What a mouse press meets, before anybody can stop it.
    page.evaluate("""window.met=[];window.addEventListener('click',(e)=>window.met.push([e.detail,e.target.closest('button')?.innerText.trim()??'']),true)""")
    page.get_by_role('button',name='提出修改意见').click()
    field.fill('接口测试单独交给一位成员')
    for status in (500,409):
        answer.update(status=status,json={'error':'fixture stop'})
        for gap in (30,60,150,350):
            did.clear()
            send.scroll_into_view_if_needed()
            # Two clicks as one double click; `delay` is how long each half of a click takes, so twice that lies between them.
            send.click(click_count=2,delay=gap/2)
            expect(page.get_by_test_id('plan-feedback-refused')).to_be_visible()
            expect(send).to_be_enabled()
            expect(field).to_have_value('接口测试单独交给一位成员')
            expect(field).to_be_focused()
            assert did==['revise'],(status,gap,did)
    expect(field).to_have_accessible_description('没有提交成功。你写的意见还在这里，可以再交一次。')
    assert page.get_by_test_id('plan-feedback-refused').evaluate('(n)=>n.scrollWidth<=n.clientWidth')
    page.screenshot(path=str(out/f'feedback-refused-{width}.png'))
    # Taken: the form closes. Nothing that comes is where the button was.
    answer.clear(); answer.update(json={'ok':True})
    cancel=page.get_by_role('button',name='取消',exact=True)
    was=send.bounding_box()
    send.click()
    expect(cancel).to_be_enabled()
    now=cancel.bounding_box()
    assert was['x']+was['width']<=now['x'],(was,now)
    # Even right under the pointer, the second click of a burst does not cancel the plan; one of its own does.
    did.clear()
    page.evaluate('window.met.length=0')
    cancel.hover()
    page.mouse.down(click_count=2)
    page.mouse.up(click_count=2)
    assert page.evaluate('window.met')==[[2,'取消']] and did==[],(page.evaluate('window.met'),did)
    with page.expect_response('**/plan/cancel'):
        cancel.click()
    assert did==['cancel'],did
    for path in ('revise','cancel','approve'): page.unroute('**/plan/'+path)
    print('PASS feedback: refused keeps the words, a double click sends once and cancels nothing',width,flush=True)

def verify_local_plan(page, url, width):
    """The plan card of a local folder: what approving does is told above the button; no key pressed elsewhere approves."""
    notice=page.get_by_test_id('local-folder-notice')
    confirm=page.get_by_role('button',name=re.compile('确认方案，立即派发'))
    # Before anything is scrolled: who types the approval into the box below has the whole notice in view.
    # Below the smallest desktop window (960 wide) the card is taller than the chat: there, the first sentence.
    expect(notice if width>=900 else notice.locator('p').first).to_be_in_viewport(ratio=1)
    expect(page.get_by_test_id('composer-textarea')).to_be_in_viewport()
    for part in ['通过验收的改动会直接写进你的文件夹“读书笔记 & 草稿 (2026) NotesWithoutABreak','最近 20 次、30 天内','一个文件都不写，先停下来问你','有不能写回的内容时','还不知道这个文件夹所在的磁盘支不支持安全写回']:
        expect(notice).to_contain_text(part)
    assert confirm.get_attribute('aria-describedby')==notice.get_attribute('id')
    description=' '.join(notice.inner_text().split())
    expect(confirm).to_have_accessible_description(description)
    assert notice.evaluate('(n)=>n.scrollWidth<=n.clientWidth && n.getBoundingClientRect().right<=n.parentElement.getBoundingClientRect().right')
    assert notice.bounding_box()['y']+notice.bounding_box()['height']<=confirm.bounding_box()['y']
    assert not confirm.evaluate('(b)=>b===document.activeElement'),'the approve button has the focus by itself'
    picture_plan(page,'ok',width)
    approvals=[]
    def stop(route):
        approvals.append(route.request.post_data_json)
        route.fulfill(status=409,json={'error':'fixture stop'})
    page.route('**/plan/approve',stop)
    # A key that is still down when the focus arrives: Chrome sends it again as a repeat.
    page.evaluate('document.activeElement.blur()')
    for key in ('Enter','Space'):
        page.keyboard.down(key)
        confirm.focus()
        for _ in range(3): page.keyboard.down(key)
        page.keyboard.up(key)
        page.evaluate('document.activeElement.blur()')
    page.wait_for_timeout(300)
    assert approvals==[],approvals
    # Pressed on the button and held: once, also after the refusal has enabled the button again.
    page.evaluate('document.activeElement.blur()')
    for _ in range(40):
        page.keyboard.press('Tab')
        if confirm.evaluate('el => el === document.activeElement'):
            break
    expect(confirm).to_be_focused()
    wait_press_ready(page, confirm)
    with page.expect_response('**/plan/approve'):
        page.keyboard.down('Enter')
    expect(confirm).to_be_enabled()
    confirm.focus()
    for _ in range(3): page.keyboard.down('Enter')
    page.keyboard.up('Enter')
    page.wait_for_timeout(300)
    assert len(approvals)==1,approvals
    page.unroute('**/plan/approve')
    assert not page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']
    print('PASS local folder plan: notice, description, focus, held keys',width,flush=True)

def verify(browser, case):
    with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as temp:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1',0))
            port=sock.getsockname()[1]
        env=dict(HOME=temp,TMPDIR=temp,LANG='en_US.UTF-8',PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1')
        if os.environ.get('AF_KERNEL_BIN'): env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
        if case in ('QUALITY','QUALITY_PASS') and os.name!='nt':
            bindir=Path(temp)/'bin'
            bindir.mkdir()
            for tool in ['node','npm']:
                (bindir/tool).symlink_to(shutil.which(tool))
            env['PATH']=str(bindir)+os.pathsep+env['PATH']
        proc=subprocess.Popen([shutil.which('node'),'--experimental-strip-types',
            'scripts/delivery-fixture.mts',str(port),case,STOP_ON_STDIN],cwd=root,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
        url=f'http://127.0.0.1:{port}/'
        try:
            assert any(line.startswith('AF_READY') for line in proc.stdout),'fixture did not start'
            for width in ([1280] if case=='RELAY' else [1440,900,390] if case=='LOCAL_PLAN' else [1280,1440]):
                page=browser.new_page(viewport={'width':width,'height':860},locale='zh-CN',color_scheme='light')
                page.set_default_timeout(LIMIT)
                issues=[]
                page.on('pageerror',lambda e:issues.append(str(e)))
                page.route('**/*',lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
                if case=='RELAY':watch_threads(page)
                page.goto(url,wait_until='domcontentloaded')
                connect(page, temp)
                page.locator('[data-kernel-status=connected]').wait_for()
                if case in ['QUALITY','QUALITY_PASS']:
                    verify_quality(page,case,width)
                    assert not issues,issues
                    page.close()
                    continue
                if case=='RELAY':
                    verify_relay(page,url,width)
                    assert not issues,issues
                    page.close()
                    continue
                if case=='LOCAL_PLAN':
                    verify_local_plan(page,url,width)
                    verify_folder_states(page,url,temp,width)
                    verify_outdated_yes(page,url,width)
                    verify_feedback(page,url,width)
                    assert not issues,issues
                    page.close()
                    continue
                if case in ('INSIGHTS','EMPTY'):
                    verify_insights(page,url,width,case=='EMPTY')
                    assert not issues,issues
                    if case=='INSIGHTS':
                        page.close()
                        continue
                if case=='EMPTY':
                    verify_bench(page,width)
                if case=='ADVICE':
                    preview=page.get_by_test_id('route-preview')
                    expect(preview).to_contain_text('可双成员并行')
                    preview.locator('summary').first.click()
                    expect(preview).to_contain_text('Codex')
                    preview.get_by_role('spinbutton').fill('1')
                    expect(preview).to_contain_text('需人工决定')
                    expect(preview).to_contain_text('至少需要 2 次')
                    confirm=page.get_by_role('button',name=re.compile('确认方案，立即派发'))
                    expect(confirm).to_be_disabled()
                    page.screenshot(path=str(out/f'budget-{width}.png'))
                    preview.get_by_role('spinbutton').fill('2')
                    expect(preview).to_contain_text('可双成员并行')
                    expect(confirm).to_be_enabled()
                    # Not a local folder project: nothing about writing into a folder.
                    expect(page.get_by_test_id('local-folder-notice')).to_have_count(0)
                    assert confirm.get_attribute('aria-describedby') is None
                    assert page.kernel_get(url+'api/bootstrap').json()['activeSession']['threads']==[]
                    verify_dispatch(page,url,width)
                else:
                    # The fixture installs Claude Code, Codex CLI and Gemini CLI wherever there are threads; EMPTY has none.
                    expect(page.get_by_test_id('footer-agents-popover-trigger')).to_have_attribute('data-ready','0' if case=='EMPTY' else '3')
                team=page.get_by_test_id('footer-agents-popover-trigger')
                assert int(team.get_attribute('data-busy'))<=int(team.get_attribute('data-ready'))
                if case not in ('EMPTY','ADVICE'):
                    card=page.locator('[data-reason="'+case+'"]').first
                    card.wait_for()
                    expect(card).to_contain_text('已回传')
                    summary=card.locator('summary').filter(has_text='提交与检查')
                    summary.focus()
                    page.keyboard.press('Enter')
                    expect(summary.locator('..')).to_have_attribute('open','')
                    expect(card).to_contain_text('基线')
                    for btn in card.get_by_role('button').all():
                        assert btn.evaluate('(el)=>el.scrollWidth<=el.clientWidth && el.getBoundingClientRect().right<=window.innerWidth')
                    with page.expect_download() as dl:
                        card.get_by_text('导出接班单').click()
                    text=dl.value.path().read_text(encoding='utf-8')
                    assert all(s not in text for s in ['DO_NOT_EXPORT','demo-cli-v1','demo-api-v1','最后一个名额','src/booking.ts','并发预约仅一次成功',temp])
                    assert json.loads(text)['reason']==case
                    summary.click()
                    ledger=card.get_by_test_id('run-cost')
                    ledger.locator('summary').click()
                    expect(ledger).to_contain_text('复核')
                    expect(ledger).to_contain_text('金额未知')
                    expect(ledger).to_contain_text('USD 0.0022')
                    usage=json.loads(text)['usage']
                    assert len(usage['rows'])==2 and usage['input']==3500 and usage['unpriced']==1
                    if case=='MISSING_DEPENDENCY':
                        page.screenshot(path=str(out/f'ledger-{width}.png'))
                    ledger.locator('summary').click()
                    if case=='INCOMPLETE_DIFF':
                        card.get_by_text('差异范围',exact=False).first.click()
                        expect(card).to_contain_text('旁路摘要 0/3')
                        card.get_by_text('定位影响',exact=False).first.click()
                        page.get_by_test_id('view-tab-2d').click()
                        expect(page.locator('[data-testid^="agent-task-node-"][data-impacted]')).to_have_count(2)
                        page.wait_for_timeout(650)
                        page.screenshot(path=str(out/f'impact-2d-{width}.png'))
                        page.get_by_test_id('view-tab-3d').click()
                        tags=page.locator('button[data-impacted]')
                        expect(tags).to_have_count(2)
                        expect(tags.first).to_be_visible(timeout=12000)
                        page.wait_for_timeout(900)
                        boxes=[tag.bounding_box() for tag in tags.all()]
                        assert abs(boxes[0]['y']-boxes[1]['y'])>=24 or abs(boxes[0]['x']-boxes[1]['x'])>=180
                        page.screenshot(path=str(out/f'impact-3d-{width}.png'))
                        page.get_by_test_id('view-tab-2d').click()
                        card.get_by_text('取消高亮',exact=False).first.click()
                        expect(page.locator('[data-impacted]')).to_have_count(0)
                        draft=page.get_by_test_id('composer-textarea')
                        draft.fill('保留草稿')
                        card.get_by_text('带回原指令 · 不发送').click()
                        expect(draft).to_have_value('保留草稿 避免最后一个名额被重复预约')
                    if case=='AWAITING_MERGE':
                        page.screenshot(path=str(out/f'receipt-{width}.png'))
                        card.get_by_text('只核对目标').click()
                        expect(card.get_by_role('alert')).to_contain_text('草稿')
                        assert (Path(temp)/'last-seat/notes.txt').read_text(encoding='utf-8')=='draft'
                        page.get_by_text('这一轮待你处理 · 1 ↗',exact=True).first.click()
                        page.get_by_text('等你处理 · 1',exact=True).first.wait_for()
                        page.get_by_label('关闭历史抽屉').wait_for()
                        page.locator('aside').filter(has_text='等你处理 · 1').get_by_text('验收通过，待合入',exact=True).click()
                        page.get_by_label('关闭历史抽屉').wait_for(state='detached')
                        page.get_by_test_id('view-tab-2d').click()
                        expect(page.get_by_test_id('flow-run-summary')).to_contain_text('验收通过，待合入')
                        page.locator('summary').filter(has_text='交付回执').first.click()
                        expect(page.locator('[data-reason="AWAITING_MERGE"]:visible')).to_have_count(2)
                        page.locator('summary').filter(has_text='交付回执').first.click()
                assert not issues,issues
                page.wait_for_timeout(650)  # 等待布局过渡和拓扑 fitView，断言不依赖定时
                page.screenshot(path=str(out/f'{case}-{width}.png'))
                print('PASS',case,width,flush=True)
                if case=='AWAITING_MERGE' and width==1440:
                    workspace=Path(temp)/'last-seat'
                    (workspace/'notes.txt').rename(Path(temp)/'my-draft')
                    subprocess.run(['git','merge','--ff-only','agentoffice/run-demo'],cwd=workspace,env=env,check=True)
                    page.reload()
                    connect(page, temp)
                    page.get_by_text('只核对目标',exact=True).first.click()
                    page.locator('[data-reason="MERGED"]').first.wait_for()
                    payload=page.kernel_get(url+'api/bootstrap').json()
                    cards=[m for m in payload['activeSession']['messages'] if (m.get('planPayload') or {}).get('previousPlanId')=='plan_demo']
                    assert len(cards)==1 and cards[0]['planPayload']['status']=='PENDING'
                    print('PASS browser POST → exact manual merge → single pending card')
                page.close()
        except Exception:
            if 'page' in locals():
                print(page.locator('body').inner_text()[-550:],issues,flush=True)
                page.screenshot(path=str(out/'failed.png'))
            raise
        finally:
            stop_fixture(proc, temp, timeout=5)  # hang guard only

with sync_playwright() as api:
    browser=api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking'])
    try:
        for case in (['QUALITY','QUALITY_PASS'] if '--quality-only' in sys.argv else ['RELAY'] if '--relay-only' in sys.argv else ['ADVICE'] if '--advice-only' in sys.argv else ['LOCAL_PLAN'] if '--local-plan-only' in sys.argv else ['INSIGHTS','EMPTY'] if '--bench-only' in sys.argv else cases): verify(browser,case)
    finally:
        browser.close()
