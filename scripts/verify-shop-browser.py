"""The second half of the checks of the shop, in real Chrome against the isolated fixture kernel (EMPTY scenario); no model
calls, only local requests. The first half is in verify-world-browser.py, and in one job the two came to 24 of its 30 minutes.

SHOP_PARTS in world_shop_checks.py says which part is where, and the head of that file what each of them checks. Here: where
the rest of a burst of clicks lands, the camera beside the shop, 「去看看」 with the shop spread out, two buttons that send the
camera somewhere one right after the other, and finding things in it.
Usage: python3 scripts/verify-shop-browser.py OUT
"""
import os, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, slowed, stop_fixture
from world_shop_checks import SHOP_PARTS, check_shop_money
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)

with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                             'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN], cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
    browser = slowed(api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking']))
    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        check_shop_money(browser, url, tmp, out, SHOP_PARTS['verify-shop-browser'])
    finally:
        browser.close()
        stop_fixture(proc, tmp)
