"""Clicking people in the 3D office (block PICK1 / SWP1R2): lounge 15-point grid check.

Part of scripts/verify-world-browser.py. With 20 stand-in members, resting members sit in two rows in the
lounge (sofa in the back row, stools in front). For each lounge person, a 3x5 grid inside their visible
personBox is inspected before clicking via document.elementFromPoint(pageX, pageY):
  - canvas: solo points (inside only that person's box) must open that person's card; overlap points
    (inside multiple boxes) must open one of those people's cards, never a third person or no card.
  - DOM name tag / avatar ([data-member]): expected to open the tag owner's card.
  - other DOM element (toolbar, etc.): skipped and counted as covered.
"""
import time
from playwright.sync_api import expect
from world_shop_checks import SAME_HALF_MINUTE, SampleWorld, Shop, whole_room

ALL_MEMBERS = (
    ('claude', 'Claude Code'), ('codex', 'Codex CLI'), ('gemini', 'Gemini CLI'), ('qwen', 'Qwen Code'),
    ('cursor', 'Cursor CLI'), ('kimi', 'Kimi Code CLI'), ('copilot', 'GitHub Copilot CLI'), ('opencode', 'OpenCode'),
    ('aider', 'Aider'), ('goose', 'Goose'), ('grok', 'Grok CLI'), ('codebuddy', 'CodeBuddy'),
    ('amp', 'Amp'), ('crush', 'Crush'), ('droid', 'Factory Droid'), ('cline', 'Cline'),
    ('roo', 'Roo Code'), ('continue', 'Continue'), ('iflow', 'iFlow CLI'), ('warp', 'Warp'),
)
LOUNGE_IDS = ('codex', 'cursor', 'opencode', 'grok', 'droid', 'iflow')
REQUIRED_MEMBERS = ('codex', 'cursor', 'opencode', 'grok')
GRID_X = (0.30, 0.50, 0.70)
GRID_Y = (0.12, 0.30, 0.50, 0.70, 0.88)
MIN_SOLO_PER_PERSON = 4
MIN_TOTAL_SOLO = 55

TOP_ELEMENT_JS = """([pageX, pageY]) => {
  const el = document.elementFromPoint(pageX, pageY);
  if (!el) return { kind: 'covered', desc: 'null' };
  const canvas = document.querySelector('[data-testid=office3d] canvas');
  if (el === canvas) return { kind: 'canvas', desc: 'canvas' };
  const tag = el.closest('[data-member]');
  const member = tag ? tag.getAttribute('data-member') : null;
  if (tag && member) {
    return { kind: 'tag', member, desc: `${tag.tagName.toLowerCase()}[data-testid=${tag.getAttribute('data-testid') || ''}][data-member=${member}]` };
  }
  const tid = el.getAttribute('data-testid');
  return { kind: 'covered', desc: `${el.tagName.toLowerCase()}${tid ? `[data-testid=${tid}]` : ''}` };
}"""


def check_sofa_pick(browser, url, tmp, out):
    started = time.monotonic()
    world = SampleWorld()
    s = None
    try:
        s = Shop(browser, url, tmp, world, team=20, script=SAME_HALF_MINUTE)
        page = s.page
        page.emulate_media(reduced_motion='reduce')
        s.tid('view-tab-3d').click()
        page.wait_for_function('() => window.__AO_OFFICE3D_STATS__?.personBox', timeout=30000)
        # Wait until required lounge members (back row + front row in front of them) have non-empty visible boxes.
        page.wait_for_function(
            """() => ['codex', 'cursor', 'opencode', 'grok'].every(id => {
              const b = window.__AO_OFFICE3D_STATS__?.personBox?.(id);
              return b && b.right > b.left && b.bottom > b.top;
            })""",
            timeout=20000,
        )
        canvas = page.locator('[data-testid=office3d] canvas').bounding_box()
        assert canvas, 'office3d canvas missing'
        card = s.tid('office3d-card')

        titles = dict(ALL_MEMBERS)
        title_to_id = {t: m for m, t in ALL_MEMBERS}
        raw_boxes = page.evaluate(
            """ids => Object.fromEntries(ids.map(id => [id, window.__AO_OFFICE3D_STATS__.personBox(id)]))""",
            [m for m, _ in ALL_MEMBERS],
        )
        boxes = {
            mid: b for mid, b in raw_boxes.items()
            if b and b['right'] > b['left'] and b['bottom'] > b['top']
        }
        skipped = [mid for mid in LOUNGE_IDS if mid not in boxes]

        missing_required = [m for m in REQUIRED_MEMBERS if m not in boxes]
        assert not missing_required, (
            f'PICK1 required lounge personBox missing/empty: {missing_required} (raw={raw_boxes})'
        )
        if skipped:
            print(f'  sofa pick skipped empty personBox: {", ".join(skipped)}', flush=True)

        total_clicked = 0
        total_canvas_solo = 0
        total_canvas_overlap = 0
        total_tag = 0
        total_covered = 0
        per_person = []
        failures = []

        for member_id in LOUNGE_IDS:
            if member_id not in boxes:
                continue
            title = titles[member_id]
            b = boxes[member_id]
            person_canvas_solo = 0
            person_canvas_overlap = 0
            person_tag = 0
            person_covered = 0

            grid_points = [
                (fx, fy, b['left'] + (b['right'] - b['left']) * fx, b['top'] + (b['bottom'] - b['top']) * fy)
                for fy in GRID_Y
                for fx in GRID_X
            ]

            for idx, (fx, fy, px, py) in enumerate(grid_points, 1):
                page_x = canvas['x'] + px
                page_y = canvas['y'] + py
                top_el = page.evaluate(TOP_ELEMENT_JS, [page_x, page_y])
                kind = top_el['kind']

                if kind == 'covered':
                    person_covered += 1
                    total_covered += 1
                    continue

                owners = [
                    mid for mid, ob in boxes.items()
                    if ob['left'] <= px <= ob['right'] and ob['top'] <= py <= ob['bottom']
                ]
                is_solo = owners == [member_id]

                if kind == 'tag':
                    tag_owner = top_el['member']
                    person_tag += 1
                    total_tag += 1
                    expected_titles = [titles[tag_owner]] if tag_owner in titles else [tag_owner]
                    expected_desc = f'tag owner {expected_titles[0]!r}'
                else:
                    if is_solo:
                        person_canvas_solo += 1
                        total_canvas_solo += 1
                        expected_titles = [title]
                        expected_desc = repr(title)
                    else:
                        person_canvas_overlap += 1
                        total_canvas_overlap += 1
                        expected_titles = [titles[mid] for mid in owners]
                        expected_desc = f'one of {expected_titles!r}'

                total_clicked += 1
                page.mouse.click(page_x, page_y)
                opened = True
                try:
                    expect(card).to_be_visible()
                except AssertionError:
                    opened = False
                if not opened:
                    failures.append(
                        f'PICK1 {member_id} point {idx}/15 ({fx:.2f},{fy:.2f}) at ({px:.1f},{py:.1f}): '
                        f'expected {expected_desc}, got no card '
                        f'(top={top_el["desc"]}, box[{member_id}]={b})'
                    )
                    continue
                got = card.locator('.o3d-card__title').inner_text()
                if got not in expected_titles:
                    got_id = title_to_id.get(got)
                    got_box = boxes.get(got_id) if got_id else None
                    failures.append(
                        f'PICK1 {member_id} point {idx}/15 ({fx:.2f},{fy:.2f}) at ({px:.1f},{py:.1f}): '
                        f'expected {expected_desc}, got {got!r} '
                        f'(top={top_el["desc"]}, owners={owners}, box[{member_id}]={b}, box[{got_id or got}]={got_box})'
                    )
                page.keyboard.press('Escape')
                expect(card).to_have_count(0)
                whole_room(s)

            if person_canvas_solo < MIN_SOLO_PER_PERSON:
                failures.append(
                    f'PICK1 {member_id} only has {person_canvas_solo} canvas-solo points (< {MIN_SOLO_PER_PERSON}) in 15-point grid'
                )
            per_person.append(
                f'{member_id}={person_canvas_solo}solo/{person_canvas_overlap}overlap/{person_tag}tag/{person_covered}covered'
            )

        if total_canvas_solo < MIN_TOTAL_SOLO:
            failures.append(
                f'PICK1 total canvas-solo points {total_canvas_solo} < {MIN_TOTAL_SOLO} across lounge'
            )

        # Empty corner far from everyone: no card opens.
        page.mouse.click(canvas['x'] + 24, canvas['y'] + canvas['height'] - 24)
        expect(card).to_have_count(0)
        assert not s.errors, s.errors
        elapsed = time.monotonic() - started
        skip_note = f'; skipped={",".join(skipped)}' if skipped else ''
        summary = (
            f'{total_clicked} clicked ({total_canvas_solo} canvas-solo, {total_canvas_overlap} canvas-overlap, '
            f'{total_tag} tag, {total_covered} covered) in {elapsed:.1f}s '
            f'[{", ".join(per_person)}]{skip_note}'
        )
        if failures:
            print(f'FAIL sofa pick: {len(failures)}/{total_clicked} failed; {summary}', flush=True)
            for f in failures:
                print('  ' + f, flush=True)
            raise AssertionError(f'PICK1 sofa pick failed ({len(failures)}/{total_clicked}): ' + failures[0])
        print(f'PASS sofa pick: {summary}', flush=True)
    except BaseException:
        if s:
            s.page.screenshot(path=str(out / 'sofa-pick-failed.png'))
        raise
    finally:
        if s:
            s.page.close()
        world.close()
