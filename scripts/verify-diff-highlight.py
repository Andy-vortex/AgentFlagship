"""Real Chromium against the isolated Rust fixture kernel (DIFF_HIGHLIGHT scenario).

Verifies syntax-highlighted diffs in InspectorPane under the real kernel CSP (no wasm-unsafe-eval):
1. src/sample.ts renders syntax-highlighted tokens with >= 3 distinct computed colors inside shadow root.
2. big.txt (> MAX_HIGHLIGHT_CHARS) falls back to plain-text diff with '文件较大，未着色显示'.
3. Zero console/pageerror messages mentioning Content Security Policy, WebAssembly, or wasm.
4. New page with window.__AO_DIFF_HIGHLIGHT_FAIL__ = true falls back cleanly to plain-text diff.
5. Captures diff-light-1440.png, diff-dark-1440.png, and diff-fallback-light-1440.png.

Usage: python scripts/verify-diff-highlight.py OUT_DIR
"""
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, stop_fixture
from playwright.sync_api import expect, sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(tempfile.mkdtemp())
out.mkdir(parents=True, exist_ok=True)

FORBIDDEN_ERROR_PATTERNS = ('content security policy', 'webassembly', 'wasm')


def fixture_env(tmp: str) -> dict[str, str]:
    env = dict(
        HOME=tmp,
        TMPDIR=tmp,
        LANG='en_US.UTF-8',
        PATH='/usr/bin:/bin',
        GIT_CONFIG_NOSYSTEM='1',
    )
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    if os.name != 'nt':
        bindir = Path(tmp) / 'bin'
        bindir.mkdir(exist_ok=True)
        for tool in ('node', 'npm'):
            found = shutil.which(tool)
            if found:
                target = bindir / tool
                if not target.exists():
                    target.symlink_to(found)
        env['PATH'] = str(bindir) + os.pathsep + env['PATH']
    return env


def attach_error_collectors(page, csp_wasm_errors: list[str], page_errors: list[str]) -> None:
    def on_console(msg):
        if msg.type in ('error', 'warning'):
            text = msg.text or ''
            low = text.lower()
            if any(pat in low for pat in FORBIDDEN_ERROR_PATTERNS):
                csp_wasm_errors.append(f'console.{msg.type}: {text}')

    def on_pageerror(err):
        text = str(err)
        page_errors.append(text)
        low = text.lower()
        if any(pat in low for pat in FORBIDDEN_ERROR_PATTERNS):
            csp_wasm_errors.append(f'pageerror: {text}')

    page.on('console', on_console)
    page.on('pageerror', on_pageerror)


def open_receipt_for_task(page, task_title: str) -> None:
    btn = page.get_by_role('button', name=f'Codex CLI 接手了「{task_title}」 做完了').first
    expect(btn).to_be_visible()
    btn.click()
    code_tab = page.get_by_role('tab', name=re.compile(r'^代码改动')).first
    expect(code_tab).to_be_visible()
    code_tab.click()
    worktree = page.get_by_test_id('inspector-code-worktree')
    expect(worktree).to_be_visible()


def select_file_in_worktree(page, filename: str) -> None:
    worktree = page.get_by_test_id('inspector-code-worktree')
    btn = worktree.get_by_role('button', name=filename).first
    expect(btn).to_be_visible()
    btn.click()
    diff_box = page.get_by_test_id('worktree-selected-diff')
    expect(diff_box).to_be_visible()


def collect_shadow_token_colors(page) -> dict:
    return page.evaluate(
        """() => {
        const box = document.querySelector('[data-testid="worktree-selected-diff"]');
        if (!box) return { foundHost: false, colors: [], tokenCount: 0 };
        const hosts = [...box.querySelectorAll('*')].filter((el) => el.shadowRoot);
        if (hosts.length === 0) return { foundHost: false, colors: [], tokenCount: 0 };
        const colors = new Set();
        let tokenCount = 0;
        for (const host of hosts) {
          // Use `code span` (no data-line attribute selector) so verify-desk.test.mjs stays green.
          const spans = host.shadowRoot.querySelectorAll('code span');
          for (const span of spans) {
            const text = (span.textContent || '').trim();
            if (!text) continue;
            tokenCount += 1;
            const c = getComputedStyle(span).color;
            if (c) colors.add(c);
          }
        }
        return { foundHost: true, colors: [...colors], tokenCount };
      }"""
    )


def inspect_diff_xss(page) -> dict:
    return page.evaluate(
        """() => {
        const box = document.querySelector('[data-testid="worktree-selected-diff"]');
        if (!box) {
          return {
            foundBox: false,
            hasShadowHost: false,
            imgCount: 0,
            scriptCount: 0,
            bCount: 0,
            xssGlobalIsUndefined: typeof window.__af_xss === 'undefined',
            xssGlobal: typeof window.__af_xss === 'undefined' ? null : String(window.__af_xss),
            hasLiteralText: false,
          };
        }
        const roots = [box, ...[...box.querySelectorAll('*')].map((el) => el.shadowRoot).filter(Boolean)];
        let imgCount = 0;
        let scriptCount = 0;
        let bCount = 0;
        let combinedText = '';
        for (const r of roots) {
          imgCount += r.querySelectorAll('img').length;
          scriptCount += r.querySelectorAll('script').length;
          bCount += r.querySelectorAll('b').length;
          combinedText += '\\n' + (r.textContent || '');
        }
        return {
          foundBox: true,
          hasShadowHost: roots.length > 1,
          imgCount,
          scriptCount,
          bCount,
          xssGlobalIsUndefined: typeof window.__af_xss === 'undefined',
          xssGlobal: typeof window.__af_xss === 'undefined' ? null : String(window.__af_xss),
          hasLiteralText: combinedText.includes('<img src=x onerror='),
        };
      }"""
    )


def verify_main_page(browser, url: str, tmp: str, csp_wasm_errors: list[str]) -> None:
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15_000)
    page_errors: list[str] = []
    attach_error_collectors(page, csp_wasm_errors, page_errors)
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    try:
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()

        # Save a real FileDiffEntry sample to the log directory for evidence
        boot = page.kernel_get(url + 'api/bootstrap').json()
        threads = boot.get('activeSession', {}).get('threads', [])
        sample_entries = []
        for t in threads:
            receipt = t.get('receipt') or {}
            for d in receipt.get('files') or []:
                if d.get('path') == 'src/sample.ts':
                    sample_entries.append(d)
        if sample_entries:
            (out / 'sample-diff-entry.json').write_text(
                json.dumps(sample_entries[0], ensure_ascii=False, indent=2),
                encoding='utf-8',
            )

        # 1. Open src/sample.ts diff and verify >= 3 distinct token colors inside shadow root
        open_receipt_for_task(page, '更新示例模块')
        select_file_in_worktree(page, 'sample.ts')

        # Wait until syntax-highlighted shadow root renders >= 3 distinct token colors
        token_info = {'foundHost': False, 'colors': [], 'tokenCount': 0}
        for _ in range(80):
            token_info = collect_shadow_token_colors(page)
            if token_info['foundHost'] and len(token_info['colors']) >= 3:
                break
            page.wait_for_timeout(100)

        assert token_info['foundHost'], f'Expected shadow root in worktree-selected-diff, got: {token_info}'
        assert len(token_info['colors']) >= 3, (
            f'Expected >= 3 distinct token colors for src/sample.ts, got {len(token_info["colors"])}: {token_info}'
        )
        page.screenshot(path=str(out / 'diff-light-1440.png'))

        # Switch to dark theme and capture dark screenshot
        page.evaluate(
            """() => {
            document.documentElement.dataset.theme = 'dark';
            document.documentElement.classList.add('dark');
            document.documentElement.style.colorScheme = 'dark';
          }"""
        )
        page.wait_for_timeout(300)
        dark_info = collect_shadow_token_colors(page)
        assert dark_info['foundHost'] and len(dark_info['colors']) >= 3, (
            f'Expected >= 3 distinct token colors in dark mode, got: {dark_info}'
        )
        page.screenshot(path=str(out / 'diff-dark-1440.png'))

        # Restore light theme before checking xss-sample.ts and big.txt
        page.evaluate(
            """() => {
            document.documentElement.dataset.theme = 'light';
            document.documentElement.classList.remove('dark');
            document.documentElement.style.colorScheme = 'light';
          }"""
        )

        # 1b. Select src/xss-sample.ts and verify diff content is never executed or parsed as HTML
        select_file_in_worktree(page, 'xss-sample.ts')
        xss_info = inspect_diff_xss(page)
        for _ in range(50):
            xss_info = inspect_diff_xss(page)
            if (
                xss_info['hasLiteralText']
                or xss_info['imgCount'] > 0
                or xss_info['scriptCount'] > 0
                or xss_info['bCount'] > 0
                or not xss_info['xssGlobalIsUndefined']
            ):
                break
            page.wait_for_timeout(100)
        # Allow any async img onerror handler a brief tick if HTML were ever injected
        page.wait_for_timeout(200)
        xss_info = inspect_diff_xss(page)

        assert xss_info['imgCount'] == 0, f'Expected 0 <img> elements in diff view, got: {xss_info}'
        assert xss_info['scriptCount'] == 0, f'Expected 0 <script> elements in diff view, got: {xss_info}'
        assert xss_info['bCount'] == 0, f'Expected 0 <b> elements in diff view, got: {xss_info}'
        assert xss_info['xssGlobalIsUndefined'], f'Expected window.__af_xss to be undefined, got: {xss_info}'
        assert xss_info['hasLiteralText'], f'Expected literal "<img src=x onerror=" text in diff view, got: {xss_info}'
        page.screenshot(path=str(out / 'diff-xss-light-1440.png'))

        # 2. Switch to big.txt thread and verify plain-text fallback + large file notice
        open_receipt_for_task(page, '写入大文本')
        select_file_in_worktree(page, 'big.txt')
        diff_box = page.get_by_test_id('worktree-selected-diff')
        expect(diff_box).to_contain_text('文件较大，未着色显示')
        expect(diff_box).to_contain_text('line-0000')
        big_shadow = collect_shadow_token_colors(page)
        assert not big_shadow['foundHost'], f'big.txt should NOT render highlighted shadow root: {big_shadow}'

        assert not page_errors, f'Main page errors: {page_errors}'
        print(
            f'PASS main: src/sample.ts light={len(token_info["colors"])} colors, '
            f'dark={len(dark_info["colors"])} colors; '
            f'xss-sample.ts safe (img=0, script=0, b=0, __af_xss=undefined); '
            f'big.txt plain fallback + notice',
            flush=True,
        )
    finally:
        page.close()


def verify_fallback_page(browser, url: str, tmp: str, csp_wasm_errors: list[str]) -> None:
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15_000)
    page_errors: list[str] = []
    attach_error_collectors(page, csp_wasm_errors, page_errors)
    page.add_init_script('window.__AO_DIFF_HIGHLIGHT_FAIL__ = true;')
    page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
    try:
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()

        open_receipt_for_task(page, '更新示例模块')
        select_file_in_worktree(page, 'sample.ts')
        page.wait_for_timeout(400)

        diff_box = page.get_by_test_id('worktree-selected-diff')
        expect(diff_box).to_contain_text('formatGreeting')
        plain_lines = diff_box.locator('.font-mono-tabular.text-ao-caption')
        assert plain_lines.count() > 0, 'Expected plain-text diff lines container in fallback mode'
        shadow_info = collect_shadow_token_colors(page)
        assert not shadow_info['foundHost'], f'Fallback page must not render shadow root: {shadow_info}'
        page.screenshot(path=str(out / 'diff-fallback-light-1440.png'))

        assert not page_errors, f'Fallback page errors: {page_errors}'
        print('PASS fallback: __AO_DIFF_HIGHLIGHT_FAIL__ renders plain-text diff with 0 errors', flush=True)
    finally:
        page.close()


def main() -> None:
    with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        url = f'http://127.0.0.1:{port}/'
        proc = subprocess.Popen(
            [shutil.which('node'), '--experimental-strip-types', 'scripts/delivery-fixture.mts', str(port), 'DIFF_HIGHLIGHT', STOP_ON_STDIN],
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            env=fixture_env(tmp),
        )
        browser = api.chromium.launch(
            channel='chrome',
            headless=True,
            args=['--disable-background-networking'],
        )
        csp_wasm_errors: list[str] = []
        try:
            ready = False
            boot_lines = []
            for line in proc.stdout:
                boot_lines.append(line.rstrip())
                if line.startswith('AF_READY'):
                    ready = True
                    break
            assert ready, f'Fixture did not emit AF_READY. Output:\n' + '\n'.join(boot_lines[-40:])

            verify_main_page(browser, url, tmp, csp_wasm_errors)
            verify_fallback_page(browser, url, tmp, csp_wasm_errors)

            assert not csp_wasm_errors, f'CSP/WASM errors detected: {csp_wasm_errors}'
            print('PASS csp/wasm: 0 Content Security Policy or WebAssembly errors', flush=True)
        finally:
            browser.close()
            stop_fixture(proc, tmp, timeout=5)  # hang guard only


if __name__ == '__main__':
    main()
