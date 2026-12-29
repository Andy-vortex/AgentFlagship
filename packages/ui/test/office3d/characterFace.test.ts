import assert from 'node:assert/strict';
import test from 'node:test';
import { FACES } from '../../src/components/world/characterFaces.ts';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { CHARACTER_MODELS, FIRST_CHARACTERS, STAGED_CHARACTER_MODELS, assignCharacterModels, statureOf } from '../../src/office3d/logic/profile.ts';

test('portraits: one per character, no two alike', () => {
  const keys = Object.values(APPEARANCE_REGISTRY).filter(e => e.place === 'character').map(e => e.key);
  assert.equal(keys.length, 16);
  assert.deepEqual(Object.keys(FACES).sort(), [...keys].sort());
  const looks = Object.values(FACES).map(({ skin, hair, style, extras, sideBun }) => JSON.stringify([skin, hair, style, extras, sideBun ?? false]));
  assert.equal(new Set(looks).size, looks.length);
});

test('sixteen characters, none staged: builds differ a little and fit every chair and door; who has no choice yet is still one of the first eight', () => {
  assert.equal(CHARACTER_MODELS.length, 16);
  assert.deepEqual([...STAGED_CHARACTER_MODELS], []);
  const builds = CHARACTER_MODELS.map(statureOf);
  assert.ok(builds.slice(0, FIRST_CHARACTERS).every(b => b.every(v => v === 1)));
  const others = builds.slice(FIRST_CHARACTERS);
  assert.equal(new Set(others.map(String)).size, others.length, 'no two of the new ones have the same build');
  for (const b of others) for (const v of b) assert.ok(v >= 0.88 && v <= 1.1, String(b));
  const ids = Array.from({ length: 20 }, (_, i) => 'm' + i);
  const eight = assignCharacterModels(ids.slice(0, 8));
  assert.ok([...eight.values()].every(m => CHARACTER_MODELS.indexOf(m) < FIRST_CHARACTERS));
  const twenty = [...assignCharacterModels(ids).values()];
  assert.equal(new Set(twenty).size, 16, 'twenty members show every character');
});
