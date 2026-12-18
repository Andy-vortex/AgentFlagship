// What the wallet popover and the ledger drawer do with a key (block B14). Pure, so the rules are
// unit-tested; useDialogFocus.ts applies them to the DOM.

/** Marks an element whose own Escape handling App.tsx steps aside for (same marker as the profile panel). */
export const HANDLES_ESCAPE_ATTR = 'data-handles-escape';

export type FocusPlace = 'inside' | 'nowhere' | 'elsewhere';

export type DialogKeyPlan = { action: 'close' } | { action: 'focus'; index: number } | { action: 'block' } | null;

/**
 * - Escape closes this dialog when focus is in it or nowhere (the page body); with focus in another
 *   layer (say, a panel opened on top), that layer's own handler closes it instead.
 * - Tab and Shift+Tab cycle through the dialog's `count` focusable items, starting from either end
 *   when focus is nowhere (a button that vanished leaves focus on the body); with nothing
 *   focusable, Tab is blocked. Focus elsewhere: not ours.
 */
export function dialogKeyPlan(input: { key: string; shift: boolean; focus: FocusPlace; index: number; count: number }): DialogKeyPlan {
  if (input.focus === 'elsewhere') return null;
  if (input.key === 'Escape') return { action: 'close' };
  if (input.key !== 'Tab') return null;
  if (input.count <= 0) return { action: 'block' };
  const last = input.count - 1;
  if (input.focus === 'nowhere' || input.index < 0 || input.index > last) return { action: 'focus', index: input.shift ? last : 0 };
  if (input.shift) return { action: 'focus', index: input.index === 0 ? last : input.index - 1 };
  return { action: 'focus', index: input.index === last ? 0 : input.index + 1 };
}

/**
 * Where focus counts as being for Escape. A side panel of the 3D office (the shop, the wardrobe) shares the
 * view with its toolbar and picture: focus on one of those (`inSharedScope`, the view without the panel) is
 * still the panel's for Escape, so Esc closes it. Tab keeps the plain place: nothing is trapped there.
 */
export function escapeFocusPlace(place: FocusPlace, inSharedScope: boolean): FocusPlace {
  return place === 'elsewhere' && inSharedScope ? 'inside' : place;
}
