// Review fix 3 of block B15: with the shop or the wardrobe open, a click on another control of the 3D view
// (the toolbar, the picture) moves focus out of the panel but not out of the view; Esc must still close the
// panel. Focus outside the view (another layer, the rest of the app) is not the panel's.
import assert from 'node:assert/strict';
import test from 'node:test';
import { dialogKeyPlan, escapeFocusPlace } from '../src/components/world/dialogKeys.ts';

test('Esc with focus elsewhere inside the 3D view closes the side panel; outside the view it does not', () => {
  const plan = (focus: 'inside' | 'nowhere' | 'elsewhere') => dialogKeyPlan({ key: 'Escape', shift: false, focus, index: -1, count: 0 });
  assert.deepEqual(plan(escapeFocusPlace('elsewhere', true)), { action: 'close' }, 'toolbar of the same view');
  assert.equal(plan(escapeFocusPlace('elsewhere', false)), null, 'another layer: not ours');
  assert.equal(escapeFocusPlace('inside', false), 'inside');
  assert.equal(escapeFocusPlace('nowhere', false), 'nowhere');
});
