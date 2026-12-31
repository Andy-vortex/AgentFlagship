// Just enough of a page to mount real React components under node and press keys on them (block DM1): a tree of elements,
// events that go down from the window and up again, the focus, and what a browser itself does with Enter and Space when
// nobody stops them (press a button, a new line in a text field, send a form). No layout: every element counts as visible.
// Compare elements by their id, never with assert.equal(a, b): a failure would write out the whole page and React behind it.
type Listener = ((event: PageEvent) => void) | { handleEvent(event: PageEvent): void };

export class PageEvent {
  target: PageTarget | null = null;
  currentTarget: PageTarget | null = null;
  relatedTarget: PageTarget | null = null;
  defaultPrevented = false;
  isTrusted = true;
  isComposing = false;
  keyCode = 0;
  detail = 0;
  key = '';
  /** When it happened, on the clock of performance.now(), as in a browser; not when somebody hears of it. */
  timeStamp = performance.now();
  bubbles = true;
  cancelable = true;
  stopped = false;
  stoppedNow = false;
  readonly type: string;
  constructor(type: string, more: object = {}) {
    this.type = type;
    Object.assign(this, more);
  }
  preventDefault() { this.defaultPrevented = true; }
  stopPropagation() { this.stopped = true; }
  stopImmediatePropagation() { this.stopped = this.stoppedNow = true; }
}

/** A node and everything it is in, from the inside out. */
function lineage(from: PageTarget | null): PageTarget[] {
  return from ? [from, ...lineage(from.parentNode)] : [];
}

class PageTarget {
  parentNode: PageTarget | null = null;
  private listeners: { type: string; run: Listener; capture: boolean }[] = [];
  addEventListener(type: string, run: Listener, options?: boolean | { capture?: boolean }) {
    const capture = typeof options === 'object' ? !!options.capture : !!options;
    if (!this.listeners.some((l) => l.type === type && l.run === run && l.capture === capture)) this.listeners.push({ type, run, capture });
  }
  removeEventListener(type: string, run: Listener, options?: boolean | { capture?: boolean }) {
    const capture = typeof options === 'object' ? !!options.capture : !!options;
    this.listeners = this.listeners.filter((l) => !(l.type === type && l.run === run && l.capture === capture));
  }
  private hear(event: PageEvent, capture: boolean) {
    event.currentTarget = this;
    for (const l of [...this.listeners]) {
      if (event.stoppedNow) return;
      if (l.type !== event.type || l.capture !== capture) continue;
      if (typeof l.run === 'function') l.run(event);
      else l.run.handleEvent(event);
    }
  }
  /** Down from the window to here and up again; false when somebody prevented what the browser would do. */
  dispatchEvent(event: PageEvent): boolean {
    event.target = this;
    const path = lineage(this);
    for (const at of [...path].reverse()) if (!event.stopped) at.hear(event, true);
    for (const at of event.bubbles ? path : [this]) if (!event.stopped) at.hear(event, false);
    return !event.defaultPrevented;
  }
}

class PageNode extends PageTarget {
  childNodes: PageNode[] = [];
  nodeValue: string | null = null;
  readonly nodeType: number;
  readonly nodeName: string;
  constructor(nodeType: number, nodeName: string) {
    super();
    this.nodeType = nodeType;
    this.nodeName = nodeName;
  }
  get ownerDocument() { return page.document; }
  get firstChild(): PageNode | null { return this.childNodes[0] ?? null; }
  get lastChild(): PageNode | null { return this.childNodes.at(-1) ?? null; }
  get nextSibling(): PageNode | null {
    const all = (this.parentNode as PageNode | null)?.childNodes ?? [];
    return all[all.indexOf(this) + 1] ?? null;
  }
  get isConnected() { return page.document.contains(this); }
  get textContent(): string { return this.nodeType === 3 ? this.nodeValue ?? '' : this.childNodes.map((c) => c.textContent).join(''); }
  set textContent(text: string) {
    for (const child of [...this.childNodes]) this.removeChild(child);
    if (text) this.appendChild(page.document.createTextNode(text));
  }
  contains(other: PageNode | null): boolean {
    return lineage(other).includes(this);
  }
  insertBefore(child: PageNode, before: PageNode | null) {
    (child.parentNode as PageNode | null)?.removeChild(child);
    this.childNodes.splice(before ? this.childNodes.indexOf(before) : this.childNodes.length, 0, child);
    child.parentNode = this;
    return child;
  }
  remove() { (this.parentNode as PageNode | null)?.removeChild(this); }
  appendChild(child: PageNode) { return this.insertBefore(child, null); }
  removeChild(child: PageNode) {
    // As in a browser, the focus of what goes away falls to the body.
    if (page.active && child.contains(page.active)) page.active = null;
    this.childNodes.splice(this.childNodes.indexOf(child), 1);
    child.parentNode = null;
    return child;
  }
}

/** One simple selector: a tag, [name], [name="value"], :not(...) of those. */
function fits(el: PageElement, selector: string): boolean {
  for (const [, no, tag, name, value] of selector.trim().matchAll(/(:not\()?(?:([a-z]+)|\[([\w-]+)(?:="([^"]*)")?\])\)?/g)) {
    const has = tag ? el.localName === tag : value === undefined ? el.hasAttribute(name) : el.getAttribute(name) === value;
    if (has === !!no) return false;
  }
  return true;
}

export class PageElement extends PageNode {
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly localName: string;
  readonly style: Record<string, unknown> = { setProperty(name: string, value: string) { this[name] = value; }, removeProperty(name: string) { delete this[name]; } };
  value = '';
  private attributes = new Map<string, string>();
  constructor(tag: string) {
    super(1, tag.toUpperCase());
    this.localName = tag;
  }
  get tagName() { return this.nodeName; }
  getAttribute(name: string) { return this.attributes.get(name) ?? null; }
  hasAttribute(name: string) { return this.attributes.has(name); }
  setAttribute(name: string, value: unknown) { this.attributes.set(name.toLowerCase(), String(value)); }
  /** What the browser takes it for when nothing says so. */
  get type() { return this.getAttribute('type') ?? (this.localName === 'button' ? 'submit' : this.localName === 'input' ? 'text' : ''); }
  set type(type: string) { this.setAttribute('type', type); }
  removeAttribute(name: string) { this.attributes.delete(name.toLowerCase()); }
  get inert() { return this.hasAttribute('inert'); }
  set inert(on: boolean) { if (on) { this.setAttribute('inert', ''); if (page.active && this.contains(page.active)) page.active = null; } else this.removeAttribute('inert'); }
  get tabIndex() { return Number(this.getAttribute('tabindex') ?? (['button', 'textarea', 'input'].includes(this.localName) ? 0 : -1)); }
  /** Of a select, enough for React to mark the chosen one. */
  get options() { return this.querySelectorAll('option').map((o) => ({ value: o.getAttribute('value') ?? o.textContent, selected: false, defaultSelected: false, disabled: false })); }
  replaceChildren() { this.textContent = ''; }
  select() {}
  setSelectionRange() {}
  /** Nothing scrolls here; what asked to be seen is remembered (`scrolledTo`). */
  scrollIntoView() { scrolledTo.push(this); }
  getClientRects() { return [{}]; }
  getBoundingClientRect() { return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
  matches(selectors: string) { return selectors.split(',').some((s) => fits(this, s)); }
  closest(selectors: string): PageElement | null {
    return lineage(this).find((at): at is PageElement => at instanceof PageElement && at.matches(selectors)) ?? null;
  }
  querySelectorAll(selectors: string): PageElement[] {
    return this.childNodes.flatMap((c) => (c instanceof PageElement ? [...(c.matches(selectors) ? [c] : []), ...c.querySelectorAll(selectors)] : []));
  }
  querySelector(selectors: string) { return this.querySelectorAll(selectors)[0] ?? null; }
  focus() { if (!this.closest('[inert]')) page.active = this; }
  blur() { if (page.active === this) page.active = null; }
}

class PageDocument extends PageNode {
  readonly documentElement = new PageElement('html');
  readonly body = new PageElement('body');
  /** There, React listens to what is written in a field. */
  oninput = null;
  constructor() { super(9, '#document'); }
  get defaultView() { return page.window; }
  get ownerDocument() { return null as never; }
  get activeElement() { return page.active ?? this.body; }
  /** The window is in front and to be seen; a test that sends it away puts something else here. */
  visibilityState = 'visible';
  hasFocus() { return true; }
  elementFromPoint(x: number, y: number): PageElement {
    const agreed = this.documentElement.querySelectorAll('[data-agrees-to]');
    for (const el of agreed) {
      if (el.hasAttribute('disabled')) continue;
      const b = el.getBoundingClientRect();
      if (x >= b.left && x <= b.right && y >= b.top && y <= b.bottom) return el;
    }
    return this.body;
  }
  getElementById(id: string) { return this.querySelector(`[id="${id}"]`); }
  createElement(tag: string) { return new PageElement(tag); }
  createElementNS(_ns: string, tag: string) { return new PageElement(tag); }
  createTextNode(text: string) { const node = new PageNode(3, '#text'); node.nodeValue = text; return node; }
  querySelector(selectors: string) { return this.documentElement.querySelector(selectors); }
}

/** What was scrolled into view, oldest first. */
export const scrolledTo: PageElement[] = [];

const page = { window: new PageTarget() as PageTarget & Record<string, unknown>, document: null as unknown as PageDocument, active: null as PageElement | null };

/** Puts the page where components look for one. Call it before loading anything that asks for a window. */
export function openMiniPage() {
  const document = page.document = new PageDocument();
  document.parentNode = page.window;
  document.appendChild(document.documentElement);
  document.documentElement.appendChild(document.body);
  const shared = {
    document, Node: PageNode, Element: PageElement, HTMLElement: PageElement, SVGElement: class {}, HTMLIFrameElement: class {},
    requestAnimationFrame: (run: (now: number) => void) => { const id = setTimeout(() => run(performance.now()), 1); id.unref?.(); return id; }, cancelAnimationFrame: (id: number) => clearTimeout(id),
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
  };
  // Without motion, so that a dialog that closes is gone at once.
  Object.assign(page.window, shared, { matchMedia: () => ({ matches: true, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }) });
  Object.assign(globalThis, shared, { window: page.window });
  return { window: page.window, document };
}

/** Everything React and the page still have to do: effects, the next frames. */
export async function settle() {
  for (let n = 0; n < 4; n++) await new Promise((done) => setTimeout(done, 2));
}

/** The user: keys go to what has the focus, and do what a browser does with them unless they are stopped. */
export class User {
  private pressing: PageElement | null = null;
  private readonly wait: () => Promise<void>;
  /** `wait`: what the page is given to do after each thing the user does; by default time for the next frames too. */
  constructor(wait: () => Promise<void> = settle) { this.wait = wait; }

  async down(key: string, more: Parameters<User['strike']>[1] = {}) {
    this.strike(key, more);
    await this.wait();
  }

  /** One keydown, without waiting for what the page makes of it. */
  strike(key: string, more: { repeat?: boolean; code?: string; shiftKey?: boolean; metaKey?: boolean; isTrusted?: boolean; isComposing?: boolean; keyCode?: number; ctrlKey?: boolean } = {}) {
    const at = page.document.activeElement;
    if (at.dispatchEvent(new PageEvent('keydown', { key, ...more })) && more.isTrusted !== false) {
      if (at.localName === 'textarea') { at.value += key === 'Enter' ? '\n' : key === ' ' ? ' ' : ''; at.dispatchEvent(new PageEvent('input')); }
      // A select too, as in the browsers that do (Chromium 160 on Windows does not).
      else if (['input', 'select'].includes(at.localName) && key === 'Enter') { if (!more.isComposing && more.keyCode !== 229) this.send(at.closest('form')); }
      else if (at.localName === 'input' && key.length === 1 && ['text', 'number'].includes(at.type)) { at.value += key; at.dispatchEvent(new PageEvent('input')); }
      else if (at.localName === 'button' && key === 'Enter') this.press(at);
      else if (at.localName === 'button' && key === ' ') this.pressing = at;
    }
  }

  async up(key: string, more: { code?: string; metaKey?: boolean; isComposing?: boolean; keyCode?: number } = {}) {
    const at = page.document.activeElement;
    if (at.dispatchEvent(new PageEvent('keyup', { key, ...more })) && key === ' ' && this.pressing === at) this.press(at);
    if (key === ' ') this.pressing = null;
    await this.wait();
  }

  async tap(key: string) {
    await this.down(key);
    await this.up(key);
  }

  /** `times` more keydowns of a key that is down; `says` whether they say that they are repeats. */
  async keep(key: string, says: boolean, times = 6) {
    for (let n = 0; n < times; n++) await this.down(key, { repeat: says });
  }

  private pointer = { clientX: 0, clientY: 0 };
  /** Where the pointer is from here on: nothing here has a place of its own, so a click is where the pointer was moved to. */
  async move(x: number, y: number) {
    this.pointer = { clientX: x, clientY: y };
    page.document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', ...this.pointer }));
    await this.wait();
  }

  /** `nth`: which click of a burst at one place, as the browser counts them. */
  async mouse(at: PageElement, nth = 1) {
    await this.mouseDown(at, nth);
    await this.mouseUp(at, nth);
  }

  /** The first half of a click, for what happens before the button comes up. */
  async mouseDown(at: PageElement, nth = 1) {
    at.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', ...this.pointer }));
    if (at.dispatchEvent(new PageEvent('mousedown', { detail: nth, button: 0, ...this.pointer }))) at.focus();
    await this.wait();
  }

  async mouseUp(at: PageElement, nth = 1) {
    this.press(at, nth);
    await this.wait();
  }

  /** Writes in a field, as React hears it. */
  async write(at: PageElement, text: string) {
    at.focus();
    at.value = text;
    at.dispatchEvent(new PageEvent('input'));
    await this.wait();
  }

  private press(at: PageElement, detail = 0) {
    if (at.hasAttribute('disabled')) return;
    if (at.dispatchEvent(new PageEvent('click', { detail, button: 0, ...this.pointer })) && at.localName === 'button' && at.type === 'submit') this.send(at.closest('form'));
  }

  /** A form whose own button is disabled is not sent. */
  private send(form: PageElement | null) {
    if (!form?.querySelectorAll('button').find((b) => b.type === 'submit')?.hasAttribute('disabled')) form?.dispatchEvent(new PageEvent('submit'));
  }
}

/**
 * Virtual clock + hit-testing helper for miniPage tests that deliberately press `pressOrigin.ts`-guarded buttons.
 * Advances virtual rAF frames past SEEN without real-time waiting.
 */
export function installGuardClock(document: PageDocument, seenMs = 500) {
  let clock = 2000;
  const rafs: (() => void)[] = [];
  performance.now = () => clock;
  Object.assign(globalThis, {
    requestAnimationFrame: (run: () => void) => { rafs.push(run); return rafs.length; },
    cancelAnimationFrame() {},
  });
  const boxOf = (el: PageElement) => {
    const agreed = document.documentElement.querySelectorAll('[data-agrees-to]');
    const idx = agreed.indexOf(el);
    if (idx >= 0) {
      const top = 40 + idx * 40;
      return { x: 40, y: top, left: 40, top, width: 120, height: 28, right: 160, bottom: top + 28 };
    }
    return { x: 0, y: 0, left: 0, top: 0, width: 400, height: 400, right: 400, bottom: 400 };
  };
  PageElement.prototype.getBoundingClientRect = function (this: PageElement) { return boxOf(this); };
  for (const [name, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
    Object.defineProperty(PageElement.prototype, name, { configurable: true, get(this: PageElement) { return boxOf(this)[size]; } });
  }
  Object.defineProperty(PageElement.prototype, 'parentElement', {
    configurable: true,
    get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; },
  });
  Object.assign(document, {
    elementFromPoint(x: number, y: number) {
      const agreed = document.documentElement.querySelectorAll('[data-agrees-to]');
      for (const el of agreed) {
        if (el.hasAttribute('disabled')) continue;
        const b = boxOf(el);
        if (x >= b.left && x <= b.right && y >= b.top && y <= b.bottom) return el;
      }
      return document.body;
    },
    hasFocus: () => true,
    visibilityState: 'visible',
  });
  const tick = (ms = 16) => { clock += ms; for (const run of rafs.splice(0)) run(); };
  const ready = async (ms = seenMs + 50) => {
    tick(16);
    tick(16);
    tick(ms);
    await settle();
  };
  return {
    tick,
    ready,
    async click(el: PageElement) {
      const b = boxOf(el);
      const x = b.left + b.width / 2, y = b.top + b.height / 2;
      document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 500, clientY: 500, screenX: 500, screenY: 500, buttons: 0, timeStamp: clock }));
      await ready();
      el.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, timeStamp: clock }));
      el.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 1, width: 1, height: 1, timeStamp: clock }));
      el.dispatchEvent(new PageEvent('mousedown', { detail: 1, button: 0, clientX: x, clientY: y, timeStamp: clock }));
      if (!el.hasAttribute('disabled')) el.focus();
      el.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, width: 1, height: 1, timeStamp: clock }));
      if (!el.hasAttribute('disabled')) el.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: x, clientY: y, timeStamp: clock }));
      await settle();
    },
    async key(el: PageElement, keyName: 'Enter' | ' ' = 'Enter') {
      const prev = document.activeElement;
      prev.dispatchEvent(new PageEvent('keydown', { key: 'Tab', timeStamp: clock }));
      if (prev !== document.body) prev.dispatchEvent(new PageEvent('focusout', { timeStamp: clock }));
      el.focus();
      el.dispatchEvent(new PageEvent('focusin', { timeStamp: clock }));
      el.dispatchEvent(new PageEvent('keyup', { key: 'Tab', timeStamp: clock }));
      await ready();
      if (el.dispatchEvent(new PageEvent('keydown', { key: keyName, timeStamp: clock }))) {
        if (keyName === 'Enter' && !el.hasAttribute('disabled')) el.dispatchEvent(new PageEvent('click', { detail: 0, button: 0, timeStamp: clock }));
      }
      if (el.dispatchEvent(new PageEvent('keyup', { key: keyName, timeStamp: clock }))) {
        if (keyName === ' ' && !el.hasAttribute('disabled')) el.dispatchEvent(new PageEvent('click', { detail: 0, button: 0, timeStamp: clock }));
      }
      await settle();
    },
  };
}
