// The day on a badge somebody reached (components/world/BadgeWall.tsx): on one line of its card, in any year. A card of the
// milestone record is 105px wide inside; the same is measured on the real page by scripts/ui-screenshots.py (milestone-days).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { MILESTONES } from '@agent-office/shared/world';
import { load } from './fixtures/uiVite.ts';

const { BadgeWall } = await load('/src/components/world/BadgeWall.tsx');

const INSIDE = 105; // as measured there, next to the scrollbar: ((400 drawer - 1 edge - 32 padding - 2 gaps of 6) / 3 - 8 padding - 2 border) and its share of the bar
const definition = MILESTONES.find((m) => m.scope === 'company')!;
/** The line with the day on the card of a badge reached at `at`, looked at `now`: its text and its classes. */
function dayLine(at: Date, now: Date, more: object = {}) {
  const badges = [{ definition, reached: { id: definition.id, agentId: null, achievedAt: at.getTime(), bonus: 0 }, have: 1 }];
  const html = renderToStaticMarkup(createElement(BadgeWall, { badges, now: now.getTime(), label: '全公司的里程碑', ...more }));
  const line = [...html.matchAll(/<span class="([^"]*)">([^<]*得到)<\/span>/g)];
  assert.equal(line.length, 1, html);
  return { text: line[0][2], classes: line[0][1].split(' '), html };
}
/** As wide as the 11px text can get: a Chinese character is 11px, anything else at most 0.62 of it (a wide digit). */
const width = (text: string) => [...text].reduce((sum, c) => sum + (c.charCodeAt(0) > 0x2e80 ? 11 : 11 * 0.62), 0);

const CASES: [string, Date, Date, string][] = [
  ['this year, two digits each', new Date(2026, 11, 28), new Date(2026, 11, 31), '12月28日得到'],
  ['this year, one digit each', new Date(2026, 0, 1), new Date(2026, 11, 31), '1月1日得到'],
  ['another year, two digits each', new Date(2026, 11, 28), new Date(2027, 0, 5), '2026/12/28 得到'],
  ['another year, one digit each', new Date(2026, 0, 1), new Date(2027, 0, 5), '2026/1/1 得到'],
  // A clock set back: the day is ahead, in the next year.
  ['a year ahead', new Date(2027, 0, 1), new Date(2026, 11, 24), '2027/1/1 得到'],
];

test('the day a badge was reached stands on one line with 得到, whatever the year', () => {
  for (const [name, at, now, text] of CASES) {
    const line = dayLine(at, now);
    assert.equal(line.text, text, name);
    assert.ok(width(line.text) <= INSIDE, `${name}: ${width(line.text)}px in ${INSIDE}`);
    assert.ok(line.classes.includes('whitespace-nowrap'), `${name}: never broken`);
    assert.ok(!line.classes.includes('font-mono-tabular'), `${name}: a monospaced space is as wide as a digit`);
  }
});

test('today and yesterday are still words', () => {
  assert.equal(dayLine(new Date(2027, 0, 1, 8), new Date(2027, 0, 1, 12)).text, '今天得到');
  assert.equal(dayLine(new Date(2026, 11, 31), new Date(2027, 0, 1, 12)).text, '昨天得到');
});

test('what is read out of a badge that can be worn still says the whole date', () => {
  const { html } = dayLine(new Date(2026, 11, 28), new Date(2027, 0, 5), { worn: null, onWear: () => {} });
  assert.match(html, /aria-label="[^"]*2026 年 12 月 28 日得到。别在名片上"/);
});
