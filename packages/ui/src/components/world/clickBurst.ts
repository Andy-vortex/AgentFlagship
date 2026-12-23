// One burst of clicks does one step (block SW-G-R2). A step of buying puts other buttons where 「确认购买」 was, so the rest of
// a double click, or of a finger drumming on the glass, would press whatever comes to lie under it: 「去布置」 and the shop
// is gone, or 「再试一次」. The browser says which click of a burst this is (`detail`); no clock is read here. Pure;
// useClickBurst.ts puts it on the page. Keys are pressGate.ts's business.

export interface Click {
  /** Which click of a burst: 1, 2, 3...; 0 when no pointer made it (a key, a screen reader's press). */
  detail: number;
  /** 'mouse', 'touch', 'pen', or '' when unknown. */
  pointer: string;
  x: number;
  y: number;
}

/** Touches are counted 1, 2, 3 and from 1 again: a 1 this near to a 3, in CSS pixels, still belongs to it. */
const NEAR = 24;

/**
 * Says of each click of the page, in order, whether it only goes on with the burst of the one before. `counts` false: only
 * asked, for the press the click will come from.
 */
export function createClickBurst(): (click: Click, counts?: boolean) => boolean {
  let last: Click | null = null;
  return (click, counts = true) => {
    const before = last;
    if (counts) last = click;
    if (click.detail > 1) return true;
    return click.detail === 1 && click.pointer === 'touch' && before?.pointer === 'touch' && before.detail >= 3
      && Math.abs(click.x - before.x) <= NEAR && Math.abs(click.y - before.y) <= NEAR;
  };
}
