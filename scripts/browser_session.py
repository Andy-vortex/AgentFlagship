"""Pair only with the isolated in-memory browser fixture, never an installed app."""
import os
import re
import subprocess
import time
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import expect

# Pass to scripts/delivery-fixture.mts after <port> <scenario>, and start it with stdin=subprocess.PIPE: closing
# its input then stops the fixture kernel through its own shutdown, on every platform (stop_fixture).
STOP_ON_STDIN = '--exit-when-stdin-closes'

# Every `timeout` below, and every one the scripts pass, only guards against a hang: the verdict is the exit itself
# (a normal stop takes well under a second), and running out of it is a failure, never a pass.


def wait_kernel_gone(folder, timeout=10):
    """Returns once the fixture kernel recorded in <folder>/kernel.pid has exited (its files are then closed).
    Windows: waits on the process handle. Elsewhere: until the pid no longer exists."""
    pid_file = Path(folder) / 'kernel.pid'
    assert pid_file.exists(), f'{pid_file} is missing: cannot tell whether the fixture kernel is gone'
    pid = int(pid_file.read_text())
    if os.name == 'nt':
        import ctypes
        k32 = ctypes.WinDLL('kernel32', use_last_error=True)
        k32.OpenProcess.restype = ctypes.c_void_p
        handle = k32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if not handle:
            return  # already gone
        try:
            assert k32.WaitForSingleObject(ctypes.c_void_p(handle), int(timeout * 1000)) == 0, f'kernel {pid} still running'
        finally:
            k32.CloseHandle(ctypes.c_void_p(handle))
        return
    end = time.monotonic() + timeout
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        assert time.monotonic() < end, f'kernel {pid} still running'
        time.sleep(0.05)


def stop_fixture(proc, folder, timeout=10):
    """Stops a fixture started with STOP_ON_STDIN: closes its input, waits for it to exit with code 0 (it exits
    only after its kernel did), then checks the kernel is gone. proc.terminate() is not enough on Windows:
    there it ends node at once, without its shutdown, and the kernel holds history.db a moment longer."""
    if proc.poll() is None:
        proc.stdin.close()
        try:
            proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            kill_fixture(proc, folder, timeout)  # leave nothing running, then fail all the same
            raise
        assert proc.returncode == 0, f'fixture exit code {proc.returncode}'
    wait_kernel_gone(folder, timeout)


def kill_fixture(proc, folder, timeout=10):
    """Takes the fixture away outright (no shutdown), then waits until its kernel is gone too."""
    proc.kill()
    proc.wait(timeout=timeout)
    wait_kernel_gone(folder, timeout)


def slowed(browser):
    """The browser, its pages held to 1/N of the processor when AF_CPU_THROTTLE=N asks for it: a slow machine, on demand."""
    rate = float(os.environ.get('AF_CPU_THROTTLE') or 1)
    if rate <= 1:
        return browser
    new_page, sessions = browser.new_page, []

    def slow_page(**how):
        page = new_page(**how)
        cdp = page.context.new_cdp_session(page)
        cdp.send('Emulation.setCPUThrottlingRate', {'rate': rate})
        sessions.append(cdp)  # it lasts as long as the session does
        return page
    browser.new_page = slow_page
    print(f'every page held to 1/{rate:g} of the processor', flush=True)
    return browser


def still(page, *selectors):
    """Returns once these are where they were for ten frames on end: a change of size or place has run its course, however long it took."""
    page.wait_for_function("""(all) => new Promise((done) => {
      const at = () => JSON.stringify(all.map((s) => { const r = document.querySelector(s)?.getBoundingClientRect(); return r && [r.x, r.y, r.width, r.height]; }));
      let was = at(), same = 0;
      const look = () => { const now = at(); same = now === was ? same + 1 : 0; was = now; if (same >= 10) done(true); else requestAnimationFrame(look); };
      requestAnimationFrame(look); })""", arg=list(selectors))


def connect(page, folder):
    origin = urlsplit(page.url)
    assert origin.hostname == '127.0.0.1' and origin.scheme == 'http'
    token = (Path(folder) / 'fixture-session').read_text()
    page.get_by_label('本机开发会话凭据').fill(token)
    page.get_by_role('button', name='连接本地服务').click()
    page.get_by_label('本机开发会话凭据').wait_for(state='detached')

    def read(url):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.get(url, headers={'Authorization': 'Bearer ' + token}, max_redirects=0)
    page.kernel_get = read

    def send(url):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.post(url, headers={'Authorization': 'Bearer ' + token}, data={}, max_redirects=0)
    page.kernel_post = send

    def change(url, body):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.put(url, headers={'Authorization': 'Bearer ' + token}, data=body, max_redirects=0)
    page.kernel_put = change


def _press_origin_seen_ms():
    """Reads SEEN from packages/ui/src/components/pressOrigin.ts instead of duplicating the number."""
    src = (Path(__file__).resolve().parents[1] / 'packages/ui/src/components/pressOrigin.ts').read_text(encoding='utf-8')
    match = re.search(r'export\s+const\s+SEEN\s*=\s*(\d+)\s*;', src)
    assert match, 'SEEN constant not found in packages/ui/src/components/pressOrigin.ts'
    return int(match.group(1))


_PRESS_READY_TRACKER = """(el, opts) => {
  const seenMs = typeof opts === 'number' ? opts : opts.seenMs;
  const requireOpen = typeof opts === 'number' ? true : opts.requireOpen !== false;
  const requireBeginning = typeof opts === 'number' ? true : opts.requireBeginning !== false;
  const prev = window.__afPressReady;
  if (prev) prev.stop();
  const NAMED = '[data-focus-place], [aria-label], [aria-labelledby], dialog';
  const placeOf = (btn) => {
    const from = btn.closest('fieldset[disabled]') ?? btn;
    return btn.closest('[data-focus-place]') ?? from.parentElement?.closest(NAMED) ?? null;
  };
  const wordsIn = (root) =>
    [...root.querySelectorAll('[data-seen-count]')].reduce((t, c) => t.replace(c.textContent ?? '', ''), root.textContent ?? '');
  const isOpen = (btn, place, box) =>
    [box.left + 3, box.left + box.width / 2, box.right - 3].some((x) => {
      const hit = document.elementFromPoint(x, box.top + box.height / 2);
      return !!hit && (btn.contains(hit) || (hit.contains(btn) && !!place?.contains(hit)));
    });
  const textInSight = (text) => {
    if (!text) return { beginning: false, any: false };
    const box = text.getBoundingClientRect();
    const row = (y) => [box.left + 12, box.left + box.width / 2, box.right - 12].map((x) => {
      const hit = document.elementFromPoint(x, y);
      return !!hit && text.contains(hit);
    });
    const first = row(box.top + 12), third = row(Math.min(box.top + 48, box.bottom - 12)), end = row(box.bottom - 12);
    return { beginning: [...first, ...third].every(Boolean), any: [...first, ...end].some(Boolean) };
  };

  const state = { ready: false, frames: 0, stableSince: null, seenMs, changes: [], stopped: false, raf: 0, obs: null, stop: () => {} };
  const note = (what) => {
    const at = Math.round(performance.now());
    state.changes.push({ at, what });
    if (state.changes.length > 12) state.changes.shift();
    state.frames = 0;
    state.stableSince = null;
  };
  const stop = () => {
    state.stopped = true;
    if (state.raf) cancelAnimationFrame(state.raf);
    state.raf = 0;
    state.obs?.disconnect();
    state.obs = null;
  };
  state.stop = stop;
  window.__afPressReady = state;

  const place = placeOf(el);
  const obs = new MutationObserver((records) => {
    const relevant = records.filter((r) => {
      const node = r.target instanceof Element ? r.target : r.target.parentElement;
      return !node?.closest('[data-seen-count]');
    });
    if (!relevant.length) return;
    const first = relevant[0];
    note(`mutation:${first.type}${first.attributeName ? ':' + first.attributeName : ''}`);
  });
  obs.observe(place ?? el, { subtree: true, childList: true, characterData: true, attributes: true });
  state.obs = obs;

  let was = null;
  const tick = () => {
    if (state.stopped) return;
    const now = performance.now();
    const curPlace = placeOf(el);
    const name = el.getAttribute('data-agrees-to');
    const disabled = !!el.disabled || !!el.closest('[inert], fieldset[disabled]');
    const front = document.hasFocus() && document.visibilityState !== 'hidden';
    if (!el.isConnected || name === null || disabled || !front) {
      note(!el.isConnected ? 'disconnected' : name === null ? 'no-agrees-to' : disabled ? 'disabled-or-inert' : 'not-in-front');
      was = null;
      state.raf = requestAnimationFrame(tick);
      return;
    }
    const box = el.getBoundingClientRect();
    const around = curPlace?.getBoundingClientRect() ?? box;
    const at = [box.left, box.top, box.width, box.height, el.offsetWidth, el.offsetHeight, around.left, around.top, around.width, around.height];
    const text = wordsIn(curPlace ?? el);
    const open = isOpen(el, curPlace, box);
    const readsFirst = el.hasAttribute('data-agrees-read');
    const toRead = readsFirst ? curPlace?.querySelector('[data-agreed-text]') ?? null : null;
    const words = toRead?.textContent ?? '';
    const sight = readsFirst ? textInSight(toRead) : { beginning: true, any: true };

    const needOpen = requireOpen && !open;
    const needAny = !sight.any;
    const needBeginning = requireBeginning && !sight.beginning;
    if (needOpen || needAny || needBeginning) {
      note(needOpen ? 'covered-or-offscreen' : 'agreed-text-not-in-sight');
      was = null;
      state.raf = requestAnimationFrame(tick);
      return;
    }
    if (!was) {
      was = { name, text, at, words };
      state.frames = 1;
    } else {
      // Exact equality (no sub-pixel creep) so an ease-out tail cannot later cross pressOrigin.ts's >1px threshold against its own earlier anchor.
      const moved = at.some((n, i) => n !== was.at[i]);
      if (was.name !== name || was.text !== text || was.words !== words || moved) {
        const diff = was.name !== name ? 'name' : was.text !== text ? 'text' : was.words !== words ? 'agreed-text' : 'rect';
        note(`changed:${diff}`);
        was = { name, text, at, words };
        state.frames = 1;
      } else {
        state.frames += 1;
      }
    }
    // pressOrigin.ts sets sight.since on its 2nd drawn unchanged frame; waiting for 3 unchanged frames guarantees our stableSince >= sight.since.
    // When requireOpen is true, also wait until pressOrigin.ts clears aria-disabled="true" (its own cooling signal) so heavy load cannot race the cooldown;
    // when requireOpen is false, the button may be offscreen so pressOrigin.ts never sets sight.since and keeps aria-disabled="true" until scrolled into view.
    if (state.frames >= 3) {
      if (state.stableSince === null) state.stableSince = now;
      if (now - state.stableSince >= seenMs && (!requireOpen || el.getAttribute('aria-disabled') !== 'true')) {
        state.ready = true;
        stop();
        return;
      }
    }
    state.raf = requestAnimationFrame(tick);
  };
  state.raf = requestAnimationFrame(tick);
}"""


def _wait_press_ready(page, button, *, require_open, require_beginning):
    seen_ms = _press_origin_seen_ms()
    expect(button).to_be_visible()
    if require_open:
        expect(button).to_be_enabled()
    button.evaluate(_PRESS_READY_TRACKER, {'seenMs': seen_ms, 'requireOpen': require_open, 'requireBeginning': require_beginning})
    try:
        page.wait_for_function("() => window.__afPressReady?.ready === true")
    except Exception as err:
        diag = page.evaluate("""() => {
          const s = window.__afPressReady;
          return s ? { frames: s.frames, stableSince: s.stableSince, now: Math.round(performance.now()), seenMs: s.seenMs, changes: s.changes } : null;
        }""")
        raise AssertionError(f'agreesTo button not stable for {seen_ms} ms: {diag}') from err
    finally:
        page.evaluate("() => { window.__afPressReady?.stop(); delete window.__afPressReady; }")


def wait_press_ready(page, button, *, require_open=True, require_beginning=True):
    """Waits inside the page (MutationObserver + rAF + performance.now) until an agreesTo button has been
    visible, enabled, in-front and unchanged for pressOrigin.ts's SEEN duration; when require_open=True,
    also requires the button to be unobstructed and waits until pressOrigin.ts clears aria-disabled="true"
    (cooldown finished; when require_open=False, an offscreen button stays aria-disabled="true" because
    pressOrigin.ts only starts sight.since once the button is open in view).
    The page's scroll position has only one owner: when both flags keep their default True, this helper
    brings the button into view before waiting; if the caller passes require_open=False (while reading the
    start of a long [data-agrees-read] list) or require_beginning=False (after scrolling to the button),
    the caller owns the scroll position and this helper must not scroll the page by even a pixel."""
    expect(button).to_be_visible()
    if require_open and require_beginning:
        button.evaluate("e => e.scrollIntoView({ block: 'center', inline: 'nearest' })")
    _wait_press_ready(page, button, require_open=require_open, require_beginning=require_beginning)


def press_agrees(page, button):
    """Presses an agreesTo button with real pointer movement after the page itself measures SEEN ms of stability."""
    page.mouse.move(3, 3)
    wait_press_ready(page, button)
    button.hover()
    button.click()


def press_agrees_key(page, button, key='Enter'):
    """Focuses an agreesTo button via Tab and presses `key` after the page itself measures SEEN ms of stability."""
    expect(button).to_be_visible()
    button.evaluate("e => e.scrollIntoView({ block: 'center', inline: 'nearest' })")
    expect(button).to_be_enabled()
    if button.evaluate('e => e === document.activeElement'):
        page.keyboard.press('Shift+Tab')
    for _ in range(40):
        if button.evaluate('e => e === document.activeElement'):
            break
        page.keyboard.press('Tab')
    expect(button).to_be_focused()
    _wait_press_ready(page, button, require_open=True, require_beginning=True)
    expect(button).to_be_focused()
    page.keyboard.press(key)


def _copy_check_unread_ms():
    """Reads UNREAD_MS from packages/ui/src/components/CopyCheck.tsx instead of duplicating the number."""
    src = (Path(__file__).resolve().parents[1] / 'packages/ui/src/components/CopyCheck.tsx').read_text(encoding='utf-8')
    match = re.search(r'\bconst\s+UNREAD_MS\s*=\s*(\d+)\s*;', src)
    assert match, 'UNREAD_MS constant not found in packages/ui/src/components/CopyCheck.tsx'
    return int(match.group(1))


_MEANT_READY_TRACKER = """(el, unreadMs) => {
  const prev = window.__afMeantReady;
  if (prev) prev.stop();
  const hostOf = (btn) => btn.closest('[role="dialog"], dialog') ?? btn.parentElement ?? btn;
  const isOpen = (btn, host, box) =>
    [box.left + 3, box.left + box.width / 2, box.right - 3].some((x) => {
      const hit = document.elementFromPoint(x, box.top + box.height / 2);
      return !!hit && (btn.contains(hit) || (hit.contains(btn) && !!host?.contains(hit)));
    });

  const state = { ready: false, frames: 0, stableSince: null, unreadMs, changes: [], stopped: false, raf: 0, obs: null, stop: () => {} };
  const note = (what) => {
    const at = Math.round(performance.now());
    state.changes.push({ at, what });
    if (state.changes.length > 12) state.changes.shift();
    state.frames = 0;
    state.stableSince = null;
  };
  const stop = () => {
    state.stopped = true;
    if (state.raf) cancelAnimationFrame(state.raf);
    state.raf = 0;
    state.obs?.disconnect();
    state.obs = null;
  };
  state.stop = stop;
  window.__afMeantReady = state;

  const host = hostOf(el);
  const obs = new MutationObserver((records) => {
    if (!records.length) return;
    const first = records[0];
    note(`mutation:${first.type}${first.attributeName ? ':' + first.attributeName : ''}`);
  });
  obs.observe(host, { subtree: true, childList: true, characterData: true, attributes: true });
  state.obs = obs;

  let was = null;
  const tick = () => {
    if (state.stopped) return;
    const now = performance.now();
    const curHost = hostOf(el);
    const disabled = !!el.disabled || !!el.closest('[inert], fieldset[disabled]');
    const visible = document.visibilityState !== 'hidden';
    if (!el.isConnected || disabled || !visible) {
      note(!el.isConnected ? 'disconnected' : disabled ? 'disabled-or-inert' : 'hidden');
      was = null;
      state.raf = requestAnimationFrame(tick);
      return;
    }
    const checkBody = curHost.querySelector('[data-testid="copy-check"]');
    if (!checkBody) {
      note('no-copy-check');
      was = null;
      state.raf = requestAnimationFrame(tick);
      return;
    }
    const box = el.getBoundingClientRect();
    const around = curHost.getBoundingClientRect();
    const at = [box.left, box.top, box.width, box.height, el.offsetWidth, el.offsetHeight, around.left, around.top, around.width, around.height];
    const text = checkBody.textContent ?? '';
    const btnText = el.textContent ?? '';
    if (!isOpen(el, curHost, box)) {
      note('covered-or-offscreen');
      was = null;
      state.raf = requestAnimationFrame(tick);
      return;
    }
    if (!was) {
      was = { text, btnText, at };
      state.frames = 1;
    } else {
      const moved = at.some((n, i) => n !== was.at[i]);
      if (was.text !== text || was.btnText !== btnText || moved) {
        const diff = was.text !== text ? 'question-text' : was.btnText !== btnText ? 'button-text' : 'rect';
        note(`changed:${diff}`);
        was = { text, btnText, at };
        state.frames = 1;
      } else {
        state.frames += 1;
      }
    }
    // Wait for 3 unchanged drawn frames so React's useMeant passive useEffect has run and stableSince >= since.current.at.
    if (state.frames >= 3) {
      if (state.stableSince === null) state.stableSince = now;
      if (now - state.stableSince >= unreadMs) {
        state.ready = true;
        stop();
        return;
      }
    }
    state.raf = requestAnimationFrame(tick);
  };
  state.raf = requestAnimationFrame(tick);
}"""


def wait_meant_ready(page, button):
    """Waits inside the page (MutationObserver + rAF + performance.now) until a CopyCheck/useMeant confirmation
    button and its question body have been visible, unobstructed, enabled and unchanged for UNREAD_MS."""
    unread_ms = _copy_check_unread_ms()
    expect(button).to_be_visible()
    expect(button).to_be_enabled()
    button.evaluate(_MEANT_READY_TRACKER, unread_ms)
    try:
        page.wait_for_function("() => window.__afMeantReady?.ready === true")
    except Exception as err:
        diag = page.evaluate("""() => {
          const s = window.__afMeantReady;
          return s ? { frames: s.frames, stableSince: s.stableSince, now: Math.round(performance.now()), unreadMs: s.unreadMs, changes: s.changes } : null;
        }""")
        raise AssertionError(f'CopyCheck useMeant button not stable for {unread_ms} ms: {diag}') from err
    finally:
        page.evaluate("() => { window.__afMeantReady?.stop(); delete window.__afMeantReady; }")


def press_meant(page, button):
    """Presses a CopyCheck/useMeant confirmation button after the page itself measures UNREAD_MS of stability,
    moving the pointer away after useMeant's effect has armed so its pointer-movement check is satisfied."""
    wait_meant_ready(page, button)
    page.mouse.move(3, 3)
    button.click()
