"""Run after pnpm build. Local Chrome + Python Playwright; no model calls, temporary in-memory records only."""
from pathlib import Path
from browser_session import connect
import os,tempfile,shutil,subprocess,socket,json,sys,statistics
from playwright.sync_api import sync_playwright,expect
root=Path(__file__).resolve().parents[1]
out=Path(sys.argv[1]).resolve(); out.mkdir(parents=True,exist_ok=True)
with tempfile.TemporaryDirectory(prefix='af-browser-',dir='/tmp') as temp, sync_playwright() as api:
 with socket.socket() as sock:
  sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
 env=dict(HOME=temp,TMPDIR=temp,LANG='en_US.UTF-8',PATH='/usr/bin:/bin',GIT_CONFIG_NOSYSTEM='1')
 source=(root/'scripts/delivery-fixture.mts').read_text().replace("from '../packages/","from '"+str(root)+"/packages/")
 source+="""
process.stdin.on('data', chunk=>{
 const content=chunk.toString().trim();
 repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',senderName:'我',content,attachments:[]});
 console.log('STORED '+content);
});
"""
 fixture=Path(temp)/'check.mts';fixture.write_text(source)
 proc=subprocess.Popen([shutil.which('node'),'--import','./packages/kernel/node_modules/tsx/dist/loader.mjs',str(fixture),str(port),'EMPTY'],cwd=root,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
 try:
  assert any(line.startswith('AF_READY') for line in proc.stdout)
  url=f'http://127.0.0.1:{port}/'
  b=api.chromium.launch(channel='chrome',headless=True,args=['--disable-background-networking'])
  samples=[]
  for i in range(8):
   if i:page.close()
   page=b.new_page(viewport={'width':1280,'height':860},locale='zh-CN');page.set_default_timeout(6000)
   page.route('**/*',lambda r:r.continue_() if r.request.url.startswith(url) else r.abort())
   page.add_init_script('''window.links=[];window.WebSocket=class extends WebSocket{constructor(...a){super(...a);window.links.push(this)}};
   new MutationObserver(()=>{if(!window.readyAt && document.querySelector('[data-kernel-status=connected]'))window.readyAt=performance.now()}).observe(document,{subtree:true,childList:true,attributes:true,attributeFilter:['data-kernel-status']})''')
   page.goto(url,wait_until='domcontentloaded')
   connect(page, temp);page.wait_for_function('window.readyAt>0')
   js=page.evaluate('''performance.getEntriesByType('resource').filter(r=>r.name.endsWith('.js')).map(r=>[r.name.split('/').pop(),r.decodedBodySize])''')
   ms=page.evaluate('window.readyAt'); print(i,ms,js,flush=True)
   if i:samples.append(ms)
  print('READY_MS_MEDIAN',statistics.median(samples),'JS_BYTES',sum(item[1] for item in js),flush=True)
  (out/'measure.json').write_text(json.dumps(dict(ms=samples,median=statistics.median(samples),js=js)))
  page.get_by_test_id('composer-textarea').fill('草稿不能被重连清空')
  for n in range(1,4):
   text='RC-OFFLINE-'+str(n)
   page.evaluate('window.links.at(-1).close()');page.wait_for_function('window.links.at(-1).readyState===3')
   print(text,file=proc.stdin,flush=True);assert any('STORED '+text in line for line in proc.stdout)
   page.wait_for_function('window.links.at(-1).readyState===1'); page.wait_for_timeout(500)
   seen=page.get_by_text(text,exact=True).count()
   detail=page.kernel_get(url+'api/bootstrap').json()['activeSession']
   stored=sum(m['content']==text for m in detail['messages']);assert stored==1
   expect(page.get_by_test_id('composer-textarea')).to_have_value('草稿不能被重连清空')
   print('RECONNECT',n,'stored',stored,'shown',seen,'draft preserved',flush=True)
   page.screenshot(path=str(out/f'reconnect-{n}.png'))
   for number in range(1,n+1): expect(page.get_by_text('RC-OFFLINE-'+str(number),exact=True)).to_have_count(1)
   assert seen==1
  # Only the entry script should be needed in a new chat. Confirm optional modules on first use.
  assert len(js)==1 and 0<js[0][1]<1700000,js
  assert not page.locator('link[href*="fonts.googleapis.com"]').count()
  page.get_by_test_id('topbar-inspector-toggle').click()
  page.get_by_label('折叠监视停靠栏').first.wait_for()
  page.keyboard.press('Escape')
  page.get_by_test_id('docked-telemetry-inspector').wait_for(state='detached')
  page.get_by_test_id('view-tab-list').click()
  page.get_by_test_id('office-directory-view').first.wait_for()
  page.get_by_test_id('view-tab-split').click()
  page.get_by_test_id('split-stage-container').wait_for()
  page.wait_for_function("performance.getEntriesByType('resource').some(e=>e.name.includes('Office3DView-'))")
  page.wait_for_function("performance.getEntriesByType('resource').some(e=>e.name.includes('Flow2DView-'))")
  page.keyboard.press('Escape')
  page.get_by_test_id('split-stage-container').wait_for(state='detached')
  page.locator('[data-testid=rail-settings-button]:visible').first.click()
  page.get_by_test_id('settings-tab-insights').wait_for()
  page.keyboard.press('Escape')
  page.get_by_test_id('settings-tab-insights').wait_for(state='detached')
  expect(page.get_by_test_id('composer-textarea')).to_have_value('草稿不能被重连清空')
  print('PASS deferred inspector, directory, split stage, settings; composer preserved',flush=True)
  # A repeated subscription must not trigger another full snapshot.
  sid=detail['session']['id']
  count=page.evaluate("""async sid=>{
    const socket=window.links.at(-1);let count=0;
    socket.addEventListener('message',e=>{if(JSON.parse(e.data).type==='SESSION_RESUMED') count++});
    for(let i=0;i<4;i++)socket.send(JSON.stringify({type:'SUBSCRIBE_SESSION',sessionId:sid,resume:i>1}));
    await new Promise(r=>setTimeout(r,350)); return count;
  }""",sid)
  assert count==0,count
  print('PASS repeated subscription does not resend full timeline',flush=True)
  b.close()
 finally:
  proc.terminate();proc.wait(timeout=6)
