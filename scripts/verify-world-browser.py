"""Real Chrome against the isolated fixture kernel (EMPTY scenario); no model calls, only local requests.

Session title rename (B10), all four entry points: the conversation header (pencil button, double-click),
the left rail (pencil, F2, right-click), the history drawer row, and the command palette. Also: the checks
the page makes before sending (empty, blank, 101 characters, control characters), a kernel 400 rolled back,
the optimistic title surviving a push for the same session, a rename made elsewhere showing up here without
clobbering what is being typed, and long titles truncating without breaking the layout at 1024, 1440 and 1920
and in split view. First (B13): this kernel has no world routes, so the top bar shows "AgentFlagship", settings
have no 小世界 group, and GET /api/world is asked once with nothing in the console beyond Chrome's 404 note.
P3c (check_p3c_polish): one name per view, the palette in Chinese, ledger rows in full, the profile panel below the
top bar, the maximized workspace window covering exactly the workspace, and Esc with nothing open closing the workspace.
P1 (check_dialogs, check_palette_world_names): the dialogs and drawers keep focus inside, close the top layer only
on Escape and hand focus back; the command palette names members by their world name.
SW-G-R (world_shop_checks.py): buying in the shop, one key press for one step, on the whole catalog; the rest of it, from
where a burst of clicks lands on, is in verify-shop-browser.py.
ARR (world_arrange_checks.py): 「布置办公室」 by clicking the furniture in the picture: selected, moved, saved, still there after a reload; and what is said when a change is refused, overtaken or without an answer.
WU11 (check_world_sound): office sounds are off by default with zero AudioContext created, preview creates one and
synthesizes oscillators when enabled, turning off closes it, and light/dark settings screenshots are captured.
rail_mark_checks.py: the signs at the avatars of the left rail are whole, folded or not.
Usage: python3 scripts/verify-world-browser.py OUT
"""
import json, os, re, shutil, socket, subprocess, sys, tempfile
from pathlib import Path
from browser_session import STOP_ON_STDIN, connect, slowed, still, stop_fixture
from rail_mark_checks import check_rail_marks
from world_arrange_checks import check_arrange_by_clicks, check_arrange_endings, check_arrange_turned
from world_pick_checks import check_sofa_pick
from world_shop_checks import SHOP_PARTS, check_shop_money
from playwright.sync_api import expect, sync_playwright
from world_wardrobe_checks import check_wardrobe_in_view

root = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
LONG = '一段很长很长的对话标题，用来看截断是否会把标题栏和左栏撑破' * 3  # 84 characters
# The Rust kernel serves the eight `x-kernel: rust-only` /api/world routes (docs/kernel-contract/README.md,
# world-operations.json), whereas the former TS kernel returned 404. The *-hidden checks below verify how the UI
# degrades when a kernel has no world routes, so on Rust they simulate that 404 at the browser route layer.
SIMULATE_NO_WORLD = True


def fulfill_no_world(route):
    route.fulfill(status=404, content_type='application/json', body='{"error":"接口不存在","code":"NOT_FOUND"}')


def route_without_world(url):
    def handle(route):
        if not route.request.url.startswith(url):
            return route.abort()
        if SIMULATE_NO_WORLD and '/api/world' in route.request.url:
            return fulfill_no_world(route)
        route.continue_()
    return handle


def wait_until(page, fits, what):
    """Waits for something this script itself keeps (a list, a kernel's answer); a hang is a failure."""
    for _ in range(50):  # 5 s, as long as an expect waits
        if fits(): return
        page.wait_for_timeout(100)
    raise AssertionError(what)


def format_page_error(e):
    stack = getattr(e, 'stack', None)
    message = getattr(e, 'message', None) or str(e)
    if stack:
        return stack if (message and message in stack) else f'{message}\n{stack}'
    return message


def fixture_env(tmp):
    env = dict(HOME=tmp, TMPDIR=tmp, LANG='en_US.UTF-8', PATH='/usr/bin:/bin', GIT_CONFIG_NOSYSTEM='1')
    if os.environ.get('AF_KERNEL_BIN'):
        env['AF_KERNEL_BIN'] = os.environ['AF_KERNEL_BIN']
    return env


def check_wallet_hidden(browser, url, tmp):
    """B14: this fixture kernel has no world routes, so the top bar shows no wallet (and no way into the ledger), and
    nothing about the world reaches the console. A fresh page records the console from its first line. The only
    world-related line allowed is the browser's own network log for a GET /api/world probe answered 404 or 501."""
    import re
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    console, page_errors, world_answers = [], [], []
    page.on('console', lambda m: console.append((m.type, m.text, (m.location or {}).get('url', ''))))
    page.on('pageerror', lambda e: page_errors.append(format_page_error(e)))
    page.on('response', lambda r: world_answers.append((r.url, r.status)) if '/api/world' in r.url else None)
    page.route('**/*', route_without_world(url))
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        wait_until(page, lambda: world_answers, 'the page did not ask for the world')
        page.wait_for_timeout(1500)  # any world request has settled by now
        expect(page.locator('header').first).to_be_visible()
        expect(page.get_by_test_id('wallet-chip')).to_have_count(0)
        expect(page.get_by_test_id('wallet-chip-root')).to_have_count(0)
        expect(page.get_by_test_id('ledger-drawer')).to_have_count(0)
        assert all(status in (404, 501) for _, status in world_answers), world_answers
        worldish = re.compile(r'world|ledger|wallet|小世界|账本|金库|钱包', re.I)
        probe = re.compile(r'/api/world$')
        noisy = [c for c in console if c[0] in ('error', 'warning') and (worldish.search(c[1]) or worldish.search(c[2]))
                 and not (c[1].startswith('Failed to load resource') and probe.search(c[2].split('?')[0]))]
        assert not noisy, noisy
        assert not page_errors, page_errors
        print('PASS wallet hidden: no world routes, no wallet in the top bar, no world errors in the console', world_answers, flush=True)
    finally:
        page.close()


def check_profile_entries_hidden(page, out):
    """B12, member profile panel: this fixture kernel has no world routes, so no 「改资料」 entry shows on the 3D
    card, the roster (名单), the left rail or in the command palette, the panel never opens, and the console has
    no world errors. Uses the 3D view's stand-in team (window.__AO_OFFICE3D_TEAM__) to have someone to open."""
    import re
    panel = page.get_by_test_id('member-profile-panel')
    # Left rail: no F2/right-click entry on member rows (EMPTY may have no installed member; then there is nothing to click).
    rail = page.get_by_test_id('left-space-rail')
    slots = rail.locator('button[data-testid^="rail-cli-slot-"]')
    for i in range(slots.count()):
        slot = slots.nth(i)
        assert slot.get_attribute('aria-keyshortcuts') is None, slot.get_attribute('data-testid')
        assert '改资料' not in (slot.get_attribute('title') or '')
    if slots.count():
        slots.first.click(button='right'); slots.first.focus(); page.keyboard.press('F2')
        page.wait_for_timeout(300)
        expect(panel).to_have_count(0)
    # Command palette: no 「修改某某的资料」.
    page.keyboard.press('Control+K')
    page.get_by_test_id('command-palette-input').fill('资料')
    page.wait_for_timeout(200)
    expect(page.locator('[data-testid^="command-item-profile-"]')).to_have_count(0)
    page.keyboard.press('Escape')
    expect(page.get_by_test_id('global-command-palette')).to_have_count(0)
    # Roster: cards are there, 「改资料」 is not.
    page.evaluate('() => { window.__AO_OFFICE3D_TEAM__ = 3; }')
    page.get_by_test_id('view-tab-list').click()
    roster = page.get_by_test_id('office-directory-view')
    expect(roster.locator('[data-testid^="directory-agent-card-"]').first).to_be_visible()
    expect(roster.locator('[data-testid^="directory-edit-profile-"]')).to_have_count(0)
    expect(roster.get_by_text('改资料')).to_have_count(0)
    # 3D card (WebGL or the fallback list): the card opens, without 「改资料」.
    page.get_by_test_id('view-tab-3d').click()
    member = page.locator('[data-testid=office3d-member-key], [data-testid=office3d-fallback] button[data-member]').first
    member.wait_for(state='attached', timeout=20000)
    member.focus(); page.keyboard.press('Enter')
    card = page.get_by_test_id('office3d-card')
    expect(card).to_be_visible()
    expect(card.get_by_role('button', name='找他')).to_be_visible()
    expect(card.get_by_role('button', name='改资料')).to_have_count(0)
    page.screenshot(path=str(out/'profile-entries-hidden.png'))
    card.get_by_role('button', name='关闭名片').click()
    expect(panel).to_have_count(0)
    # A 404 for /api/world is how the page learns the kernel has no world routes (once the world data is
    # loaded at start-up); Chrome logs it as "Failed to load resource". Anything else about the world is an error.
    world = re.compile(r'world|小世界|成员资料', re.I)
    bad = [m.text for m in page.console_messages() if m.type == 'error' and not m.text.startswith('Failed to load resource')
           and world.search(m.text + ' ' + str((m.location or {}).get('url', '')))]
    bad += [format_page_error(e) for e in page.page_errors() if world.search(str(e))]
    assert not bad, bad
    print('PASS profile: no 「改资料」 entry on the card, roster, rail or command palette without world routes', flush=True)

def check_looks_hidden(browser, url, tmp):
    """B12b, looks and names: this fixture kernel has no world routes. While the first GET /api/world is still on
    its way (held here) the settings show no 小世界 group, and none appears once it is answered 404 (no entry that
    flashes up and goes). Names stay the tools' own names (no 「 · 工具名」 suffix) on the rail and the roster; the
    3D office opens with its default looks, the 「人物」 field never shows, and the console has no world errors."""
    import re
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    console, page_errors, held, hold = [], [], [], {'on': True}
    page.on('console', lambda m: console.append((m.type, m.text, (m.location or {}).get('url', ''))))
    page.on('pageerror', lambda e: page_errors.append(format_page_error(e)))

    def local(route):
        if not route.request.url.startswith(url):
            return route.abort()
        if '/api/world' in route.request.url and hold['on']:
            held.append(route); return
        route.continue_()
    page.route('**/*', local)
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        for _ in range(100):
            if held:
                break
            page.wait_for_timeout(100)
        assert held, 'the page asks for the world once it is connected'
        page.keyboard.press('Control+,')
        expect(page.get_by_test_id('settings-tab-cli')).to_be_visible()
        expect(page.get_by_test_id('settings-tab-worldOffice')).to_have_count(0)  # still loading: no entry yet
        expect(page.locator('nav').get_by_text('小世界', exact=True)).to_have_count(0)
        hold['on'] = False
        for route in held:
            if SIMULATE_NO_WORLD:
                fulfill_no_world(route)
            else:
                route.continue_()
        page.wait_for_timeout(800)
        expect(page.get_by_test_id('settings-tab-worldOffice')).to_have_count(0)  # answered 404: still none
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('settings-tab-cli')).to_have_count(0)
        expect(page.locator('[data-testid=member-name-tool]')).to_have_count(0)
        names = page.get_by_test_id('left-space-rail').locator('[data-testid^="rail-member-name-"]')
        for i in range(names.count()):
            assert ' · ' not in names.nth(i).inner_text(), names.nth(i).inner_text()
        page.evaluate('() => { window.__AO_OFFICE3D_TEAM__ = 3; }')
        page.get_by_test_id('view-tab-list').click()
        roster = page.get_by_test_id('office-directory-view')
        expect(roster.locator('[data-testid^="directory-agent-name-"]').first).to_be_visible()
        expect(roster.locator('[data-testid=member-name-tool]')).to_have_count(0)
        page.get_by_test_id('view-tab-3d').click()
        member = page.locator('[data-testid=office3d-member-key], [data-testid=office3d-fallback] button[data-member]').first
        member.wait_for(state='attached', timeout=20000)
        expect(page.get_by_test_id('profile-character')).to_have_count(0)
        expect(page.get_by_test_id('member-profile-panel')).to_have_count(0)
        page.screenshot(path=str(out/'looks-hidden-3d.png'))
        worldish = re.compile(r'world|小世界|成员资料|appearance|外观|人物', re.I)
        probe = re.compile(r'/api/world$')
        noisy = [c for c in console if c[0] in ('error', 'warning') and (worldish.search(c[1]) or worldish.search(c[2]))
                 and not (c[1].startswith('Failed to load resource') and probe.search(c[2].split('?')[0]))]
        assert not noisy, noisy
        assert not page_errors, page_errors
        print('PASS looks hidden: no 小世界 entry while loading or after, tool names only, default looks, no 人物 field', flush=True)
    finally:
        hold['on'] = False
        for route in held:
            try:
                route.continue_()
            except Exception:
                pass
        page.close()


def tab_stays_inside(page, dialog, name, presses):
    """Tab and Shift+Tab, `presses` times each: focus never leaves the dialog (components/Dialog.tsx)."""
    for key in ['Tab'] * presses + ['Shift+Tab'] * presses:
        page.keyboard.press(key)
        assert dialog.evaluate('d => d.contains(document.activeElement)'), (name, key, page.evaluate(
            '() => document.activeElement && (document.activeElement.dataset.testid || document.activeElement.outerHTML.slice(0, 80))'))


def check_dialogs(page, out):
    """P1, dialogs and keyboard: the history drawer, the command palette, settings and the attachment preview are real
    dialogs (role=dialog, aria-modal, a name). Focus goes in when they open, Tab and Shift+Tab stay inside, Escape
    closes only the layer on top (the drawer before the docked view behind it, a small dialog inside settings before
    settings), and focus goes back to the control that opened them. Also: history rows are buttons, the palette's
    search box is a combobox, the settings categories are tabs moved with the arrow keys, and the inspector's
    resize handle takes the arrow keys. Screenshots: dialog-<name>-{light,dark}.png."""
    import re
    opener = page.get_by_test_id('rail-history-button')
    roster = page.get_by_test_id('office-directory-view')

    def shots(name):
        for scheme in ('light', 'dark'):
            page.emulate_media(color_scheme=scheme)
            page.wait_for_timeout(250)
            page.screenshot(path=str(out/f'dialog-{name}-{scheme}.png'))
        page.emulate_media(color_scheme='light')

    # ── History drawer over the docked roster: Esc closes the drawer only (checklist item 5) ──
    page.get_by_test_id('view-tab-list').click()
    expect(roster).to_be_visible()
    opener.focus(); page.keyboard.press('Enter')
    drawer = page.get_by_role('dialog', name='工作记录与项目记忆')
    expect(drawer).to_be_visible()
    expect(drawer).to_have_attribute('aria-modal', 'true')
    # Focus moves in right after the drawer mounts (an effect), so wait for it rather than read it at once.
    page.wait_for_function('() => document.querySelector("[data-testid=history-drawer]").contains(document.activeElement)')
    rows = drawer.get_by_test_id('history-session-row')
    assert rows.count() >= 1 and rows.evaluate_all('rs => rs.every(r => r.tagName === "BUTTON")')
    shots('history')
    tab_stays_inside(page, drawer, 'history drawer', 16)
    page.keyboard.press('Escape')
    expect(drawer).to_have_count(0)
    expect(roster).to_be_visible()
    expect(opener).to_be_focused()

    # ── Command palette over the docked roster: a combobox; Esc closes the palette only ──
    page.keyboard.press('Control+K')
    palette = page.get_by_role('dialog', name='快捷指令')
    box = page.get_by_test_id('command-palette-input')
    expect(palette).to_be_visible(); expect(box).to_be_focused()
    expect(box).to_have_value('')  # a fresh palette starts with an empty search
    expect(box).to_have_attribute('role', 'combobox')
    expect(box).to_have_attribute('aria-expanded', 'true')
    listbox = page.locator(f'[id="{box.get_attribute("aria-controls")}"]')
    expect(listbox).to_have_attribute('role', 'listbox')
    first = box.get_attribute('aria-activedescendant')
    assert first and page.evaluate('id => document.getElementById(id).getAttribute("aria-selected")', first) == 'true', first
    page.keyboard.press('ArrowDown')
    expect(box).not_to_have_attribute('aria-activedescendant', first)  # React renders the move a moment later
    second = box.get_attribute('aria-activedescendant')
    assert second and second != first, (first, second)
    shots('palette')
    tab_stays_inside(page, palette, 'command palette', 4)
    expect(box).to_be_focused()  # the entries are options, not Tab stops
    box.fill('完全对不上的字')
    expect(page.get_by_test_id('command-palette-empty')).to_contain_text('没有和「完全对不上的字」有关的指令')
    page.keyboard.press('Escape')
    expect(palette).to_have_count(0)
    expect(roster).to_be_visible()
    expect(opener).to_be_focused()
    # With no dialog open, Escape is the app's again: it closes the docked roster.
    page.keyboard.press('Escape')
    expect(roster).to_have_count(0)

    # ── Settings: the categories are tabs; a small dialog inside closes before settings does ──
    opener.focus(); page.keyboard.press('Control+,')
    settings = page.get_by_role('dialog', name='设置中心')
    expect(settings).to_be_visible()
    cli_tab = page.get_by_test_id('settings-tab-cli')
    expect(cli_tab).to_be_focused()
    expect(cli_tab).to_have_attribute('role', 'tab'); expect(cli_tab).to_have_attribute('aria-selected', 'true')
    page.keyboard.press('ArrowDown')
    nxt = page.get_by_test_id('settings-tab-providers')
    expect(nxt).to_be_focused(); expect(nxt).to_have_attribute('aria-selected', 'true')
    expect(cli_tab).to_have_attribute('aria-selected', 'false')
    page.keyboard.press('ArrowUp'); expect(cli_tab).to_be_focused()
    expect(settings.get_by_role('button', name='系统', exact=True)).to_have_attribute('aria-pressed', 'true')
    shots('settings')
    tab_stays_inside(page, settings, 'settings', 30)
    install = settings.locator('button[data-testid^="cli-install-"][aria-haspopup=dialog]')
    if install.count():
        install.first.click()
        inner = page.get_by_test_id('cli-install-panel')
        expect(inner).to_be_visible()
        page.keyboard.press('Escape')
        expect(inner).to_have_count(0)
        expect(settings).to_be_visible()
    page.keyboard.press('Escape')
    expect(settings).to_have_count(0)
    expect(opener).to_be_focused()

    # ── The inspector's resize handle: ← wider, → narrower, Shift for big steps, Enter back to 460, Home narrowest ──
    handle = page.get_by_test_id('inspector-resize-handle')
    opened_inspector = handle.count() == 0
    if opened_inspector:
        page.keyboard.press('Control+J')
    expect(handle).to_be_visible()
    expect(handle).to_have_attribute('role', 'separator')
    handle.focus()
    for key, px in [('Enter', 460), ('ArrowLeft', 476), ('Shift+ArrowLeft', 540), ('ArrowRight', 524), ('Home', 360), ('End', 620), ('Enter', 460)]:
        page.keyboard.press(key); expect(handle).to_have_attribute('aria-valuenow', str(px))
    if opened_inspector:
        page.keyboard.press('Control+J')
        expect(handle).to_have_count(0)

    # ── Attachment preview, opened from a file chip in the message box ──
    composer = page.get_by_test_id('immersive-composer')
    composer.locator('input[type=file]').set_input_files({'name': 'note.txt', 'mimeType': 'text/plain', 'buffer': '第一行\n第二行'.encode()})
    chip = composer.locator('button', has_text='note.txt')
    expect(chip).to_be_visible()
    preview = page.get_by_test_id('attachment-preview')
    for _ in range(40):  # the chip opens the preview once the upload has come back
        chip.focus(); page.keyboard.press('Enter')
        if preview.count(): break
        page.wait_for_timeout(250)
    expect(preview).to_be_visible()
    expect(preview).to_have_attribute('role', 'dialog'); expect(preview).to_have_attribute('aria-modal', 'true')
    # The visually hidden 「附件预览：」 is its own box, so Chrome puts a space before the file name.
    expect(preview).to_have_accessible_name(re.compile(r'^附件预览：\s*note\.txt$'))
    page.wait_for_function('() => document.querySelector("[data-testid=attachment-preview]").contains(document.activeElement)')
    shots('attachment-preview')
    tab_stays_inside(page, preview, 'attachment preview', 4)
    page.keyboard.press('Escape')
    expect(preview).to_have_count(0)
    expect(chip).to_be_focused()
    print('PASS dialogs: roles and names, focus in, Tab stays in, Esc closes the top layer only, focus back; '
          'history rows, palette combobox, settings tabs, resize handle keys', flush=True)


def check_tabs_and_handles(page, out):
    """P1b: the inspector's view tabs, the roster's and the task list's filters, and the floating workspace's view
    switch are tab lists (components/tabList.ts): role=tab with aria-selected and aria-controls, only the chosen tab in
    the Tab order, the arrow keys and Home/End move and switch at once. The docked workspace's edge and the floating
    window's corner handle take the keyboard (components/separatorKeys.ts). Screenshots: tabs-<name>-{light,dark}.png."""
    def shots(name):
        for scheme in ('light', 'dark'):
            page.emulate_media(color_scheme=scheme)
            page.wait_for_timeout(250)
            page.screenshot(path=str(out/f'tabs-{name}-{scheme}.png'))
        page.emulate_media(color_scheme='light')

    def tab_keys(prefix, keys):
        """Starting on the first tab: → goes to the second, End to the last, Home back to the first, ← wraps to the last."""
        first = page.get_by_test_id(prefix + keys[0])
        first.click()
        expect(first).to_have_attribute('aria-selected', 'true'); expect(first).to_have_attribute('tabindex', '0')
        expect(first).to_have_attribute('role', 'tab')
        for k in keys[1:]:
            expect(page.get_by_test_id(prefix + k)).to_have_attribute('tabindex', '-1')
        panel = page.locator(f'[id="{first.get_attribute("aria-controls")}"]')
        expect(panel).to_have_attribute('role', 'tabpanel')
        for key, k in [('ArrowRight', keys[1]), ('End', keys[-1]), ('Home', keys[0]), ('ArrowLeft', keys[-1]), ('ArrowRight', keys[0])]:
            page.keyboard.press(key)
            tab = page.get_by_test_id(prefix + k)
            expect(tab).to_be_focused(); expect(tab).to_have_attribute('aria-selected', 'true')
            expect(tab).to_have_attribute('tabindex', '0')
        expect(panel).to_have_attribute('aria-labelledby', re.compile(re.escape(first.get_attribute('id'))))
        return panel

    import re
    # ── Inspector tabs (实时终端 / 代码工作树 [/ 任务指令]) ──
    inspector = page.get_by_test_id('docked-telemetry-inspector')
    opened = inspector.count() == 0
    if opened:
        page.keyboard.press('Control+J')
    expect(inspector).to_be_visible()
    names = inspector.locator('[role=tab]').evaluate_all('ts => ts.map(t => t.dataset.testid.replace("inspector-tab-", ""))')
    assert names[:2] == ['terminal', 'receipt'], names
    tab_keys('inspector-tab-', names)
    page.get_by_test_id('inspector-tab-terminal').focus()
    shots('inspector')
    if opened:
        page.keyboard.press('Control+J')
        expect(inspector).to_have_count(0)

    # ── Roster and task-list filters (名单) ──
    page.get_by_test_id('view-tab-list').click()
    expect(page.get_by_test_id('office-directory-view')).to_be_visible()
    tab_keys('directory-roster-filter-', ['all', 'ready', 'busy', 'offline'])
    expect(page.get_by_test_id('directory-roster-filter-all')).to_be_focused()
    shots('roster')
    tab_keys('directory-ledger-scope-', ['latest', 'all'])
    ledger = tab_keys('directory-ledger-status-', ['all', 'active', 'done', 'failed'])
    # Both rows control the same list, which is named by both choices.
    expect(ledger).to_have_attribute('aria-labelledby', re.compile('directory-ledger-scope-tab-latest directory-ledger-status-tab-all'))

    # ── The docked workspace's edge: ← wider, → narrower (percent), Shift for big steps, Home/End, Enter back to 56 ──
    edge = page.get_by_test_id('docked-stage-resizer')
    expect(edge).to_have_attribute('role', 'separator')
    edge.focus()
    for key, pct in [('Enter', '56'), ('ArrowLeft', '58'), ('Shift+ArrowRight', '50'), ('Home', '32'), ('End', '74'), ('Enter', '56')]:
        page.keyboard.press(key); expect(edge).to_have_attribute('aria-valuenow', pct)

    # ── Floating window: its view switch and its corner handle ──
    page.get_by_test_id('stage-detach-float-btn').click()
    window = page.get_by_test_id('floating-workspace-window')
    expect(window).to_be_visible()
    listed = page.get_by_test_id('float-tab-list')
    expect(listed).to_have_attribute('aria-selected', 'true')
    listed.focus()
    page.keyboard.press('Home')
    expect(page.get_by_test_id('float-tab-2d')).to_be_focused(); expect(page.get_by_test_id('float-tab-2d')).to_have_attribute('aria-selected', 'true')
    panel = page.locator('[id="float-view-panel"]')
    expect(panel).to_have_attribute('role', 'tabpanel'); expect(panel).to_have_attribute('aria-labelledby', 'float-view-tab-2d')
    page.keyboard.press('ArrowRight'); page.keyboard.press('ArrowRight')
    expect(listed).to_be_focused(); expect(listed).to_have_attribute('aria-selected', 'true')
    expect(page.get_by_test_id('office-directory-view')).to_be_visible()
    shots('floating')
    corner = page.get_by_test_id('float-resize-handle')
    corner.focus()
    page.keyboard.press('Enter')
    w0, h0 = int(corner.get_attribute('data-width')), int(corner.get_attribute('data-height'))
    for key, w, h in [('ArrowRight', w0 + 16, h0), ('ArrowDown', w0 + 16, h0 + 16), ('Shift+ArrowLeft', w0 - 48, h0 + 16),
                      ('Home', 480, 360), ('Enter', w0, h0)]:
        page.keyboard.press(key)
        expect(corner).to_have_attribute('data-width', str(w)); expect(corner).to_have_attribute('data-height', str(h))
    page.get_by_test_id('float-close-btn').click()
    expect(window).to_have_count(0)
    print('PASS tabs and handles: inspector, roster and task filters, floating view switch; docked edge and corner keys', flush=True)


def check_arrange_focus(page):
    """P1b, checklist item 23: 「布置办公室」 takes focus when it opens (from the keyboard, too) and hands it back to its
    toolbar button on Esc; without world routes there is no company furniture, so the grid map stays a picture, not a
    Tab stop. Picking a cell with the arrow keys and Enter needs placeable furniture, which this fixture kernel's world
    does not have; test/office3d/gridCursor.test.ts covers the cursor. Runs on the 3D view check_shop_entries_hidden left."""
    arrange = page.get_by_test_id('office3d-arrange-btn')
    if not arrange.count():  # the 3D view fell back to its list (no WebGL here): there is no 布置 button to check
        print('SKIP arrange focus: no 布置 button (3D view without WebGL)', flush=True)
        return
    arrange.focus(); page.keyboard.press('Enter')
    panel = page.get_by_test_id('office3d-arrange')
    expect(panel).to_be_visible()
    page.wait_for_function('() => document.querySelector("[data-testid=office3d-arrange]").contains(document.activeElement)')
    expect(page.get_by_test_id('office3d-arrange-map')).to_have_count(0)
    page.keyboard.press('Escape')
    expect(panel).to_have_count(0)
    expect(arrange).to_be_focused()
    print('PASS arrange: focus moves in on open and back to 布置 on Esc', flush=True)


def check_palette_world_names(browser, url, tmp, out):
    """P1 with the small world loaded (the page's own fake world, window.__AO_WORLD_FIXTURE__): the command palette names
    members by their world name, and a member profile opened from the palette hands focus back, when it closes, to the
    control that opened the palette (B12 had it land nowhere). Member names in the other entries (主控, 终端, @点名) need
    installed members, which this fixture kernel has none of; the unit tests cover those (test/dialog.test.ts)."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script('window.__AO_WORLD_FIXTURE__ = true;')
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        opener = page.get_by_test_id('rail-history-button')
        box = page.get_by_test_id('command-palette-input')
        opener.focus(); page.keyboard.press('Control+K')
        box.fill('资料')
        profiles = page.locator('[data-testid^="command-item-profile-"]')
        entry = profiles.filter(has_text='修改 Claude Code 的资料')  # no world name yet: the tool's name (P3c: spaced)
        expect(entry).to_have_count(1)
        entry.click()
        panel = page.get_by_test_id('member-profile-panel')
        expect(panel).to_be_visible()
        expect(page.get_by_role('dialog', name='快捷指令')).to_have_count(0)
        page.get_by_test_id('profile-display-name').fill('小克同学')
        page.get_by_test_id('member-profile-save').click()
        expect(page.get_by_test_id('member-profile-status')).to_have_text('已保存。')
        # The save button is disabled while saving, which drops focus to the page body (the panel's own
        # behaviour, components/world/**); put focus back in the panel before closing it with Esc.
        page.get_by_test_id('profile-display-name').focus()
        page.keyboard.press('Escape')
        expect(panel).to_have_count(0)
        expect(opener).to_be_focused()
        opener.focus(); page.keyboard.press('Control+K')
        box.fill('小克')
        expect(profiles.filter(has_text='修改小克同学的资料')).to_have_count(1)
        expect(profiles.filter(has_text='修改 Claude Code 的资料')).to_have_count(0)
        page.screenshot(path=str(out/'dialog-palette-world-names.png'))
        sups = page.locator('[data-testid^="command-item-sup-"]')
        for i in range(sups.count()):  # only if the kernel has installed members
            print('  supervisor entry', sups.nth(i).inner_text().split('\n')[0], flush=True)
        page.keyboard.press('Escape')
        expect(opener).to_be_focused()
        assert not errors, errors
        print('PASS palette with the world: members by their world name; profile from the palette returns focus to the opener', flush=True)
    finally:
        page.close()


def check_shop_entries_hidden(page):
    """B15, shop and wardrobe: this fixture kernel has no world routes, so the 3D toolbar has no 商店 or 换装 button,
    neither panel opens, the command palette has no 打开商店, 「布置办公室」 has no grid section for company furniture (the built-in pieces and the lamps stay),
    and there is no wallet to reach the shop from. Runs last, on the page check_profile_entries_hidden left in the 3D view."""
    view = page.get_by_test_id('office3d')
    expect(view).to_be_visible()
    for test_id in ('office3d-shop-btn', 'office3d-wardrobe-btn', 'shop-panel', 'wardrobe-panel', 'wallet-open-shop'):
        expect(page.get_by_test_id(test_id)).to_have_count(0)
    arrange = page.get_by_test_id('office3d-arrange-btn')
    if arrange.count():
        arrange.click()
        panel = page.get_by_test_id('office3d-arrange')
        expect(panel).to_be_visible()
        expect(panel.get_by_test_id('office3d-arrange-grid')).to_have_count(0)
        expect(panel.locator('input[type=checkbox]')).to_have_count(6)
        panel.get_by_role('button', name='关闭布置').click(); expect(panel).to_have_count(0)
    expect(page.get_by_role('dialog', name='商店')).to_have_count(0)
    # The command palette has no 打开商店 either.
    page.keyboard.press('Control+K')
    page.get_by_test_id('command-palette-input').fill('商店')
    page.wait_for_timeout(200)
    expect(page.get_by_test_id('command-item-open-shop')).to_have_count(0)
    page.keyboard.press('Escape')
    expect(page.get_by_test_id('command-palette-input')).to_have_count(0)
    print('PASS shop: no 商店 / 换装 entry and no grid furniture without world routes', flush=True)


def check_payroll_hidden(browser, url, tmp):
    """B16, payday feedback: this fixture kernel has no world routes, so no payroll toast, no screen-reader region
    for it, no first-expansion banner and no coin float over a head in the 3D office (stand-in team), and the console
    has nothing about the world or payroll beyond Chrome's own 404 note for the GET /api/world probe."""
    import re
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    console, page_errors = [], []
    page.on('console', lambda m: console.append((m.type, m.text, (m.location or {}).get('url', ''))))
    page.on('pageerror', lambda e: page_errors.append(format_page_error(e)))
    page.route('**/*', route_without_world(url))
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        page.wait_for_timeout(1500)  # any world request has settled by now
        expect(page.locator('header').first).to_be_visible()
        for test_id in ('payroll-toasts', 'payroll-toast', 'payroll-live', 'milestone-live', 'milestone-banner'):
            expect(page.get_by_test_id(test_id)).to_have_count(0)
        page.evaluate('() => { window.__AO_OFFICE3D_TEAM__ = 3; }')
        page.get_by_test_id('view-tab-3d').click()
        member = page.locator('[data-testid=office3d-member-key], [data-testid=office3d-fallback] button[data-member]').first
        member.wait_for(state='attached', timeout=20000)
        page.wait_for_timeout(500)
        expect(page.get_by_test_id('coin-floats')).to_have_count(0)
        expect(page.get_by_test_id('coin-float')).to_have_count(0)
        expect(page.get_by_test_id('payroll-toast')).to_have_count(0)
        worldish = re.compile(r'world|ledger|payroll|salary|milestone|小世界|薪水|发薪|扩建|金币', re.I)
        probe = re.compile(r'/api/world$')
        noisy = [c for c in console if c[0] in ('error', 'warning') and (worldish.search(c[1]) or worldish.search(c[2]))
                 and not (c[1].startswith('Failed to load resource') and probe.search(c[2].split('?')[0]))]
        assert not noisy, noisy
        assert not page_errors, page_errors
        print('PASS payroll hidden: no world routes, no payroll toast, banner or coin float, no world errors in the console', flush=True)
    finally:
        page.close()

def check_shop_escape_in_view(browser, url, tmp, out):
    """B15 review fix 3, with the page's own fake world (window.__AO_WORLD_FIXTURE__): with the shop or the wardrobe
    open, a click on another control of the 3D view (a zone button of its toolbar) moves focus out of the panel but not
    out of the view; Esc must still close the panel, and only the panel (the 3D view stays). The member card offers
    换装 (fix 13). Without WebGL the view falls back to its list and has no wardrobe; that part is skipped then."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script('window.__AO_WORLD_FIXTURE__ = true; window.__AO_OFFICE3D_TEAM__ = 3;')
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        page.get_by_test_id('view-tab-3d').click()
        view = page.get_by_test_id('office3d')
        expect(view).to_be_visible()
        shop_btn = page.get_by_test_id('office3d-shop-btn')
        expect(shop_btn).to_be_visible(timeout=20000)
        shop = page.get_by_test_id('shop-panel')
        shop_btn.click(); expect(shop).to_be_visible()
        zone = page.get_by_test_id('office3d-zone-desks')
        if zone.count():
            zone.click(); expect(zone).to_be_focused()
        else:  # no WebGL: the reset/zone buttons are not there; the toolbar's 商店 button is another control of the view
            shop_btn.focus()
        page.keyboard.press('Escape')
        expect(shop).to_have_count(0)
        expect(view).to_be_visible()
        wardrobe_btn = page.get_by_test_id('office3d-wardrobe-btn')
        if wardrobe_btn.count() and zone.count():
            member = page.locator('[data-testid=office3d-member-key]').first
            member.focus(); page.keyboard.press('Enter')
            card = page.get_by_test_id('office3d-card')
            expect(card).to_be_visible()
            expect(card.get_by_test_id('office3d-card-wardrobe')).to_be_visible()
            card.get_by_test_id('office3d-card-wardrobe').click()
            wardrobe = page.get_by_test_id('wardrobe-panel')
            expect(wardrobe).to_be_visible()
            page.get_by_test_id('office3d-zone-lounge').click()
            page.keyboard.press('Escape')
            expect(wardrobe).to_have_count(0)
            expect(view).to_be_visible()
            page.screenshot(path=str(out/'shop-escape-in-view.png'))
        else:
            print('SKIP wardrobe part of shop escape: 3D view without WebGL', flush=True)
        assert not errors, errors
        print('PASS shop escape: Esc closes the shop and the wardrobe with focus elsewhere in the 3D view; 换装 on the card', flush=True)
    finally:
        page.close()


def world_page(browser, url, tmp):
    """A page with the page's own fake world (window.__AO_WORLD_FIXTURE__) and a 3-person stand-in team, connected."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script('window.__AO_WORLD_FIXTURE__ = true; window.__AO_OFFICE3D_TEAM__ = 3;')
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
    page.locator('[data-kernel-status=connected]').wait_for()
    return page, errors


def check_world_dialogs(browser, url, tmp, out):
    """P1c: the wallet popover, the ledger drawer and the member profile panel are on the shared Dialog: role=dialog
    with aria-modal and a name, focus goes in, Tab and Shift+Tab stay inside, Esc closes it, and focus goes back to the
    control that opened it (the wallet button; for the profile, whatever opened the command palette). Screenshots:
    world-<name>-{light,dark}.png."""
    import re
    page, errors = world_page(browser, url, tmp)
    try:
        chip = page.get_by_test_id('wallet-chip')
        expect(chip).to_be_visible()
        cases = [
            ('wallet', 'wallet-popover', '公司金库', lambda: chip.click(), chip),
            ('ledger', 'ledger-drawer', '账本', lambda: (chip.click(), page.get_by_test_id('wallet-open-ledger').click()), chip),
        ]
        opener = page.get_by_test_id('rail-history-button')

        def open_profile():
            opener.focus(); page.keyboard.press('Control+K')
            page.get_by_test_id('command-palette-input').fill('资料')
            page.locator('[data-testid^="command-item-profile-"]').first.click()
        cases.append(('profile', 'member-profile-panel', '的资料', open_profile, opener))
        for name, test_id, title, open_it, back in cases:
            open_it()
            panel = page.get_by_test_id(test_id)
            expect(panel).to_be_visible()
            expect(panel).to_have_attribute('role', 'dialog'); expect(panel).to_have_attribute('aria-modal', 'true')
            expect(panel).to_have_accessible_name(re.compile(re.escape(title)))
            page.wait_for_function(f'() => document.querySelector("[data-testid={test_id}]").contains(document.activeElement)')
            tab_stays_inside(page, panel, name, 10)
            for scheme in ('light', 'dark'):
                page.emulate_media(color_scheme=scheme); page.wait_for_timeout(250)
                page.screenshot(path=str(out/f'world-{name}-{scheme}.png'))
            page.emulate_media(color_scheme='light')
            page.keyboard.press('Escape')
            expect(panel).to_have_count(0)
            expect(back).to_be_focused()
        assert not errors, errors
        print('PASS world dialogs: wallet, ledger and profile are dialogs; focus in, Tab stays, Esc, focus back', flush=True)
    finally:
        page.close()


def check_habit_on_card(browser, url, tmp, out):
    """U8, with the page's own fake world: the member's card shows the little habit and changes it, with the keyboard
    alone: one of the eight, own words (at most 20 characters, said before sending), and back to the default. The card
    stays open and Esc still closes it. Screenshots: habit-card-{light,dark}.png."""
    page, errors = world_page(browser, url, tmp)
    try:
        page.get_by_test_id('view-tab-3d').click()
        member = page.locator('[data-testid=office3d-member-key]').first
        member.wait_for(state='attached', timeout=20000)
        member.focus(); page.keyboard.press('Enter')
        card = page.get_by_test_id('office3d-card')
        expect(card).to_be_visible()
        now, edit, note = card.get_by_test_id('habit-now'), card.get_by_test_id('habit-edit'), card.get_by_test_id('habit-note')
        before = now.inner_text()
        expect(edit).to_have_attribute('aria-expanded', 'false')
        edit.focus(); page.keyboard.press('Enter')
        expect(edit).to_have_attribute('aria-expanded', 'true')
        choices = card.get_by_role('group', name='选一种').get_by_role('button')
        expect(choices).to_have_count(9)
        plants = choices.filter(has_text='绿植控')
        plants.focus(); page.keyboard.press('Enter')
        expect(now).to_have_text('绿植控'); expect(plants).to_have_attribute('aria-pressed', 'true')
        expect(note).to_have_attribute('role', 'status')
        field = card.get_by_test_id('habit-text')
        field.fill('字' * 21)
        expect(note).to_have_attribute('role', 'alert'); expect(field).to_have_attribute('aria-invalid', 'true')
        expect(card.get_by_role('button', name='保存')).to_be_disabled()
        field.fill('一到下午就想喝茶'); field.press('Enter')
        expect(now).to_have_text('一到下午就想喝茶')
        for scheme in ('light', 'dark'):
            page.emulate_media(color_scheme=scheme); page.wait_for_timeout(250)
            page.screenshot(path=str(out/f'habit-card-{scheme}.png'))
        page.emulate_media(color_scheme='light')
        choices.filter(has_text='默认').click()
        expect(now).to_have_text(before)
        page.keyboard.press('Escape')
        expect(card).to_have_count(0)
        assert not errors, errors
        print('PASS habit on the card: eight and own words, limit said before sending, default, keyboard, Esc', flush=True)
    finally:
        page.close()


def check_escape_layers(browser, url, tmp):
    """P1c: with the shop open in the 3D view, any layer opened on top of it (command palette, settings, wallet popover,
    ledger, history drawer, profile panel, the view's own 「?」 list) closes on the first Esc and leaves the shop open;
    the second Esc closes the shop and leaves the 3D view. Also with focus fallen to the page body (the same Esc that
    would otherwise close the whole workspace). Card, shop, wardrobe and arrange replace each other, so they never stack."""
    page, errors = world_page(browser, url, tmp)
    try:
        page.get_by_test_id('view-tab-3d').click()
        view = page.get_by_test_id('office3d')
        shop_btn = page.get_by_test_id('office3d-shop-btn')
        expect(shop_btn).to_be_visible(timeout=20000)
        shop = page.get_by_test_id('shop-panel')
        chip = page.get_by_test_id('wallet-chip')
        help_btn = page.get_by_test_id('office3d-shortcuts-btn')
        help_box = page.get_by_role('dialog', name='3D 办公室的快捷键')

        def open_profile():
            page.keyboard.press('Control+K')
            page.get_by_test_id('command-palette-input').fill('资料')
            page.locator('[data-testid^="command-item-profile-"]').first.click()
        tops = [
            ('palette', lambda: page.keyboard.press('Control+K'), page.get_by_test_id('global-command-palette')),
            ('settings', lambda: page.keyboard.press('Control+,'), page.get_by_test_id('settings-modal')),
            ('wallet', lambda: chip.click(), page.get_by_test_id('wallet-popover')),
            ('ledger', lambda: (chip.click(), page.get_by_test_id('wallet-open-ledger').click()), page.get_by_test_id('ledger-drawer')),
            ('history', lambda: page.get_by_test_id('rail-history-button').click(), page.get_by_test_id('history-drawer')),
            ('profile', open_profile, page.get_by_test_id('member-profile-panel')),
        ]
        if help_btn.count():
            tops.append(('help', lambda: (help_btn.focus(), page.keyboard.press('Enter')), help_box))
        else:
            print('SKIP 「?」 over the shop: no 3D toolbar shortcuts button here', flush=True)
        for blur in (False, True):
            for name, open_top, top in tops:
                if blur and name not in ('palette', 'profile', 'help'):
                    continue
                shop_btn.click(); expect(shop).to_be_visible()
                open_top(); expect(top).to_be_visible()
                if blur:
                    page.evaluate('() => document.activeElement && document.activeElement.blur()')
                page.keyboard.press('Escape')
                expect(top).to_have_count(0)
                expect(shop).to_be_visible()
                page.keyboard.press('Escape')
                expect(shop).to_have_count(0)
                expect(view).to_be_visible()
                print(f'  {name} over the shop{" (focus on the body)" if blur else ""}: Esc, Esc', flush=True)
        # The shop on top with focus outside the view (the message box, the wallet button): Esc closes the shop,
        # not the whole workspace with it.
        for spot in ('composer-textarea', 'wallet-chip'):
            shop_btn.click(); expect(shop).to_be_visible()
            page.get_by_test_id(spot).focus()
            page.keyboard.press('Escape')
            expect(shop).to_have_count(0)
            expect(view).to_be_visible()
        # The member card and the arrange panel: the wallet popover over them closes first (focus goes back to the
        # wallet button, outside the view), then the card or panel, and the view stays.
        member = page.locator('[data-testid=office3d-member-key]').first
        for name, open_under, under in [
            ('card', lambda: (member.focus(), page.keyboard.press('Enter')), page.get_by_test_id('office3d-card')),
            ('arrange', lambda: page.get_by_test_id('office3d-arrange-btn').click(), page.get_by_test_id('office3d-arrange')),
        ]:
            if name == 'card' and not member.count() or name == 'arrange' and not page.get_by_test_id('office3d-arrange-btn').count():
                print(f'SKIP wallet over the {name}: not in this 3D view (no WebGL)', flush=True)
                continue
            open_under(); expect(under).to_be_visible()
            chip.click(); expect(page.get_by_test_id('wallet-popover')).to_be_visible()
            page.keyboard.press('Escape')
            expect(page.get_by_test_id('wallet-popover')).to_have_count(0); expect(under).to_be_visible()
            expect(chip).to_be_focused()
            page.keyboard.press('Escape')
            expect(under).to_have_count(0); expect(view).to_be_visible()
            print(f'  wallet over the {name}: Esc, Esc', flush=True)
        # A dialog over a dialog: the command palette over the profile panel.
        open_profile()
        profile = page.get_by_test_id('member-profile-panel')
        expect(profile).to_be_visible()
        page.keyboard.press('Control+K')
        palette = page.get_by_test_id('global-command-palette')
        expect(palette).to_be_visible()
        page.keyboard.press('Escape'); expect(palette).to_have_count(0); expect(profile).to_be_visible()
        page.keyboard.press('Escape'); expect(profile).to_have_count(0); expect(view).to_be_visible()
        assert not errors, errors
        print('PASS escape layers: one Esc closes only the top layer over the shop, with focus inside or on the body', flush=True)
    finally:
        page.close()


def check_dialog_reopen_at_fade_end(browser, url, tmp):
    """TI2: reopening a shared Dialog on the last frame of its exit fade must always show it (and never duplicate it)."""
    page, errors = world_page(browser, url, tmp)
    reopen_js = """async ([testId, key]) => {
      const find = () => document.querySelector(`[data-testid="${testId}"]`);
      const panel = find();
      if (!panel) return { fired: false, reason: 'missing-before-close' };
      const fire = () => window.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey: true, bubbles: true, cancelable: true }));
      (document.activeElement || panel).dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      return await new Promise((resolve) => {
        let t0 = null;
        let done = false;
        let obs = null;
        const finish = (res) => {
          if (done) return;
          done = true;
          if (obs) obs.disconnect();
          resolve(res);
        };
        const attach = (el) => {
          const anims = el.getAnimations ? el.getAnimations() : [];
          const transformAtEnd = () => {
            const t = el.style.transform || '';
            return t === 'none' || t.includes('-8px') || t.includes('0.98');
          };
          let waapiDone = anims.length === 0;
          let fired = false;
          const tryFire = (source) => {
            if (fired || done || !waapiDone || !transformAtEnd()) return;
            fired = true;
            // Both WAAPI opacity animations and JS transform animation have finished;
            // fire in a microtask after framer-motion's onExit() queued setRenderedChildren([]),
            // and before React flushes that default-lane update in the next macrotask.
            queueMicrotask(() => queueMicrotask(() => {
              const inDom = !!find();
              fire();
              finish({ fired: true, mode: source, anims: anims.length, inDom, dt: Math.round(performance.now() - t0) });
            }));
          };
          obs = new MutationObserver(() => {
            if (!el.isConnected) {
              if (!fired) {
                fired = true;
                fire();
                finish({ fired: true, mode: 'mo-removed-fire', anims: anims.length, inDom: false, dt: Math.round(performance.now() - t0) });
              }
              return;
            }
            tryFire('mo-transform');
          });
          obs.observe(el, { attributes: true, attributeFilter: ['style'] });
          if (anims.length > 0) {
            let remaining = anims.length;
            const onOne = () => {
              remaining -= 1;
              if (remaining > 0) return;
              waapiDone = true;
              tryFire('waapi-finish');
            };
            const onCancel = () => {
              if (fired || done) return;
              fired = true;
              fire();
              finish({ fired: true, mode: 'waapi-cancel-fire', anims: anims.length, inDom: !!find(), dt: Math.round(performance.now() - t0) });
            };
            for (const a of anims) {
              if (a.playState === 'finished') {
                onOne();
              } else {
                a.addEventListener('finish', onOne, { once: true });
                a.addEventListener('cancel', onCancel, { once: true });
              }
            }
            return;
          }
          tryFire('no-waapi');
        };
        const step = () => {
          if (done) return;
          const el = find();
          if (!el || !el.isConnected) {
            if (t0 !== null) {
              fire();
              finish({ fired: true, mode: 'removed-then-fire', dt: Math.round(performance.now() - t0) });
            } else {
              finish({ fired: false, reason: 'removed-before-inert', dt: -1 });
            }
            return;
          }
          if (t0 === null) {
            if (el.inert) {
              t0 = performance.now();
              attach(el);
            }
            requestAnimationFrame(step);
            return;
          }
          if (performance.now() - t0 > 1000) {
            finish({ fired: false, reason: 'timeout', op: getComputedStyle(el).opacity, dt: Math.round(performance.now() - t0) });
            return;
          }
          requestAnimationFrame(step);
        };
        requestAnimationFrame(step);
      });
    }"""
    try:
        def run_series(name, test_id, shortcut, key, rounds):
            panel = page.get_by_test_id(test_id)
            missed = 0
            samples = []
            for i in range(rounds):
                page.keyboard.press(shortcut)
                expect(panel).to_be_visible()
                page.wait_for_function(
                    'id => { const el = document.querySelector(`[data-testid="${id}"]`); return !!el && !el.inert && parseFloat(getComputedStyle(el).opacity) >= 0.99; }',
                    arg=test_id,
                )
                info = page.evaluate(reopen_js, [test_id, key])
                # Drawn since: what is seen now is not the end of the old one.
                page.evaluate('() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))')
                try:
                    expect(panel).to_be_visible(timeout=2000)
                    expect(panel).to_have_count(1)
                    samples.append((i, True, info))
                    page.keyboard.press('Escape')
                    expect(panel).to_have_count(0)
                except AssertionError:
                    missed += 1
                    samples.append((i, False, info))
                    print(f'  MISS {name} #{i} info={info}', flush=True)
                    # Store still thinks open=true; toggle it back off so the next round starts clean.
                    if panel.count() == 0:
                        page.keyboard.press(shortcut)
                    if panel.count() > 0:
                        page.keyboard.press('Escape')
                    expect(panel).to_have_count(0)
            print(f'REOPEN_FADE_END {name}: rounds={rounds} missed={missed} first3={samples[:3]}', flush=True)
            assert missed == 0, f'{name} missed {missed}/{rounds} at fade end: {samples}'

        run_series('palette', 'global-command-palette', 'Control+K', 'k', 20)
        run_series('settings', 'settings-modal', 'Control+,', ',', 5)
        assert not errors, errors
        print('PASS dialog reopen at fade end: palette 20/20, settings 5/5', flush=True)
    finally:
        page.close()


def check_p3c_polish(browser, url, tmp, out):
    """P3c, at 1024×768 and 1440×900 with the page's own fake world. Screenshots: p3c-<scene>-<width>.png."""
    import re
    for width, height in ((1024, 768), (1440, 900)):
        page = browser.new_page(viewport={'width': width, 'height': height}, locale='zh-CN')
        page.set_default_timeout(15000)
        errors = []
        page.on('pageerror', lambda e: errors.append(format_page_error(e)))
        page.add_init_script('window.__AO_WORLD_FIXTURE__ = true; window.__AO_OFFICE3D_TEAM__ = 3;')
        page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
        try:
            page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
            page.locator('[data-kernel-status=connected]').wait_for()
            rect = lambda sel: page.evaluate('s => { const r = document.querySelector(s).getBoundingClientRect(); return [r.left, r.top, r.right, r.bottom]; }', sel)
            names = ['流程', '办公室', '名单', '分屏']
            # One name per view: the header's buttons, the window's tabs and the palette's entries.
            assert [page.get_by_test_id(f'view-tab-{k}').get_attribute('aria-label') for k in ('2d', '3d', 'list', 'split')] == names
            page.keyboard.press('Control+K')
            palette = page.get_by_test_id('global-command-palette')
            expect(palette).to_be_visible()
            for key, name in zip(('2d', '3d', 'list', 'split'), names):
                expect(page.get_by_test_id(f'command-item-view-{key}')).to_contain_text(f'看「{name}」')
            text = palette.inner_text()
            for word in ('ACTIVE', 'FLOAT', 'SPLIT', 'PANEL', 'THEME', 'RENAME', '指挥棒'):
                assert word not in text, word
            expect(page.get_by_test_id('command-palette-footer')).to_contain_text('Ctrl+K')
            page.screenshot(path=str(out/f'p3c-palette-{width}.png'))
            page.keyboard.press('Escape'); expect(palette).to_have_count(0)
            # The workspace window: the header's list view, a second click floats it; maximized it covers the workspace.
            page.get_by_test_id('view-tab-list').click(); page.get_by_test_id('view-tab-list').click()
            window = page.get_by_test_id('floating-workspace-window')
            expect(window).to_be_visible()
            assert [page.get_by_test_id(f'float-tab-{k}').inner_text().strip() for k in ('2d', '3d', 'list', 'split')] == names
            expect(window).to_have_attribute('aria-label', '工作台小窗：名单')
            # Wait for the left rail's width transition (docked->floating at 1440 re-expands it) before measuring.
            expected_rail_w = 260 if width >= 1280 else 52
            page.wait_for_function('w => Math.abs(document.querySelector("[data-testid=left-space-rail]").getBoundingClientRect().width - w) < 1', arg=expected_rail_w)
            still(page, '[data-testid=left-space-rail]', '[data-testid=floating-workspace-window]', 'main')
            rail = rect('[data-testid=left-space-rail]'); main = rect('main')
            box = rect('[data-testid=floating-workspace-window]')
            assert box[0] >= rail[2] and box[1] >= main[1], (box, rail, main)  # not over the rail, not over the top bar
            page.get_by_test_id('float-maximize-btn').click()
            expect(window).to_have_attribute('data-maximized', 'true')
            expect(window).to_have_attribute('aria-label', '工作台（铺满）：名单')
            still(page, '[data-testid=left-space-rail]', '[data-testid=floating-workspace-window]', 'main')
            rail = rect('[data-testid=left-space-rail]'); main = rect('main')
            box = rect('[data-testid=floating-workspace-window]')
            assert [round(v) for v in box] == [round(rail[2]), round(main[1]), round(main[2]), round(main[3])], (box, rail, main)
            page.screenshot(path=str(out/f'p3c-float-max-{width}.png'))
            page.get_by_test_id('float-close-btn').click(); expect(window).to_have_count(0)
            # Esc with nothing open on the workspace (no card, no panel): the app closes the workspace, as before P1c.
            page.get_by_test_id('view-tab-3d').click()
            docked = page.get_by_test_id('docked-workspace-panel')
            expect(page.get_by_test_id('office3d')).to_be_visible(timeout=20000)
            page.evaluate('() => document.activeElement && document.activeElement.blur()')
            page.keyboard.press('Escape')
            expect(docked).to_have_count(0)
            # A card opened and closed again leaves nothing on the stack: the next Esc closes the workspace.
            page.get_by_test_id('view-tab-3d').click()
            member = page.locator('[data-testid=office3d-member-key]').first
            if member.count():
                member.focus(); page.keyboard.press('Enter')
                card = page.get_by_test_id('office3d-card')
                expect(card).to_be_visible()
                page.keyboard.press('Escape'); expect(card).to_have_count(0); expect(docked).to_be_visible()
                page.keyboard.press('Escape'); expect(docked).to_have_count(0)
            else:
                print('SKIP card part of Esc with nothing open: 3D view without WebGL', flush=True)
                page.keyboard.press('Escape'); expect(docked).to_have_count(0)
            # Ledger rows: who, why, the member's take and the treasury's share, nothing cut off; the right number named.
            page.get_by_test_id('wallet-chip').click(); page.get_by_test_id('wallet-open-ledger').click()
            drawer = page.get_by_test_id('ledger-drawer')
            rows = page.get_by_test_id('ledger-row')
            expect(rows.first).to_be_visible()
            # The newest salary: the fake world also reaches milestones, whose bonus rows (金库得 …) are newer.
            first = rows.filter(has_text='到手').first
            expect(first.get_by_test_id('ledger-row-money')).to_contain_text('到手')
            expect(first.get_by_test_id('ledger-row-money')).to_contain_text('进金库')
            expect(first.get_by_test_id('ledger-row-amount')).to_contain_text('共计')
            assert re.search(r'到手 .*进金库 .*右边一栏是共计', first.get_attribute('aria-label')), first.get_attribute('aria-label')
            cut = first.evaluate('row => [...row.querySelectorAll("[data-testid=ledger-row-headline], [data-testid=ledger-row-money]")]'
                                 '.some(e => e.scrollWidth > e.clientWidth + 1 || e.scrollHeight > e.clientHeight + 1)')
            assert not cut, 'a ledger row is cut off'
            still(page, '[data-testid=ledger-drawer]')
            assert rect('[data-testid=ledger-drawer]')[1] == rect('main')[1]
            page.screenshot(path=str(out/f'p3c-ledger-{width}.png'))
            page.keyboard.press('Escape'); expect(drawer).to_have_count(0)
            # The profile panel starts below the top bar at every width; its title spaces a Latin name.
            page.keyboard.press('Control+K'); page.get_by_test_id('command-palette-input').fill('资料')
            page.locator('[data-testid^="command-item-profile-"]').first.click()
            panel = page.get_by_test_id('member-profile-panel')
            expect(panel).to_be_visible()
            expect(panel).to_have_accessible_name(re.compile(r'^修改 Claude Code 的资料$'))
            still(page, '[data-testid=member-profile-panel]')
            assert rect('[data-testid=member-profile-panel]')[1] == rect('main')[1], (rect('[data-testid=member-profile-panel]'), rect('main'))
            page.screenshot(path=str(out/f'p3c-profile-{width}.png'))
            page.keyboard.press('Escape'); expect(panel).to_have_count(0)
            assert not errors, errors
            print(f'PASS P3c at {width}: view names, palette, window bounds, Esc with nothing open, ledger rows, profile panel', flush=True)
        finally:
            page.close()


def check_world_sound(browser, url, tmp, out):
    """WU11: office sound defaults off with zero AudioContext created, preview creates one when enabled,
    closing the toggle closes the context, and subsequent purchases stay silent."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script("""
        window.__AO_WORLD_FIXTURE__ = true;
        window.__AO_OFFICE3D_TEAM__ = 3;
        window.__AO_AUDIO_LOG__ = { created: 0, closed: 0, oscillators: 0, sources: 0 };
        (function () {
          const Base = window.AudioContext || window.webkitAudioContext;
          if (!Base) return;
          class TrackedAudioContext extends Base {
            constructor(...args) {
              super(...args);
              window.__AO_AUDIO_LOG__.created += 1;
            }
            createOscillator(...args) {
              window.__AO_AUDIO_LOG__.oscillators += 1;
              return super.createOscillator(...args);
            }
            createBufferSource(...args) {
              window.__AO_AUDIO_LOG__.sources += 1;
              return super.createBufferSource(...args);
            }
            close(...args) {
              window.__AO_AUDIO_LOG__.closed += 1;
              return super.close(...args);
            }
          }
          window.AudioContext = TrackedAudioContext;
          window.webkitAudioContext = TrackedAudioContext;
        })();
    """)
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    try:
        page.goto(url, wait_until='domcontentloaded')
        connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()

        def audio_log():
            return page.evaluate('() => window.__AO_AUDIO_LOG__')

        def buy_item(tab_id, item_id):
            if page.get_by_test_id('shop-panel').count() == 0:
                page.get_by_test_id('office3d-shop-btn').click()
                expect(page.get_by_test_id('shop-panel')).to_be_visible()
            page.get_by_test_id(f'shop-tab-{tab_id}').click()
            item = page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')
            expect(item).to_be_visible()
            item.get_by_test_id('shop-buy').click()
            expect(item.get_by_test_id('shop-confirm')).to_be_visible()
            item.get_by_test_id('shop-confirm-buy').click()
            expect(item.get_by_test_id('shop-result')).to_be_visible()

        page.get_by_test_id('view-tab-3d').click()
        expect(page.get_by_test_id('office3d-shop-btn')).to_be_visible()
        buy_item('furniture', 'furniture.plant')
        assert audio_log()['created'] == 0, audio_log()

        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-worldOffice').click()
        toggle = page.get_by_test_id('world-sound-toggle')
        volume = page.get_by_test_id('world-sound-volume')
        preview = page.get_by_test_id('world-sound-preview')
        expect(toggle).to_be_visible()
        expect(toggle).not_to_be_checked()
        expect(volume).to_be_disabled()
        expect(preview).to_be_disabled()

        toggle.click()
        expect(toggle).to_be_checked()
        expect(volume).to_be_enabled()
        expect(preview).to_be_enabled()
        saved = page.evaluate("() => JSON.parse(localStorage.getItem('ao.world.sound') || 'null')")
        assert saved and saved.get('on') is True, saved

        page.emulate_media(color_scheme='light')
        page.wait_for_timeout(150)
        page.screenshot(path=str(out / 'world-sound-settings-light.png'))
        page.emulate_media(color_scheme='dark')
        page.wait_for_timeout(300)
        page.screenshot(path=str(out / 'world-sound-settings-dark.png'))
        page.emulate_media(color_scheme='light')

        preview.click()
        page.wait_for_function(
            '() => window.__AO_AUDIO_LOG__.created === 1 && window.__AO_AUDIO_LOG__.oscillators >= 1',
            timeout=2000,
        )

        page.keyboard.press('Escape')
        expect(toggle).to_have_count(0)

        buy_item('apparel', 'apparel.head.cap-blue')
        page.wait_for_timeout(1000)
        assert audio_log()['created'] == 1, audio_log()

        page.keyboard.press('Control+,')
        page.get_by_test_id('settings-tab-worldOffice').click()
        expect(toggle).to_be_checked()
        toggle.click()
        expect(toggle).not_to_be_checked()
        page.wait_for_function('() => window.__AO_AUDIO_LOG__.closed >= 1')

        page.keyboard.press('Escape')
        expect(toggle).to_have_count(0)

        buy_item('apparel', 'apparel.desk.cactus')
        assert audio_log()['created'] == 1, audio_log()
        assert not errors, errors
        print('PASS world sound: default off (0 AudioContext), preview synthesizes, toggle off closes', flush=True)
    finally:
        page.close()


def check_shop_by_keyboard(browser, url, tmp, out):
    """SW-G: without touching the mouse once the shop is open: 「/」 to the search, ↓ to the goods, Enter to buy and to
    confirm, the result, back to the item; the wallet goes down by the price once; the wide shop keeps the search and the
    item; Tab never leaves the panel; Esc in the search closes only the shop."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script('window.__AO_WORLD_FIXTURE__ = true; window.__AO_OFFICE3D_TEAM__ = 3;')
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        page.get_by_test_id('view-tab-3d').click()
        page.get_by_test_id('office3d-shop-btn').click()
        shop = page.get_by_test_id('shop-panel')
        expect(shop).to_be_visible()
        press = page.keyboard.press

        def focused(attr):
            return page.evaluate('a => document.activeElement.getAttribute(a)', attr)

        def coins():
            return int(re.search(r'：([\d,]+)', page.get_by_test_id('shop-balance').inner_text()).group(1).replace(',', ''))

        before = coins()
        press('/')
        expect(page.get_by_test_id('shop-search')).to_be_focused()
        page.keyboard.type('棒球帽')
        expect(page.get_by_test_id('shop-item')).to_have_count(1)
        press('ArrowDown')
        expect(page.locator(':focus')).to_have_attribute('data-item-id', 'apparel.head.cap-blue')
        assert focused('aria-label') == '蓝色棒球帽，头饰，60 金币，成员钱包付，可以买', focused('aria-label')
        press('Enter')
        expect(page.get_by_test_id('shop-confirm-cancel')).to_be_focused()  # never by itself on a button that spends
        press('ArrowDown')  # no list key while the confirmation is asked
        expect(page.get_by_test_id('shop-confirm-cancel')).to_be_focused()
        press('Enter')
        expect(page.get_by_test_id('shop-confirm')).to_have_count(0)
        assert coins() == before, (before, coins())
        press('Enter')
        expect(page.get_by_test_id('shop-confirm-cancel')).to_be_focused()
        press('Tab')
        expect(page.get_by_test_id('shop-confirm-buy')).to_be_focused()
        press('Enter')
        expect(page.get_by_test_id('shop-result')).to_be_visible()
        expect(page.get_by_test_id('shop-result-ok')).to_be_focused()
        assert coins() == before - 60, (before, coins())
        press('Enter')
        expect(page.get_by_test_id('shop-result')).to_have_count(0)
        expect(page.locator(':focus')).to_have_attribute('data-item-id', 'apparel.head.cap-blue')
        assert '已拥有' in focused('aria-label'), focused('aria-label')
        press('Enter')  # theirs already: nothing to buy
        expect(page.get_by_test_id('shop-confirm')).to_have_count(0)
        # Spread out: the search and what it found stay.
        widen = page.get_by_test_id('shop-widen')
        if widen.count():
            widen.focus(); press('Enter')
            expect(widen).to_have_attribute('aria-pressed', 'true')
            expect(widen).to_be_focused()
            expect(page.get_by_test_id('shop-search')).to_have_value('棒球帽')
            expect(page.get_by_test_id('shop-item')).to_have_count(1)
        for key in ('Tab', 'Shift+Tab'):
            for _ in range(30):
                press(key)
                assert page.evaluate("() => !!document.activeElement.closest('[data-testid=shop-panel]')"), key + ' left the shop'
        page.screenshot(path=str(out/'shop-by-keyboard.png'))
        page.get_by_test_id('shop-search').focus()
        press('Escape')
        expect(shop).to_have_count(0)
        expect(page.get_by_test_id('office3d')).to_be_visible()
        assert not errors, errors
        print('PASS shop by keyboard: search, buy, confirm, back to the item; one charge; wide keeps the search; Tab stays, Esc closes', flush=True)
    finally:
        page.close()


def check_world_idle_60s(browser, url, tmp, out):
    """T1: leave the 3D office completely untouched for 60 seconds and verify observable scene state
    (gestures log, member/pet screen positions, bubbles/moods) genuinely changes over that real 60 s span."""
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    errors = []
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.add_init_script("""
        window.__AO_WORLD_FIXTURE__ = true;
        window.__AO_OFFICE3D_TEAM__ = 20;
        window.__AO_OFFICE3D_PETS__ = ['orange-cat', 'corgi', 'shiba', 'tuxedo-cat'];
        window.__AO_OFFICE3D_GESTURE_LOG__ = [];
    """)
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    snapshot_js = """() => {
        const stats = window.__AO_OFFICE3D_STATS__;
        const tags = {};
        for (const el of document.querySelectorAll('[data-testid=desk-tag]')) {
            tags[el.dataset.member] = el.style.transform || '';
        }
        const boxes = {};
        if (stats && typeof stats.personBox === 'function') {
            for (const key of document.querySelectorAll('[data-testid=office3d-member-key]')) {
                const id = key.dataset.member;
                const b = stats.personBox(id);
                if (b) boxes[id] = [Math.round(b.left), Math.round(b.top), Math.round(b.right), Math.round(b.bottom)];
            }
        }
        const moods = [...document.querySelectorAll('[data-testid=office3d-mood]')]
            .map(el => [el.dataset.member, el.dataset.mood]);
        const bubbles = [...document.querySelectorAll('[data-testid=office3d-bubble]')]
            .map(el => [el.dataset.member, el.dataset.kind, el.textContent]);
        const gestures = (window.__AO_OFFICE3D_GESTURE_LOG__ || []).length;
        return { tags, boxes, moods, bubbles, gestures };
    }"""
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        page.get_by_test_id('view-tab-3d').click()
        expect(page.get_by_test_id('office3d')).to_be_visible()
        if page.get_by_test_id('office3d-fallback').count():
            print('SKIP world idle 60s: 3D view without WebGL', flush=True)
            return
        page.locator('[data-testid=office3d] canvas').first.wait_for(state='visible', timeout=20000)
        page.locator('[data-testid=desk-tag]').first.wait_for(state='attached', timeout=20000)
        expect(page.get_by_test_id('office3d-pet-key')).to_have_count(4, timeout=20000)
        page.wait_for_function('() => !!window.__AO_OFFICE3D_STATS__?.personBox', timeout=20000)
        before = page.evaluate(snapshot_js)
        page.screenshot(path=str(out / 'idle-60s-before.png'))
        # T1 requirement: 60 seconds of untouched real time is the scenario duration itself, not a race condition.
        page.wait_for_timeout(60_000)
        after = page.evaluate(snapshot_js)
        page.screenshot(path=str(out / 'idle-60s-after.png'))
        moved_tags = [m for m, tr in after['tags'].items() if before['tags'].get(m) != tr]
        moved_boxes = [m for m, b in after['boxes'].items() if before['boxes'].get(m) != b]
        new_gestures = after['gestures'] - before['gestures']
        changed = bool(moved_tags or moved_boxes or new_gestures > 0 or after['moods'] != before['moods'] or after['bubbles'] != before['bubbles'])
        assert changed, {'before': before, 'after': after}
        assert not errors, errors
        print(f'PASS world idle 60s: moved_tags={len(moved_tags)}, moved_boxes={len(moved_boxes)}, new_gestures={new_gestures}', flush=True)
    finally:
        page.close()


def check_world_restart_persistence(browser, out):
    """T1: on a real Rust kernel (no world mock), buy furniture + decor, place the furniture, apply the decor,
    edit a member profile, stop the kernel, restart it on the same data directory, reconnect and verify
    everything and the exact coin balance persisted."""
    with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as restart_tmp:
        env = fixture_env(restart_tmp)
        saved = {}
        for turn in range(2):
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            scenario = 'WORLD_RESTART' if turn else 'WORLD_FUNDED'
            proc = subprocess.Popen(
                [shutil.which('node'), '--experimental-strip-types',
                 'scripts/delivery-fixture.mts', str(port), scenario, STOP_ON_STDIN],
                cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
            )
            page = None
            try:
                assert any(line.startswith('AF_READY') for line in proc.stdout), f'fixture {scenario} did not start'
                url = f'http://127.0.0.1:{port}/'
                page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
                page.set_default_timeout(15000)
                errors = []
                page.on('pageerror', lambda e: errors.append(format_page_error(e)))
                page.route('**/*', lambda r: r.continue_() if r.request.url.startswith(url) else r.abort())
                page.goto(url, wait_until='domcontentloaded')
                connect(page, restart_tmp)
                page.locator('[data-kernel-status=connected]').wait_for()
                token = (Path(restart_tmp) / 'fixture-session').read_text()

                def world_snapshot():
                    res = page.request.fetch(url + 'api/world', method='GET', max_redirects=0,
                                             headers={'Authorization': 'Bearer ' + token})
                    assert res.ok, (res.status, res.text())
                    return res.json()

                if turn == 0:
                    initial = world_snapshot()
                    assert initial['balances']['treasury'] == 2000, initial['balances']
                    page.get_by_test_id('view-tab-3d').click()
                    expect(page.get_by_test_id('office3d-shop-btn')).to_be_visible(timeout=20000)
                    page.get_by_test_id('office3d-shop-btn').click()
                    expect(page.get_by_test_id('shop-panel')).to_be_visible()

                    # 1. Buy one furniture item and one decor item through the real UI.
                    for tab, item_id in (('furniture', 'furniture.plant-small'), ('decor', 'decor.floor.tile')):
                        page.get_by_test_id(f'shop-tab-{tab}').click()
                        row = page.locator(f'[data-testid=shop-item][data-item-id="{item_id}"]')
                        expect(row).to_be_visible()
                        row.get_by_test_id('shop-buy').click()
                        expect(row.get_by_test_id('shop-confirm')).to_be_visible()
                        row.get_by_test_id('shop-confirm-buy').click()
                        expect(row.get_by_test_id('shop-result')).to_be_visible()
                        row.get_by_test_id('shop-result-ok').click()
                        expect(row.get_by_test_id('shop-result')).to_have_count(0)
                    page.get_by_role('button', name='关闭商店').click()
                    expect(page.get_by_test_id('shop-panel')).to_have_count(0)

                    # 2. Place the bought furniture and apply the bought floor decor.
                    page.get_by_test_id('office3d-arrange-btn').click()
                    arrange = page.get_by_test_id('office3d-arrange')
                    expect(arrange).to_be_visible()
                    piece = arrange.get_by_test_id('office3d-arrange-piece').first
                    piece.get_by_role('button', name='摆上', exact=True).click()
                    expect(piece).to_have_attribute('data-state', 'placed')
                    arrange.get_by_role('tab', name='装修').click()
                    tile = page.get_by_test_id('office3d-decor-floor').locator('[data-decor-item="decor.floor.tile"]')
                    tile.click()
                    expect(tile).to_have_attribute('aria-pressed', 'true')
                    page.get_by_role('button', name='关闭布置').click()
                    expect(arrange).to_have_count(0)

                    # 3. Edit a member's profile (displayName + catchphrase).
                    page.keyboard.press('Control+K')
                    page.get_by_test_id('command-palette-input').fill('资料')
                    page.locator('[data-testid^="command-item-profile-"]').filter(has_text='Claude Code').click()
                    expect(page.get_by_test_id('member-profile-panel')).to_be_visible()
                    page.get_by_test_id('profile-display-name').fill('重启不丢同学')
                    page.get_by_test_id('profile-catchphrase').fill('重启之后我还在')
                    page.get_by_test_id('member-profile-save').click()
                    expect(page.get_by_test_id('member-profile-status')).to_have_text('已保存。')
                    page.get_by_role('button', name='关闭成员资料').click()
                    expect(page.get_by_test_id('member-profile-panel')).to_have_count(0)

                    snap = world_snapshot()
                    saved['treasury'] = snap['balances']['treasury']
                    assert 0 < saved['treasury'] < 2000, snap['balances']
                    saved['owned'] = sorted(o['itemId'] for o in snap['inventory'])
                    assert 'furniture.plant-small' in saved['owned'] and 'decor.floor.tile' in saved['owned'], saved['owned']
                    saved['placements'] = [(p['ownedId'], p['itemId'], p['col'], p['row'], p['rotation']) for p in snap['layout']['placements']]
                    assert len(saved['placements']) == 1, saved['placements']
                    saved['floor_decor'] = snap['layout']['decor'].get('floor', {}).get('itemId')
                    assert saved['floor_decor'] == 'decor.floor.tile', snap['layout']['decor']
                    claude = next(m for m in snap['members'] if m['agentId'] == 'claude')
                    assert claude['displayName'] == '重启不丢同学' and claude['catchphrase'] == '重启之后我还在', claude
                    page.screenshot(path=str(out / 'world-restart-before.png'))
                else:
                    snap = world_snapshot()
                    assert snap['balances']['treasury'] == saved['treasury'], (snap['balances'], saved)
                    assert sorted(o['itemId'] for o in snap['inventory']) == saved['owned'], (snap['inventory'], saved)
                    got_placements = [(p['ownedId'], p['itemId'], p['col'], p['row'], p['rotation']) for p in snap['layout']['placements']]
                    assert got_placements == saved['placements'], (got_placements, saved['placements'])
                    assert snap['layout']['decor'].get('floor', {}).get('itemId') == saved['floor_decor'], snap['layout']['decor']
                    claude = next(m for m in snap['members'] if m['agentId'] == 'claude')
                    assert claude['displayName'] == '重启不丢同学' and claude['catchphrase'] == '重启之后我还在', claude

                    # Verify through the real UI after reconnect as well.
                    page.get_by_test_id('wallet-chip').click()
                    expect(page.get_by_test_id('wallet-treasury')).to_contain_text(f"{saved['treasury']:,}")
                    page.keyboard.press('Escape')

                    page.get_by_test_id('view-tab-3d').click()
                    expect(page.get_by_test_id('office3d-arrange-btn')).to_be_visible(timeout=20000)
                    page.get_by_test_id('office3d-arrange-btn').click()
                    arrange = page.get_by_test_id('office3d-arrange')
                    expect(arrange.get_by_text('摆着的 1 件')).to_be_visible()
                    arrange.get_by_role('tab', name='装修').click()
                    tile = page.get_by_test_id('office3d-decor-floor').locator('[data-decor-item="decor.floor.tile"]')
                    expect(tile).to_have_attribute('aria-pressed', 'true')
                    page.get_by_role('button', name='关闭布置').click()

                    page.keyboard.press('Control+K')
                    page.get_by_test_id('command-palette-input').fill('重启不丢同学')
                    page.locator('[data-testid^="command-item-profile-"]').filter(has_text='重启不丢同学').click()
                    expect(page.get_by_test_id('profile-display-name')).to_have_value('重启不丢同学')
                    expect(page.get_by_test_id('profile-catchphrase')).to_have_value('重启之后我还在')
                    page.screenshot(path=str(out / 'world-restart-after.png'))
                    page.get_by_role('button', name='关闭成员资料').click()
                    print(f"PASS world restart persistence: treasury={saved['treasury']}, placement={saved['placements'][0][1:]}, decor={saved['floor_decor']}, profile kept across real kernel restart", flush=True)
                assert not errors, errors
            finally:
                if page:
                    page.close()
                stop_fixture(proc, restart_tmp, timeout=15)
                (Path(restart_tmp) / 'fixture-session').unlink(missing_ok=True)


with tempfile.TemporaryDirectory(prefix='af-browser-', dir='/tmp') as tmp, sync_playwright() as api:
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}/'
    proc = subprocess.Popen([shutil.which('node'), '--experimental-strip-types',
                             'scripts/delivery-fixture.mts', str(port), 'EMPTY', STOP_ON_STDIN], cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                            env=fixture_env(tmp))
    browser = slowed(api.chromium.launch(channel='chrome', headless=True, args=['--disable-background-networking']))
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(12000)
    errors, patches, held, console_errors, world_calls = [], [], [], [], []
    hold = {'on': False}
    page.on('pageerror', lambda e: errors.append(format_page_error(e)))
    page.on('console', lambda m: console_errors.append((m.text, (m.location or {}).get('url', ''))) if m.type in ('error', 'warning') else None)

    def local(route):
        req = route.request
        if not req.url.startswith(url):
            return route.abort()
        if '/api/world' in req.url:
            world_calls.append(req.method + ' ' + req.url[len(url) - 1:])
            if SIMULATE_NO_WORLD:
                return fulfill_no_world(route)
        if req.method == 'PATCH' and '/api/sessions/' in req.url:
            patches.append(json.loads(req.post_data or '{}'))
            if hold['on']:
                held.append(route); return
        route.continue_()
    page.route('**/*', local)

    try:
        assert any(line.startswith('AF_READY') for line in proc.stdout)
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        token = (Path(tmp)/'fixture-session').read_text()

        def kernel(method, path, data=None):
            res = page.request.fetch(url + path.lstrip('/'), method=method, max_redirects=0,
                                     headers={'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'},
                                     data=json.dumps(data) if data is not None else None)
            assert res.ok, (method, path, res.status, res.text())
            return res.json()

        def saved_title(sid):
            return kernel('GET', '/api/sessions/' + sid)['session']['session']['title']

        def saves(sid, want):
            """The kernel has this title, as soon as the page's request got there: the page shows it before that."""
            wait_until(page, lambda: saved_title(sid) == want, ('the kernel does not have the title', want, sid))

        # ── 0. World name (B13) on a kernel without world routes: the world UI stays out of sight, quietly ──
        wait_until(page, lambda: world_calls, 'the page did not ask for the world')
        world_name = page.get_by_test_id('topbar-world-name')
        expect(world_name).to_have_text('AgentFlagship')
        expect(world_name).to_have_attribute('data-source', 'fallback')
        expect(world_name).to_be_visible()
        assert world_calls == ['GET /api/world'], world_calls  # asked once at start, no retries, nothing else
        welcome = page.get_by_test_id('welcome-heading')
        if welcome.count():
            expect(welcome).to_have_text('想让团队做什么？')
        page.keyboard.press('Control+,')
        expect(page.get_by_test_id('settings-tab-cli')).to_be_visible()
        expect(page.get_by_test_id('settings-tab-worldOffice')).to_have_count(0)
        expect(page.locator('nav').get_by_text('小世界', exact=True)).to_have_count(0)
        page.screenshot(path=str(out/'world-name-unavailable-settings.png'))
        page.keyboard.press('Escape')
        expect(page.get_by_test_id('settings-tab-cli')).to_have_count(0)
        # The only console line allowed about the world is Chrome's own note on the 404 it was answered with.
        world_noise = [(t, u) for t, u in console_errors
                       if ('world' in (t + u).lower() or '小世界' in t)
                       and not (t.startswith('Failed to load resource') and u.endswith('/api/world'))]
        assert not world_noise, world_noise
        assert len([1 for t, u in console_errors if u.endswith('/api/world')]) <= 1, console_errors
        print('PASS world name: fallback in the top bar, no 小世界 settings group, one quiet request', flush=True)

        header = page.get_by_test_id('conversation-header')
        title = page.get_by_test_id('conversation-title')
        status = page.get_by_test_id('session-rename-status')
        banner = page.get_by_role('alert').filter(has_text='修改对话标题失败')
        active = kernel('GET', '/api/bootstrap')['activeSession']['session']['id']
        side = [kernel('POST', '/api/sessions', {'title': t})['session']['session']['id'] for t in ('后台对话甲', '后台对话乙')]
        rail_row = lambda sid: page.locator(f'[data-testid=left-space-rail] li[data-session-id="{sid}"]')
        expect(rail_row(side[0])).to_contain_text('后台对话甲')
        expect(rail_row(side[1])).to_contain_text('后台对话乙')

        def wait_held():
            # The route handler runs while Playwright waits; give the held PATCH up to 5 s to arrive.
            for _ in range(100):
                if held: return
                page.wait_for_timeout(50)
            raise AssertionError('the PATCH was not sent')

        def header_editor():
            box = page.get_by_test_id('session-title-input-header')
            expect(box).to_be_focused()
            return box

        # ── 1. Conversation header: pencil button (keyboard-reachable), Enter saves, trimmed ──
        title.hover()
        page.get_by_test_id('session-rename-header').click()
        box = header_editor()
        assert '新标题' in box.get_attribute('aria-label')
        box.fill('  标题栏改的名字  ')
        page.screenshot(path=str(out/'rename-inline-header.png'))
        box.press('Enter')
        expect(title).to_have_text('标题栏改的名字')
        expect(status).to_have_text('已改名为「标题栏改的名字」')
        assert saved_title(active) == '标题栏改的名字'
        expect(page.locator('#session-rename-header')).to_be_focused()

        # Double-click opens it too; Esc cancels and sends nothing.
        sent = len(patches)
        title.dblclick()
        box = header_editor()
        box.fill('不要的标题')
        box.press('Escape')
        expect(title).to_have_text('标题栏改的名字')
        expect(page.locator('#session-rename-header')).to_be_focused()
        assert len(patches) == sent

        # The page refuses bad titles before sending; the editor stays open with the reason.
        page.get_by_test_id('session-rename-header').click()
        box = header_editor()
        hint = page.get_by_test_id('session-title-hint-header')
        for value, reason in [('', '不能是空的'), ('   ', '不能是空的'), ('字' * 101, '最多 100 个字，现在是 101 个'),
                              ('上一行\t下一行', '控制字符'), ('响铃\x07字符', '控制字符')]:
            # (A text input drops line breaks by itself, so newlines are only covered by the unit tests.)
            box.evaluate('(el, v) => { const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;'
                         ' set.call(el, v); el.dispatchEvent(new Event("input", { bubbles: true })); }', value)
            box.press('Enter')
            expect(hint).to_contain_text(reason)
            expect(box).to_have_attribute('aria-invalid', 'true')
            expect(box).to_be_visible()
        assert len(patches) == sent, patches[sent:]
        # Exactly 100 characters, counted as code points (an emoji is one character), is accepted.
        hundred = '😀' + '字' * 99
        box.fill(hundred)
        expect(box).not_to_have_attribute('aria-invalid', 'true')
        box.press('Enter')
        expect(title).to_have_text(hundred)
        saves(active, hundred)

        # Blur: an empty box restores the name; a filled one saves.
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('')
        page.get_by_test_id('rail-history-button').focus()
        expect(title).to_have_text(hundred)
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('失焦也保存')
        page.get_by_test_id('rail-history-button').focus()
        expect(title).to_have_text('失焦也保存')
        saves(active, '失焦也保存')

        # ── Kernel says 400: optimistic title first, then rolled back with a reason ──
        hold['on'] = True
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('内核不收的标题'); box.press('Enter')
        expect(title).to_have_text('内核不收的标题')  # optimistic
        wait_held()
        held.pop().fulfill(status=400, content_type='application/json',
                           body=json.dumps({'error': '会话标题不合规', 'code': 'INVALID_SESSION'}))
        expect(title).to_have_text('失焦也保存')
        expect(banner).to_contain_text('修改对话标题失败：会话标题不合规')
        expect(page.get_by_test_id('error-banner-hint')).to_contain_text('标题已恢复为「失焦也保存」')
        assert saved_title(active) == '失焦也保存'

        # ── A push for the same session while the rename is in flight keeps the new title ──
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('推送冲不掉'); box.press('Enter')
        wait_held()
        kernel('PATCH', '/api/sessions/' + active, {'requirePlanApproval': False})  # pushes SESSION_UPDATED with the old title
        page.wait_for_timeout(400)
        expect(title).to_have_text('推送冲不掉')
        hold['on'] = False
        held.pop().continue_()
        expect(status).to_have_text('已改名为「推送冲不掉」')
        expect(title).to_have_text('推送冲不掉')
        assert saved_title(active) == '推送冲不掉'

        # ── Renamed in another window: follows here, but does not clobber what is being typed ──
        kernel('PATCH', '/api/sessions/' + active, {'title': '别的窗口改的'})
        expect(title).to_have_text('别的窗口改的')
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('正在输入的字')
        kernel('PATCH', '/api/sessions/' + active, {'title': '又在别处改了'})
        page.wait_for_timeout(400)
        expect(box).to_have_value('正在输入的字')
        box.press('Escape')
        expect(title).to_have_text('又在别处改了')

        # ── 2. Left rail: pencil, F2 and right-click, on a session that is not the open one ──
        row = rail_row(side[0])
        row.hover()
        row.get_by_test_id('session-rename-rail').click()
        box = page.get_by_test_id('session-title-input-rail'); expect(box).to_be_focused()
        box.fill('左栏改的'); box.press('Enter')
        expect(row).to_contain_text('左栏改的')
        saves(side[0], '左栏改的')
        expect(title).to_have_text('又在别处改了')  # the open conversation is untouched
        # Enter hands focus back to the row's pencil (next animation frame); wait for that before moving it.
        expect(page.locator('#session-rename-rail-' + side[0])).to_be_focused()
        row.get_by_role('button').first.focus()
        expect(row.get_by_role('button').first).to_be_focused()
        page.keyboard.press('F2')
        box = page.get_by_test_id('session-title-input-rail'); expect(box).to_be_focused()
        box.press('Escape')
        expect(page.locator('#session-rename-rail-' + side[0])).to_be_focused()
        rail_row(side[1]).click(button='right')
        box = page.get_by_test_id('session-title-input-rail'); expect(box).to_be_focused()
        expect(box).to_have_value('后台对话乙')
        box.press('Escape')

        # ── 3. History drawer row ──
        page.get_by_test_id('rail-history-button').click()
        drawer_row = page.locator(f'aside div[data-session-id="{side[1]}"]')
        drawer_row.hover()
        drawer_row.get_by_test_id('session-rename-drawer').click()
        box = page.get_by_test_id('session-title-input-drawer'); expect(box).to_be_focused()
        box.fill('抽屉改的')
        page.screenshot(path=str(out/'rename-inline-drawer.png'))
        box.press('Enter')
        expect(drawer_row).to_contain_text('抽屉改的')
        expect(rail_row(side[1])).to_contain_text('抽屉改的')
        saves(side[1], '抽屉改的')
        expect(title).to_have_text('又在别处改了')  # renaming in the drawer did not switch conversations
        page.get_by_role('button', name='关闭历史抽屉').click()

        # ── 4. Command palette: 「重命名当前对话」 opens the header editor ──
        page.keyboard.press('Control+K')
        page.get_by_test_id('command-palette-input').fill('重命名')
        expect(page.get_by_test_id('command-item-rename-session')).to_be_visible()
        page.keyboard.press('Enter')
        box = header_editor()
        expect(box).to_have_value('又在别处改了')
        box.fill(LONG); box.press('Enter')
        expect(title).to_have_text(LONG)
        saves(active, LONG)
        kernel('PATCH', '/api/sessions/' + side[0], {'title': LONG + '甲'})
        expect(rail_row(side[0])).to_contain_text(LONG[:10])

        # ── Long titles truncate without breaking the header or the rail ──
        def check_layout(tag):
            geo = page.evaluate('''([active, other]) => {
              const h = document.querySelector('[data-testid=conversation-header]');
              const t = document.querySelector('[data-testid=conversation-title] button');
              const row = document.querySelector(`[data-testid=left-space-rail] li[data-session-id="${other}"] button`);
              const r = (el) => el && el.getBoundingClientRect();
              return { headerH: r(h).height, headerOverflow: h.scrollWidth - h.clientWidth, titleClipped: t.scrollWidth > t.clientWidth,
                       titleRight: r(t).right, headerRight: r(h).right, rowH: row ? r(row).height : null,
                       rowOverflow: row ? row.scrollWidth - row.clientWidth : null, docOverflow: document.documentElement.scrollWidth - innerWidth };
            }''', [active, side[0]])
            print('LAYOUT', tag, geo, flush=True)
            assert abs(geo['headerH'] - 48) < 0.5 and geo['headerOverflow'] <= 1 and geo['titleRight'] <= geo['headerRight'], (tag, geo)
            if tag != '1920':  # at 1920 the 84-character title fits whole
                assert geo['titleClipped'], (tag, geo)
            assert geo['docOverflow'] <= 0, (tag, geo)
            if geo['rowH'] is not None:
                assert abs(geo['rowH'] - 32) < 0.5 and geo['rowOverflow'] <= 1, (tag, geo)
        for width in (1024, 1440, 1920):
            page.set_viewport_size({'width': width, 'height': 900})
            page.wait_for_timeout(300)
            still(page, '[data-testid=conversation-header]', '[data-testid=conversation-title]', '[data-testid=left-space-rail]')
            check_layout(str(width))
            page.screenshot(path=str(out/f'rename-long-{width}.png'))
        page.set_viewport_size({'width': 1440, 'height': 900})
        page.get_by_test_id('view-tab-split').click()
        page.wait_for_timeout(600)
        still(page, '[data-testid=conversation-header]', '[data-testid=conversation-title]', '[data-testid=left-space-rail]')
        check_layout('split-1440')
        page.get_by_test_id('session-rename-header').focus()
        page.keyboard.press('Enter')
        box = header_editor()
        geo = box.evaluate('el => { const r = el.getBoundingClientRect(); const h = document.querySelector("[data-testid=conversation-header]").getBoundingClientRect();'
                           ' return { w: r.width, inside: r.left >= h.left && r.right <= h.right + 1 }; }')
        assert geo['w'] >= 80 and geo['inside'], geo
        page.screenshot(path=str(out/'rename-inline-split.png'))
        box.press('Escape')

        # ── The editor goes away without Enter/Esc/blur (a new conversation by shortcut): nothing is saved and it
        #    does not reopen by itself when we come back ──
        page.get_by_test_id('session-rename-header').click()
        box = header_editor(); box.fill('还没保存的字')
        page.keyboard.press('Control+Shift+N')
        expect(title).not_to_have_text(LONG)
        expect(page.get_by_test_id('session-title-input-header')).to_have_count(0)
        # U-P4b auto-collapses the left rail in 1440 split view; expand it explicitly to pick the previous session.
        rail = page.get_by_test_id('left-space-rail')
        expect(rail).to_have_attribute('data-expanded', 'false')
        page.get_by_test_id('rail-expand-toggle').click()
        expect(rail).to_have_attribute('data-expanded', 'true')
        rail_row(active).get_by_role('button').first.click()
        expect(title).to_have_text(LONG)
        page.wait_for_timeout(300)
        expect(page.get_by_test_id('session-title-input-header')).to_have_count(0)
        assert saved_title(active) == LONG

        check_dialogs(page, out)
        check_tabs_and_handles(page, out)
        check_profile_entries_hidden(page, out)
        check_wallet_hidden(browser, url, tmp)
        check_rail_marks(browser, url, tmp, out)
        check_looks_hidden(browser, url, tmp)
        check_palette_world_names(browser, url, tmp, out)
        check_shop_entries_hidden(page)
        check_payroll_hidden(browser, url, tmp)
        check_arrange_focus(page)
        check_arrange_by_clicks(browser, url, tmp, out)
        check_arrange_endings(browser, url, tmp, out)
        check_arrange_turned(browser, url, tmp, out)
        check_sofa_pick(browser, url, tmp, out)
        check_shop_escape_in_view(browser, url, tmp, out)
        check_wardrobe_in_view(browser, url, tmp, out, world_page)
        check_shop_by_keyboard(browser, url, tmp, out)
        check_shop_money(browser, url, tmp, out, SHOP_PARTS['verify-world-browser'])
        check_world_dialogs(browser, url, tmp, out)
        check_habit_on_card(browser, url, tmp, out)
        check_escape_layers(browser, url, tmp)
        check_dialog_reopen_at_fade_end(browser, url, tmp)
        check_p3c_polish(browser, url, tmp, out)
        check_world_sound(browser, url, tmp, out)
        check_world_idle_60s(browser, url, tmp, out)
        check_world_restart_persistence(browser, out)

        assert not errors, errors
        print('PASS rename: header, rail, drawer, command palette; checks, rollback, pushes, layout', flush=True)
    except Exception:
        page.screenshot(path=str(out/'rename-failed.png'))
        raise
    finally:
        page.close(); browser.close()
        stop_fixture(proc, tmp)
