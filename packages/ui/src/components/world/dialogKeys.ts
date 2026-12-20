// What the 3D office's side panels (the shop, the wardrobe) do with a key. Pure, so the rules are
// unit-tested; useDialogFocus.ts applies them to the DOM. (The wallet popover, the ledger drawer and the
// member profile panel are on the shared components/Dialog.tsx since block P1c.)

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

/**
 * Whether a side panel (shop, wardrobe) leaves a key alone because a layer is open on top of it: something
 * above it on the page's stack of layers (a shared Dialog such as settings, the command palette or the
 * profile panel; the 3D view's 「?」 list), or any other element with aria-modal="true". One Esc then closes
 * only that layer, even with focus in the 3D view around it or on the page body (review N1 of block P1c).
 */
export function sidePanelYields(onTop: boolean, otherModalOpen: boolean): boolean {
  return !onTop || otherModalOpen;
}

/**
 * Whether Esc with focus outside a side panel still reaches it (the panel is then the top layer, and it is on
 * the page's stack of layers, so the app leaves Esc to it instead of closing the whole workspace):
 * - focus elsewhere in the 3D view it shares (B15 review fix 3);
 * - focus anywhere else outside a layer of its own, such as the wallet button in the top bar that a closed
 *   wallet popover handed focus back to, or the message box (P1c). The next Esc then closes the workspace.
 * Not when focus is in another element that handles Esc itself (a dialog, a menu, an open list, a title
 * being edited): that one goes first.
 */
export function escapeReachesPanel(inScope: boolean, inOtherLayer: boolean): boolean {
  return inScope || !inOtherLayer;
}
