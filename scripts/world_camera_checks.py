"""Whoever asked last has the camera (block SW-RIM-R2), in a real page for world_shop_checks.py: two of 「看看摆哪」, 「去看看」 and the
button for the usual view pressed one after the other, in one go, with one picture between them and with 50 ms. Wherever the second one
goes alone the camera ends, at a good picture, at the simplest, and when the picture gets simpler while the camera is on its way."""

# Presses the buttons one after the other with `between`: 0, 1 picture or so many ms; and then the picture gets as simple as `slower` says.
PRESS = """async ([buttons, between, slower]) => {
  const all = buttons.map((of) => document.querySelector(of));
  if (all.some((b) => !b)) throw new Error('not there: ' + buttons);
  for (const [n, b] of all.entries()) {
    if (n && between === 'picture') await new Promise((done) => requestAnimationFrame(done));
    else if (n && between) await new Promise((done) => setTimeout(done, between));
    b.click();
  }
  if (slower) (%s)(slower);
}"""

# What the view says of its camera once that has been the same for a second and a half and for twelve pictures: a way anywhere takes
# 0.8 s, by the clock, and is said at its end. Nothing here is about how fast it is.
RESTS = """() => new Promise((done, fail) => {
  const { dataset } = document.querySelector('[data-testid=office3d]'), until = performance.now() + 60000;
  let was = '', since = 0, pictures = 0;
  const look = () => {
    const now = [dataset.cameraZone, dataset.cameraTarget, dataset.cameraDistance].join(' ');
    if (now !== was) { was = now; since = performance.now(); pictures = 0; } else pictures++;
    if (pictures >= 12 && performance.now() - since > 1500) return done(now);
    if (performance.now() > until) return fail(new Error('the camera does not come to rest: ' + now));
    requestAnimationFrame(look);
  };
  look();
})"""

HOME = '[data-testid=office3d-reset-view]'
PLACE = '[data-testid=shop-item][data-item-id="furniture.teddy-bear"] [data-testid=shop-try]'
PET = '[data-testid=shop-item][data-item-id="pet.corgi"] [data-testid=shop-see]'
NAMES = {HOME: '重置镜头', PLACE: '看看摆哪', PET: '去看看'}
BETWEEN = (0, 'picture', 50)


def last_one_has_the_camera(s, quality):
    """`s`: a page with the 3D view of an office with a corgi; `quality`: a page script that sets the picture. Says how many pairs."""
    page, pairs = s.page, 0
    press = PRESS % quality

    def ends(buttons, between=0, slower=None):
        page.evaluate(press, [buttons, between, slower])
        return page.evaluate(RESTS)

    def usual_view(starts):
        """The usual view, nothing looked at any more, and a picture like this."""
        if s.tid('office3d').get_attribute('data-placing') is not None:
            page.evaluate(press, [[PLACE], 0, None])
        page.evaluate(quality, starts)
        return ends([HOME])

    for what, starts, slower in (('good', 2, None), ('the simplest', 3, None), ('simpler on the way', 2, 3)):
        for tab, other in (('furniture', PLACE), ('pet', PET)):
            page.evaluate(quality, starts)
            s.open(tab)
            if tab == 'furniture':
                s.tid('shop-search').fill('泰迪熊')
            page.locator(other).wait_for()
            home = usual_view(starts)
            away = ends([other], 0, slower)
            assert home.startswith('home ') and away.startswith('free ') and home.split()[1] != away.split()[1], (what, tab, home, away)
            for buttons, there in (([other, HOME], home), ([HOME, other], away)):
                for between in BETWEEN if slower is None else BETWEEN[1:2]:
                    usual_view(starts)
                    now = ends(buttons, between, slower)
                    assert now == there, ('the camera is not where the last one goes', ' then '.join(NAMES[b] for b in buttons),
                                          f'{between} between them', f'picture: {what}', {'it is': now, 'it should be': there})
                    pairs += 1
            usual_view(starts)
            if tab == 'furniture':
                s.tid('shop-search').fill('')
    assert not s.errors, s.errors
    return pairs
