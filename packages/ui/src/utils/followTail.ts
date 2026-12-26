type Scroller = { scrollHeight: number; scrollTop: number; clientHeight: number };

/** This close to the end the reader is reading the newest message. */
const NEAR = 140;
const UP_KEYS = ['ArrowUp', 'PageUp', 'Home'];

/**
 * Where in `el` the last [data-read-first] begins, with a little air above: what a plan card says before its buttons.
 * Nothing once something was said after it.
 */
export function readFirst(el: HTMLElement): number | undefined {
  const last = [...el.querySelectorAll('[data-read-first]')].at(-1)?.getBoundingClientRect();
  if (!last) return undefined;
  const above = el.scrollTop - el.getBoundingClientRect().top;
  return el.scrollHeight - (last.bottom + above) < NEAR ? last.top + above - 8 : undefined;
}

/**
 * Whether the chat keeps its end in view. Only the reader leaves the end: by going up with the wheel, a finger, a key or
 * the scroll bar. A scroll event alone does not tell: it comes a frame later, when the content can have grown, and the
 * browser also moves the content up itself when it gets shorter.
 */
export class Tail {
  following = true;
  /** Where the chat was scrolled to last, by anybody. */
  private top = 0;
  /** The reader has asked to go up, and has not gone down since. */
  private up = false;
  /** The reader holds the scroll bar, or draws a selection past the edge. */
  private held = false;

  wheel(deltaY: number): void { if (deltaY < 0) this.up = true; }
  touch(): void { this.up = true; }
  /** Shift+Tab too: it brings what it reaches into view. */
  key(key: string, shift: boolean): void { if (UP_KEYS.includes(key) || (shift && (key === ' ' || key === 'Tab'))) this.up = true; }
  hold(held: boolean): void { this.held = held; }

  /** Listens to the reader's hands on `el` until the returned function is called. */
  listen(el: HTMLElement): () => void {
    const stop = new AbortController();
    const on = <K extends keyof HTMLElementEventMap>(name: K, then: (e: HTMLElementEventMap[K]) => void) =>
      el.addEventListener(name, then, { passive: true, signal: stop.signal });
    on('wheel', (e) => this.wheel(e.deltaY));
    on('touchmove', () => this.touch());
    on('keydown', (e) => this.key(e.key, e.shiftKey));
    // The scroll bar is `el` itself. Its release is not always told; the next move without a button is.
    on('pointerdown', (e) => this.hold(e.target === el || e.button === 1));
    on('pointermove', (e) => this.hold(e.buttons !== 0 && (e.target === el || !getSelection()?.isCollapsed)));
    return () => stop.abort();
  }

  /**
   * `first`: where in the content something begins that has to be read before what is at the end. When both do not fit,
   * the chat stops there and the reader goes on; it never goes back up for it.
   */
  toEnd(el: Scroller, first?: number): void {
    el.scrollTop = first === undefined ? el.scrollHeight : Math.max(el.scrollTop, Math.min(el.scrollHeight - el.clientHeight, first));
    this.top = el.scrollTop;
  }

  scrolled(el: Scroller): void {
    const { scrollTop } = el;
    if (el.scrollHeight - scrollTop - el.clientHeight < NEAR) this.following = true;
    else if (scrollTop < this.top && (this.up || this.held)) this.following = false;
    if (scrollTop > this.top) this.up = false;
    this.top = scrollTop;
  }
}
