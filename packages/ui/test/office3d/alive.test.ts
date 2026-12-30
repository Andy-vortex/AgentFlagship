// What keeps an office going (logic/alive.ts): every kind of life by itself, and what is not one.
import assert from 'node:assert/strict';
import test from 'node:test';
import { whatLives, type Life, type RoomLife } from '../../src/office3d/logic/alive.ts';

const EMPTY: RoomLife = { people: [], pets: [], falling: null };

test('the list: somebody there, a pet, weather; each keeps an office going by itself', () => {
  const each: Record<Life, Partial<RoomLife>> = { somebody: { people: [{ away: true }, {}] }, pet: { pets: [{}] }, weather: { falling: 'snow' } };
  for (const [life, room] of Object.entries(each)) assert.deepEqual(whatLives({ ...EMPTY, ...room }), [life]);
  assert.deepEqual(whatLives(Object.assign({}, EMPTY, ...Object.values(each))), Object.keys(each));
});

test('nobody, everybody away, no window view: nothing lives', () => {
  for (const room of [{}, { people: [{ away: true }, { away: true }] }, { falling: undefined }]) assert.deepEqual(whatLives({ ...EMPTY, ...room }), []);
});
