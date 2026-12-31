"""Everybody in black stands out from the floor in the dark theme: measured in a real browser, on the real floor under the real lights.

Whoever cannot tell colours apart knows people by their outline, so the darkest clothes of the catalogue and all shoes need a contrast
of 3 against the floor beside them. This is the proof of it, for somebody in the corridor seen as the office opens: with the camera
turned, the flat side of a sleeve has no edge of light, and right under a lamp every floor is lighter. The test that runs without a
browser (packages/ui/test/office3d/darkOutline.test.ts) knows neither gloss, nor lamps, nor shadows; it only tells when the edge of
light itself has got worse.

Usage: python3 scripts/verify-office3d-outline.py OUT          the cells with the least to spare (CI)
       python3 scripts/verify-office3d-outline.py OUT --all    every person, floor and hour in both themes, with OUT/outline.md

Reads the sources of this tree (scripts/outline-page.mjs builds the page) and needs no kernel. Counts nothing by the clock.
"""
import base64, json, math, mimetypes, subprocess, sys
from pathlib import Path
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
public = root / 'packages/ui/public'
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
everything = '--all' in sys.argv[2:]

ENOUGH = 3
PARTS = ('top', 'bottom', 'shoe')
# Night, midday with the sun, the last of it.
HOURS = (0, 12 * 60, 19 * 60 + 30)
WHO = '/models/characters/character-%s.glb'
# Horizontal camera angles (degrees) checked in CI and in `--all` (block RIM2: every 5° in `--all`, worst angles in CI).
CI_ANGLES = (0, 30, 45, 60, 95, 280)
ALL_ANGLES = tuple(range(0, 360, 5))
# Where `--all` found the least: floor (None: as built), hour, people. Whatever is new in the catalogue comes in with the clothes and `--all`.
PALE = ('decor.floor-tile.white', 'decor.floor-checker.mono', 'decor.floor-terrazzo.cream')
LEAST = [(floor, at, ('female-a', 'female-c', 'male-b', 'male-f', 'robot')) for floor in PALE for at in (HOURS[0], HOURS[2])] + [
    (floor, at, ('female-c', 'male-b')) for floor in (None, 'decor.floor-herringbone.honey') for at in (HOURS[0], HOURS[2])]
ANGLE_LEAST = [(floor, HOURS[0], ('female-a', 'female-c', 'male-b', 'robot')) for floor in (None, 'decor.floor-tile.white')]


def serve(route):
    path = route.request.url.split('outline.localhost', 1)[1].split('?')[0]
    if path == '/':
        return route.fulfill(content_type='text/html', body='<!doctype html><canvas></canvas><script type="module" src="/outline.js"></script>')
    file = out / 'outline.js' if path == '/outline.js' else public / path.lstrip('/')
    if not file.resolve().is_relative_to(public.resolve()) and path != '/outline.js' or not file.is_file():
        return route.fulfill(status=404, body='')
    kind = 'text/javascript' if path.endswith('.js') else mimetypes.guess_type(path)[0] or 'application/octet-stream'
    route.fulfill(content_type=kind, body=file.read_bytes())


def name_of(floor):
    return floor or 'as built'


def table(cells, theme, floors):
    """Per floor and part the least of all people, hours and angles, and the middle one."""
    lines = [f'**{theme}**: least (middle) of all people at 0:00, 12:00 and 19:30', '', '| floor | top | bottom | shoes |', '|---|---|---|---|']
    for floor in floors:
        of = {part: sorted(v for (t, f, _, _, _, p), v in cells.items() if (t, f, p) == (theme, floor, part)) for part in PARTS}
        lines.append(f'| {name_of(floor)} | ' + ' | '.join(f'{v[0]:.2f} ({v[len(v) // 2]:.2f})' for v in of.values()) + ' |')
    return '\n'.join(lines)


subprocess.run(['node', str(root / 'scripts/outline-page.mjs'), str(out)], check=True, cwd=root)
with sync_playwright() as pw:
    browser = pw.chromium.launch(channel='chrome', headless=True, args=['--enable-unsafe-swiftshader'])
    page = browser.new_page(viewport={'width': 800, 'height': 700})
    page.set_default_timeout(60000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.route('**/*', serve)
    page.goto('http://outline.localhost/')
    page.wait_for_function("document.title === 'ready'")
    known = page.evaluate('({ wearing: outlinePage.wearing, people: outlinePage.people, floors: outlinePage.floors })')
    floors = [None, *known['floors']]
    if everything:
        todo = [(theme, floor, at, known['people'], ALL_ANGLES if theme == 'dark' else (0,)) for theme in ('dark', 'light') for floor in floors for at in HOURS]
    else:
        todo = [('dark', floor, at, [WHO % who for who in people], (0,)) for floor, at, people in LEAST] + [
            ('dark', floor, at, [WHO % who for who in people], CI_ANGLES[1:]) for floor, at, people in ANGLE_LEAST]
    cells = {}
    for theme, floor, at, people, angles in todo:
        page.evaluate('([theme, floor, at]) => outlinePage.room(theme, floor, at)', [theme, floor, at])
        for deg in angles:
            rad = math.radians(deg)
            for model in people:
                seen = page.evaluate('([model, turn, picture]) => outlinePage.look(model, turn, picture)', [model, rad, not everything and deg == 0])
                assert ('shoe' in seen['found'] and 'top' in seen['found']) if deg == 0 else bool(seen['found']), ('nothing was measured', theme, floor, at, deg, model, seen['found'])
                who = model.split('character-')[1][:-4]
                for part, v in seen['found'].items():
                    cells[theme, floor, at, deg, who, part] = v['outline']
                if seen.get('url'):
                    (out / f"{name_of(floor).replace(' ', '-')}-{at}-{who}.png").write_bytes(base64.b64decode(seen['url'].split(',')[1]))
    browser.close()
assert not errors, errors

(out / 'outline.json').write_text(json.dumps([[*key, round(v, 4)] for key, v in cells.items()]), encoding='utf-8')
if everything:
    (out / 'outline.md').write_text('\n\n'.join(table(cells, theme, floors) for theme in ('dark', 'light')) + '\n', encoding='utf-8')
dark = {key: v for key, v in cells.items() if key[0] == 'dark'}
low = sorted(((round(v, 2), *key[1:]) for key, v in dark.items() if v < ENOUGH), key=str)
assert not low, (f'{len(low)} of {len(dark)} outlines are below {ENOUGH}', low[:12])
least = min(dark, key=dark.get)
print(f"PASS outline: everybody in {known['wearing']['top']} and {known['wearing']['bottom']}: {len(dark)} outlines in the dark theme, the least {dark[least]:.2f} ({least[4]}, {least[5]}, deg={least[3]}, {name_of(least[1])}, {least[2] // 60}:{least[2] % 60:02})", flush=True)
