"""The signs at the avatars of the left rail, measured in a real page for scripts/verify-world-browser.py: a user who cannot go
by the colours reads their shape, so nothing of one may be cut off. Unit tests have no layout to see that with."""
from browser_session import connect, still

# The kernel's events reach the page as frames on its socket; this hands it one more, the way scripts/ui-screenshots.py does.
TAP = """(() => { const Native = window.WebSocket, sockets = [];
  window.WebSocket = class extends Native { constructor(...args) { super(...args); sockets.push(this); } };
  window.__tell = (event) => { const ws = sockets.filter((s) => s.readyState === Native.OPEN).at(-1);
    return !!ws && ws.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(event) })); }; })();"""

# For each sign: how far it stands out of whatever around it hides what stands out, on each side. A list that is scrolled
# cuts at its top and bottom, as it should; at its sides never.
CUT = """() => [...document.querySelectorAll('[data-testid=left-space-rail] [data-mark]')].map((m) => {
  const r = m.getBoundingClientRect(), over = { left: 0, right: 0, top: 0, bottom: 0 };
  for (let e = m.parentElement; e; e = e.parentElement) {
    const c = getComputedStyle(e);
    if (c.overflowX === 'visible' && c.overflowY === 'visible') continue;
    const b = e.getBoundingClientRect();
    over.left = Math.max(over.left, b.left - r.left); over.right = Math.max(over.right, r.right - b.right);
    if (e.scrollHeight <= e.clientHeight) { over.top = Math.max(over.top, b.top - r.top); over.bottom = Math.max(over.bottom, r.bottom - b.bottom); }
  }
  return { mark: m.dataset.mark, width: r.width, over };
})"""


def check_rail_marks(browser, url, tmp, out):
    page = browser.new_page(viewport={'width': 1440, 'height': 900}, locale='zh-CN')
    page.set_default_timeout(15000)
    page.add_init_script(TAP)
    page.route('**/*', lambda route: route.continue_() if route.request.url.startswith(url) else route.abort())
    try:
        page.goto(url, wait_until='domcontentloaded'); connect(page, tmp)
        page.locator('[data-kernel-status=connected]').wait_for()
        agents = page.kernel_get(url.rstrip('/') + '/api/agents').json()
        agents = agents['agents'] if isinstance(agents, dict) else agents
        # This kernel finds no tool: three of them are said to be there, each at something that has a sign.
        states = [dict(status='RUNNING', currentTaskTitle='文档'), dict(status='AWAITING_PLAN_APPROVAL'), dict(status='RUNNING', currentTaskTitle='接口', currentTaskPaused=True)]
        assert len(agents) >= len(states), agents
        # Everybody else may be the leader: whoever has the plan to be agreed to is it here.
        lead = next((i for i, a in enumerate(agents) if a.get('isSupervisor')), 0)
        order = [agents[lead]] + [a for i, a in enumerate(agents) if i != lead]
        for agent, state in zip(order, [states[1], states[0], states[2]]):
            agent.update(installed=True, **state)
        # A plan waits when the conversation says so; the state of the leader alone may be left over from an earlier one.
        session = page.kernel_get(url.rstrip('/') + '/api/bootstrap').json()['activeSession']['session']
        for event in ({'type': 'AGENTS_UPDATED', 'agents': agents}, {'type': 'SESSION_UPDATED', 'session': {**session, 'planStatus': 'AWAITING_PLAN_APPROVAL'}}):
            assert page.evaluate('(e) => window.__tell(e)', event), 'no open socket to tell it on'
        rail, toggle = page.get_by_test_id('left-space-rail'), page.get_by_test_id('rail-expand-toggle')
        for open_ in ('true', 'false'):
            if rail.get_attribute('data-expanded') != open_:
                toggle.click()
            page.locator(f'[data-testid=left-space-rail][data-expanded={open_}]').wait_for()
            rail.locator('[data-mark=paused]').wait_for()
            still(page, '[data-testid=left-space-rail]', '[data-testid=left-space-rail] [data-mark]')
            marks = page.evaluate(CUT)
            assert {'waiting', 'working', 'paused'} <= {m['mark'] for m in marks}, marks  # there is something to look at
            page.screenshot(path=str(out / f"rail-marks-{'open' if open_ == 'true' else 'folded'}.png"))
            for m in marks:
                assert m['width'] > 0, m
                for side, over in m['over'].items():
                    assert over <= 0.05, f"{'open' if open_ == 'true' else 'folded'} rail: {m['mark']} is cut off by {over} px at its {side}"
        print('PASS rail marks: whole at every avatar, in the open rail and in the folded one', flush=True)
    finally:
        page.close()
