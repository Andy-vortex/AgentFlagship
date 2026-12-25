type Scroller = { scrollHeight: number; scrollTop: number; clientHeight: number };

/** This close to the end the reader is reading the newest message. */
const NEAR = 140;
const UP_KEYS = ['ArrowUp', 'PageUp', 'Home'];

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

  toEnd(el: Scroller): void {
    el.scrollTop = el.scrollHeight;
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
