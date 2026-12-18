"""Screenshots of the main screen and the 3D office in real Chrome, against the isolated fixture kernel.

Usage: python3 scripts/ui-screenshots.py <out-dir> [scenario]
Theme is set through the app's own setting (localStorage 'ao.theme.mode', the key the Settings
theme buttons write); color_scheme emulation is set to match so system-following code agrees.
Writes main-<theme>.png, office3d-<theme>.png, console-<theme>.log and report.json. Only generated projects.
With the workbench docked beside the chat (split view) it also checks the conversation header at several window
widths and with the process pane open: every part inside the header, no two parts overlapping, no button clipping its
own content, the subtitle's segments either shown whole or wrapped out of sight (split-1920 is the ~585px column that
used to show 「last…」). Writes header-<case>-<theme>.png per check and split-<case>-<theme>.png for the narrow ones; any problem
fails the run.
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

# Header parts, left to right: avatar group, title block, each view tab, divider, the process button.
HEADER_GEOMETRY = """(() => {
  const h = document.querySelector('[data-testid=conversation-header]');
  if (!h) return {missing: true};
  const box = el => { const r = el.getBoundingClientRect(); return {left: r.left, right: r.right, width: r.width}; };
  const left = h.firstElementChild;
  const parts = [];
  for (const el of left.children) parts.push([el.tagName === 'SPAN' ? 'avatars' : 'title', el]);
  for (const el of h.querySelectorAll('[role=tab]')) parts.push(['tab:' + (el.getAttribute('aria-label') || '?'), el]);
  const toggle = h.querySelector('[data-testid=topbar-inspector-toggle]');
  if (toggle) parts.push(['process', toggle]);
  const H = box(h), problems = [], rects = parts.map(([name, el]) => [name, box(el), el]);
  for (const [name, r, el] of rects) {
    if (r.left < H.left - 0.5 || r.right > H.right + 0.5) problems.push(name + ' outside the header');
    if (el.tagName === 'BUTTON' && el.scrollWidth > el.clientWidth + 1) problems.push(name + ' clips its content');
    for (const span of el.tagName === 'BUTTON' ? el.querySelectorAll('span') : []) {
      const t = box(span);
      if (span.textContent && (t.left < r.left - 0.5 || t.right > r.right + 0.5)) problems.push(name + ' label clipped');
    }
  }
  // The subtitle shows only its first line: each segment must be either fully on it, uncut, or
  // wrapped out of sight below it; never cut to an ellipsis like 「你和 3 位成员 · last…」.
  const sub = h.querySelector('[data-testid=conversation-subtitle]');
  let subtitle = null;
  if (!sub) problems.push('subtitle missing');
  else {
    const S = sub.getBoundingClientRect(), shown = [], hidden = [];
    for (const el of sub.children) {
      const r = el.getBoundingClientRect();
      if (r.bottom <= S.bottom + 0.5) {
        shown.push(el.textContent);
        if (r.right > S.right + 0.5 || el.scrollWidth > el.clientWidth + 1) problems.push('subtitle cut: ' + el.textContent);
      } else {
        hidden.push(el.textContent);
        if (r.top < S.bottom - 0.5) problems.push('subtitle half shown: ' + el.textContent);
      }
    }
    if (!shown.length) problems.push('subtitle empty');
    subtitle = {shown: shown.join(''), hidden: hidden.join('')};
  }
  for (let i = 0; i < rects.length; i++) for (let j = i + 1; j < rects.length; j++) {
    const [a, ra] = rects[i], [b, rb] = rects[j];
    if (ra.width > 0 && rb.width > 0 && ra.right > rb.left + 0.5 && rb.right > ra.left + 0.5) problems.push(a + ' overlaps ' + b);
  }
  return {layout: h.dataset.layout, width: Math.round(H.width),
          labels: [...h.querySelectorAll('[role=tab] span, [data-testid=topbar-inspector-toggle] span')].map(s => s.textContent).filter(Boolean),
          avatars: left.querySelectorAll(':scope > span').length > 0, subtitle, problems};
})()"""


def check_header(page, name, theme, info, full_page=False):
    """Measures the header, saves its picture (and the whole window when asked); returns True when it is clean."""
    page.wait_for_timeout(600)  # resize observer + layout transitions
    result = page.evaluate(HEADER_GEOMETRY)
    result['viewport'] = page.viewport_size
    info.setdefault('header', {})[name] = result
    header = page.get_by_test_id('conversation-header')
    if header.count():
        header.first.screenshot(path=str(out / f'header-{name}-{theme}.png'))
    if full_page:
        page.screenshot(path=str(out / f'split-{name}-{theme}.png'))
    return not result.get('missing') and not result['problems']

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
                clean = check_header(page, 'main-1440', theme, info)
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
                clean = check_header(page, 'split-1440', theme, info) and clean
                # The same split view at other window widths; the dock keeps its share of the width.
                for width, height in ((1920, 1080), (1500, 900), (1280, 800), (1024, 768)):
                    page.set_viewport_size({'width': width, 'height': height})
                    clean = check_header(page, f'split-{width}', theme, info, full_page=width <= 1280) and clean
                page.set_viewport_size({'width': 1440, 'height': 900})
                page.get_by_test_id('topbar-inspector-toggle').click()
                clean = check_header(page, 'split-inspector-1440', theme, info, full_page=True) and clean
                if not clean:
                    raise AssertionError('conversation header: ' + json.dumps(info['header'], ensure_ascii=False))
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
