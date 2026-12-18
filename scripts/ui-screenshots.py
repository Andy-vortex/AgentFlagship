"""Screenshots of the main screen and the 3D office in real Chrome, against the isolated fixture kernel.

Usage: python3 scripts/ui-screenshots.py <out-dir> [scenario]
Theme is set through the app's own setting (localStorage 'ao.theme.mode', the key the Settings
theme buttons write); color_scheme emulation is set to match so system-following code agrees.
Writes main-<theme>.png, office3d-<theme>.png, console-<theme>.log and report.json. Only generated projects.
"""
import json, shutil, socket, subprocess, sys, tempfile, time
from pathlib import Path
from browser_session import connect
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
scenario = sys.argv[2] if len(sys.argv) > 2 else 'ADVICE'
out.mkdir(parents=True, exist_ok=True)
report = {'scenario': scenario, 'viewport': [1440, 900], 'themes': {}}
failed = False

with sync_playwright() as api:
    browser = api.chromium.launch(channel='chrome', headless=True,
                                  args=['--disable-background-networking', '--enable-unsafe-swiftshader'])
    report['browser_version'] = browser.version
    for theme in ('light', 'dark'):
        info = report['themes'][theme] = {}
        log = []
        with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp:
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
            url = f'http://127.0.0.1:{port}/'
            proc = subprocess.Popen([shutil.which('node'), '--import', './packages/kernel/node_modules/tsx/dist/loader.mjs',
                                     'scripts/delivery-fixture.mts', str(port), scenario], cwd=root, stdout=subprocess.PIPE, text=True,
                                    env=dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1'))
            context = browser.new_context(viewport={'width': 1440, 'height': 900}, locale='zh-CN', color_scheme=theme)
            context.add_init_script(f"try{{localStorage.setItem('ao.theme.mode','{theme}')}}catch(e){{}}")
            page = context.new_page()
            page.set_default_timeout(15000)
            t0 = time.monotonic()
            page.on('console', lambda m: log.append(f'[{time.monotonic()-t0:7.2f}s] console.{m.type}: {m.text}'))
            page.on('pageerror', lambda e: log.append(f'[{time.monotonic()-t0:7.2f}s] pageerror: {e}'))
            page.on('requestfailed', lambda r: log.append(f'[{time.monotonic()-t0:7.2f}s] requestfailed: {r.method} {r.url} {r.failure}'))
            # Never let the page reach anything but the local fixture.
            page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
            try:
                assert any(line.startswith('AF_READY') for line in proc.stdout)
                page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
                page.locator('[data-kernel-status=connected]').first.wait_for()
                page.wait_for_timeout(1500)
                info['data_theme'] = page.evaluate('document.documentElement.dataset.theme')
                page.screenshot(path=str(out / f'main-{theme}.png'))
                page.get_by_test_id('view-tab-3d').click()
                page.get_by_test_id('office3d').first.wait_for()
                try:
                    page.get_by_test_id('desk-tag').first.wait_for(timeout=20000)
                    info['desk_tag_visible'] = True
                except Exception:
                    info['desk_tag_visible'] = False
                page.wait_for_timeout(4000)  # let the scene settle
                info['webgl'] = page.evaluate("(()=>{const c=document.createElement('canvas');const g=c.getContext('webgl2')||c.getContext('webgl');"
                                              "if(!g)return null;const d=g.getExtension('WEBGL_debug_renderer_info');"
                                              "return d?g.getParameter(d.UNMASKED_RENDERER_WEBGL):g.getParameter(g.RENDERER);})()")
                info['office3d_canvas_count'] = page.locator('[data-testid=office3d] canvas').count()
                info['office3d_fallback_visible'] = page.get_by_test_id('office3d-fallback').count() > 0
                page.screenshot(path=str(out / f'office3d-{theme}.png'))
                info['ok'] = True
            except Exception as e:
                failed = True
                info['ok'] = False; info['error'] = repr(e)
                page.screenshot(path=str(out / f'failed-{theme}.png'))
            finally:
                (out / f'console-{theme}.log').write_text('\n'.join(log) + '\n')
                context.close()
                if proc.poll() is None:
                    proc.terminate(); proc.wait(timeout=10)
    browser.close()

(out / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2))
print(json.dumps(report, ensure_ascii=False, indent=2))
sys.exit(1 if failed else 0)
