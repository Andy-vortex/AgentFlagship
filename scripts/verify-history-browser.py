"""Chrome + Playwright, local test profile. Usage: python3 scripts/verify-history-browser.py OUT [seconds] [--baseline]"""
import json
from pathlib import Path
from browser_session import connect
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from playwright.sync_api import expect, sync_playwright

root = Path.cwd()
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
duration = int(sys.argv[2]) if len(sys.argv) > 2 else 0
baseline = '--baseline' in sys.argv
seed = """
repo.persistPlanMessage({sessionId:session.id, supervisorId:session.supervisorAgentId, supervisorName:'主控',
  plan:{planId:'pending-old', status:'PENDING', revisionCount:0, planMarkdown:'待确认的早期任务', proposedTasks:[]}});
const write = (content:string) => repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',
  senderName:'我',content,attachments:[]});
for(let i=1;i<=5000;i++) write('HISTORY-'+i);
process.stdin.on('data', chunk=>{
  const text=chunk.toString().trim(); write(text); console.log('STORED '+text);
});
console.log('AF_READY');
"""

with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    source = (root/'scripts/delivery-fixture.mts').read_text().replace("from '../packages/", "from '"+str(root)+"/packages/")
    fixture = Path(tmp)/'history.mts'
    fixture.write_text(source.replace("console.log('AF_READY');", seed))
    proc = subprocess.Popen([shutil.which('node'), '--import', './packages/kernel/node_modules/tsx/dist/loader.mjs',
                             str(fixture), str(port), 'EMPTY'], cwd=root, env=env, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, text=True)
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        url = f'http://127.0.0.1:{port}/'
        browser = api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking'])
        samples = []
        errors = []
        for i in range(6):
            if i:
                page.close()
            page = browser.new_page(viewport={'width': 1280, 'height': 860}, locale='zh-CN')
            page.set_default_timeout(15000)
            page.on('pageerror', lambda e: errors.append(str(e)))
            page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
            page.add_init_script('''window.links=[];window.resumes=[];
              window.WebSocket=class extends WebSocket{constructor(...a){super(...a);window.links.splice(0,window.links.length,this);
                this.addEventListener('message',e=>{const frame=JSON.parse(e.data);
                  if(frame.type==='SESSION_RESUMED')window.resumes.push({bytes:new Blob([e.data]).size,
                  bodies:frame.detail.messages.length, ordered:frame.order?.length});});}};
              const watcher=new MutationObserver(()=>{
                if(document.body?.textContent.includes('HISTORY-5000')){
                  window.lastAt=performance.now();watcher.disconnect();
                }
              });watcher.observe(document,{subtree:true,childList:true,characterData:true})''')
            page.goto(url, wait_until='domcontentloaded')
            connect(page, tmp)
            page.wait_for_function('window.lastAt>0')
            ms = page.evaluate('window.lastAt')
            if i:
                samples.append(ms)
            print('MOUNT_MS', i, ms, flush=True)
        cdp = page.context.new_cdp_session(page)
        cdp.send('Performance.enable')
        def metrics():
            cdp.send('HeapProfiler.collectGarbage')
            heap = next(e['value'] for e in cdp.send('Performance.getMetrics')['metrics'] if e['name']=='JSHeapUsedSize')
            rss = int(subprocess.check_output(['ps', '-o', 'rss=', '-p', str(proc.pid)], text=True))
            return dict(elements=page.locator('*').count(), heap=heap, kernelKiB=rss)
        def unique(text, count=1):
            expect(page.get_by_text(text, exact=True)).to_have_count(count)
        unique('HISTORY-5000')
        unique('提出修改意见')
        start = metrics()
        data = dict(samples=samples, median=statistics.median(samples), start=start, checks=[])
        print('INITIAL', data, flush=True)
        (out/'measure.json').write_text(json.dumps(data, indent=2))
        page.screenshot(path=str(out/'latest.png'))
        if baseline:
            unique('HISTORY-1')
        else:
            legacy = page.kernel_get(url+'api/bootstrap')
            compact = page.kernel_get(url+'api/bootstrap?timeline=1')
            full = legacy.json()['activeSession']['messages']
            active = compact.json()['activeSession']
            assert len(full) == 5001 and len(active['messages']) == 101
            assert len(active['history']['ids']) == 100 and active['history']['total'] == len(full)
            data['bootstrapBytes'] = dict(legacy=len(legacy.body()), windowed=len(compact.body()))
            print('BOOTSTRAP_BYTES', data['bootstrapBytes'], flush=True)
            assert len(compact.body()) < len(legacy.body()) // 3
            sid = active['session']['id']
            endpoint = url+'api/sessions/'+sid+'/timeline'
            assert page.kernel_get(endpoint+'?before=x&after=y').status == 400
            assert page.kernel_get(endpoint+'?before=missing').status == 409
            assert start['elements'] < 2000
            unique('HISTORY-4901')
            unique('HISTORY-4900', 0)
            composer = page.get_by_test_id('composer-textarea')
            composer.fill('重连期间保留的草稿')
            page.get_by_test_id('history-pending').click()
            page.get_by_text('提出修改意见', exact=True).click()
            feedback = page.get_by_test_id('plan-feedback-textarea')
            feedback.fill('审批意见暂不提交')
            page.screenshot(path=str(out/'pending.png'))
            def label(index):
                return 'HISTORY-'+str(index) if index <= 5000 else 'REJOIN-'+str(index-5000)
            since = time.monotonic()
            n = 0
            while n < 3 or time.monotonic()-since < duration:
                n += 1
                page.get_by_test_id('history-older').click()
                anchor = label(4800+n)
                unique(anchor)
                page.get_by_test_id('history-older').click()
                unique(label(4700+n))
                page.get_by_test_id('history-newer').click()
                unique(anchor)
                text = 'REJOIN-'+str(n)
                page.evaluate('window.links.at(-1).close()')
                page.wait_for_function('window.links.at(-1).readyState===3')
                print(text, file=proc.stdin, flush=True)
                assert any('STORED '+text in line for line in proc.stdout)
                page.wait_for_function('window.links.at(-1).readyState===1')
                page.get_by_test_id('history-latest').get_by_text('101 条', exact=True).wait_for()
                unique(anchor)
                unique(text, 0)
                unique(label(4900+n-1))
                expect(feedback).to_have_value('审批意见暂不提交')
                if n == 1:
                    page.screenshot(path=str(out/'older.png'))
                page.get_by_test_id('history-latest').click()
                unique(text)
                unique(anchor, 0)
                unique(label(4901+n))
                expect(composer).to_have_value('重连期间保留的草稿')
                expect(feedback).to_have_value('审批意见暂不提交')
                if n <= 3 or n % 10 == 0:
                    sample = dict(cycle=n, elapsed=round(time.monotonic()-since, 2), **metrics())
                    assert sample['elements'] < 2000
                    data['checks'].append(sample)
                    print(sample, flush=True)
            frames = page.evaluate('window.resumes')
            assert len(frames) == n and all(x['bodies'] == 0 and x['ordered'] == 101 for x in frames), frames[-2:]
            data['resumeBytes'] = dict(min=min(x['bytes'] for x in frames), max=max(x['bytes'] for x in frames))
            print('OLD_PAGE_RESUMES', n, 'unchanged bodies: 0', data['resumeBytes'], flush=True)
            stored = page.kernel_get(url+'api/bootstrap').json()['activeSession']['messages']
            names = [m['content'] for m in stored if m['content'].startswith('REJOIN-')]
            assert names == ['REJOIN-'+str(i) for i in range(1, n+1)]
            data.update(cycles=n, elapsed=round(time.monotonic()-since, 2), final=metrics())
            page.screenshot(path=str(out/'after.png'))
            (out/'measure.json').write_text(json.dumps(data, indent=2))
            print('VERIFIED', n, data['elapsed'], data['final'], flush=True)
        assert not errors, errors
        browser.close()
    finally:
        proc.terminate()
        proc.wait(timeout=6)
