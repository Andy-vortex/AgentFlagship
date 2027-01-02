// components/world/ItemThumb.tsx: the picture of an item, what stands in for it, and that a long list loads only what shows.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import { createUiVite } from './fixtures/domHarness.ts';

const { load } = await createUiVite();
const { ItemThumb } = await load('/src/components/world/ItemThumb.tsx');

const CATALOG = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const item = (id: string) => CATALOG.items.find(i => i.id === id)!;
const fallback = React.createElement('b', null, 'drawn');
const props = (i: WorldCatalogItem) => ({ item: i, fallback });

interface Img { props: { src: string; onError: () => void } }
/** The component with a stand-in for the hooks of React: what it gives now, and after the picture did not load. */
function shown(i: WorldCatalogItem): { before: unknown; after: unknown } {
  const { ReactCurrentDispatcher: hooks } = (React as unknown as Record<string, { ReactCurrentDispatcher: { current: unknown } }>).__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED;
  const old = hooks.current;
  let state: unknown = null;
  hooks.current = { useState: () => [state, (v: unknown) => { state = v; }] };
  try {
    const before = ItemThumb(props(i)) as Img;
    before.props.onError();
    return { before, after: ItemThumb(props(i)) };
  } finally {
    hooks.current = old;
  }
}

test('an item with a picture shows its file, lazily, and says nothing to screen readers', () => {
  const html = renderToStaticMarkup(React.createElement(ItemThumb, props(item('furniture.pumpkins'))));
  assert.match(html, /^<img [^>]*src="\/models\/thumbs\/furniture\.pumpkins\.carved\.png"/);
  assert.match(html, / loading="lazy"/);
  assert.match(html, / alt="" aria-hidden="true"/);
});

test('a kind without a picture file shows what stands in for it', () => {
  assert.equal(renderToStaticMarkup(React.createElement(ItemThumb, props(item('decor.wall.halloween')))), '<b>drawn</b>');
});

test('a picture that does not load gives way to the stand-in, for that picture only', () => {
  const { before, after: broken } = shown(item('furniture.pumpkins'));
  assert.equal((before as Img).props.src, '/models/thumbs/furniture.pumpkins.carved.png');
  assert.equal(renderToStaticMarkup(broken as React.ReactElement), '<b>drawn</b>');
});
