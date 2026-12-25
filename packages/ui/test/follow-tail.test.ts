// The chat keeps its newest message in view until the reader goes up: the events in the order a browser sends them.
import assert from 'node:assert/strict';
import test from 'node:test';
import { Tail, readFirst } from '../src/utils/followTail.ts';

/** A chat 500 high, scrolled to its end; like a browser, it cannot be scrolled past the end. */
function chat(scrollHeight = 2000) {
  const tail = new Tail();
  let top = 0;
  const el = {
    clientHeight: 500, scrollHeight,
    get scrollTop() { return top; },
    set scrollTop(to: number) { top = Math.max(0, Math.min(to, this.scrollHeight - this.clientHeight)); },
  };
  const height = (to: number) => { el.scrollHeight = to; el.scrollTop = top; };
  tail.toEnd(el);
  return { tail, el, height, scrolled: () => { tail.scrolled(el); return tail.following; }, by: (delta: number) => { el.scrollTop += delta; } };
}

test('content that grows by more than 140 before the scroll event comes does not end the following', () => {
  const { height, scrolled } = chat();
  height(2190);
  assert.equal(scrolled(), true);
});

test('content that gets shorter and longer again, as a card that asks again or a window that is resized, neither', () => {
  const { el, height, scrolled } = chat();
  height(1700);
  height(2190);
  assert.equal(el.scrollTop, 1200, 'the browser moved it up');
  assert.equal(scrolled(), true);
});

test('what has to be read before the end is not passed over; the reader is never taken back up to it', () => {
  const { tail, el, height } = chat();
  height(2600);
  tail.toEnd(el, 1900);
  assert.equal(el.scrollTop, 1900, 'taller than the chat: it begins at the top');
  el.scrollTop = 2050;
  tail.toEnd(el, 1900);
  assert.equal(el.scrollTop, 2050, 'read on');
  height(2700);
  tail.toEnd(el, 2300);
  assert.equal(el.scrollTop, 2200, 'all of it fits: the end');
});

test('only what is at the end of the chat has to be read first', () => {
  const box = (top: number, bottom: number) => ({ getBoundingClientRect: () => ({ top, bottom }) });
  const at = (all: object[], scrollHeight: number) =>
    readFirst({ scrollTop: 1000, scrollHeight, ...box(80, 580), querySelectorAll: () => all } as unknown as HTMLElement);
  const card = box(300, 900);
  // The card ends 1820 from the top of the content.
  assert.equal(at([box(0, 50), card], 1900), 1212);
  assert.equal(at([card], 1959), 1212);
  assert.equal(at([card], 1960), undefined, 'something was said after it');
  assert.equal(at([], 1900), undefined);
});

test('a reader who goes up is left alone, also while content grows, until they are back at the end', () => {
  const ways: Record<string, (tail: Tail) => void> = {
    wheel: (tail) => tail.wheel(-100), finger: (tail) => tail.touch(), 'scroll bar': (tail) => tail.hold(true),
    PageUp: (tail) => tail.key('PageUp', false), 'Shift+Tab': (tail) => tail.key('Tab', true), 'Shift+Space': (tail) => tail.key(' ', true),
  };
  for (const [name, go] of Object.entries(ways)) {
    const { tail, height, scrolled, by } = chat();
    go(tail);
    // A smooth scroll: the first step is still near the end, and a line of the answer comes in between.
    by(-100);
    assert.equal(scrolled(), true, name);
    height(2020);
    by(-200);
    assert.equal(scrolled(), false, name);
    height(2400);
    by(100);
    assert.equal(scrolled(), false, name + ', on the way down');
    by(9999);
    assert.equal(scrolled(), true, name + ', back at the end');
  }
});

test('what the reader does without going up does not count', () => {
  const { tail, el, height, scrolled, by } = chat();
  tail.wheel(100);
  tail.key('ArrowDown', false);
  tail.key('a', false);
  tail.hold(true);
  tail.hold(false);
  height(1700);
  height(2190);
  assert.equal(scrolled(), true);
  tail.toEnd(el);
  // Up and down again: that is over when the content moves by itself later.
  tail.wheel(-100);
  by(-50);
  scrolled();
  by(300);
  scrolled();
  height(1700);
  height(2190);
  assert.equal(scrolled(), true);
});

test('the hands are told from the events of the page: a press in the content is no scroll bar', () => {
  const inside = { name: 'a button' };
  let collapsed = true;
  Object.assign(globalThis, { getSelection: () => ({ isCollapsed: collapsed }) });
  const cases: [string, boolean, object, boolean?][] = [
    ['wheel', false, { deltaY: -1 }], ['wheel', true, { deltaY: 1 }], ['touchmove', false, {}],
    ['keydown', false, { key: 'PageUp', shiftKey: false }], ['keydown', true, { key: 'Tab', shiftKey: false }],
    ['pointerdown', false, { button: 0 }], ['pointerdown', true, { button: 0, over: inside }], ['pointerdown', false, { button: 1, over: inside }],
    ['pointermove', true, { buttons: 1, over: inside }], ['pointermove', false, { buttons: 1, over: inside }, true],
    ['pointermove', true, { buttons: 0 }],
  ];
  for (const [type, follows, data, selecting] of cases) {
    const { tail, height, scrolled } = chat();
    const heard: Record<string, (e: object) => void> = {};
    const el = { addEventListener: (name: string, then: (e: object) => void) => { heard[name] = then; } };
    tail.listen(el as unknown as HTMLElement);
    collapsed = !selecting;
    heard[type]({ target: 'over' in data ? inside : el, ...data });
    height(1700);
    height(2190);
    assert.equal(scrolled(), follows, `${type} ${JSON.stringify(data)} ${String(selecting)}`);
  }
});
