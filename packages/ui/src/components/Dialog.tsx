import React, { useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { motion, type MotionStyle } from 'framer-motion';
import { MOTION_BASE } from '../utils/motion';
import {
  FOCUSABLE_SELECTOR, dialogStack, escapeBelongsToInner, keepContentWhileClosing, keepLayerAfterExit, outsideKeyPlan, pickReturnTarget, portalTarget, resolveReturnTargets, returnChain, tabWrapTarget,
  type ReturnTarget,
} from './dialogLogic.ts';
import { focusOrPlace, placeOf } from './disabledFocus.ts';
import { spendHeldKeys } from './heldKeys.ts';

/** 'anchored': no layout of its own; the panel is placed by `panelStyle` (a popover under its button). */
export type DialogPlacement = 'center' | 'top' | 'left' | 'right' | 'anchored';

export interface DialogProps {
  open: boolean;
  /** Called for Escape, a click on the backdrop (unless closeOnBackdrop is false) and nothing else. */
  onClose: () => void;
  /** The dialog's name for screen readers, when there is no visible heading to point at. */
  title?: string;
  /** id of the visible heading that names the dialog (wins over `title`). */
  labelledBy?: string;
  describedBy?: string;
  /** Where focus goes when it opens; else the element marked data-autofocus, else the first control. */
  initialFocus?: RefObject<HTMLElement | null>;
  /** Default true. */
  closeOnBackdrop?: boolean;
  placement?: DialogPlacement;
  as?: 'div' | 'aside';
  /** The panel's own look (size, background, border, shadow, layout). */
  className?: string;
  /** Extra classes for the full-screen layer (z-index, an offset from the top). Default z-50. */
  layerClassName?: string;
  /** The dimmed backdrop's colour. Default ao-frost-scrim. */
  backdropClassName?: string;
  testId?: string;
  /**
   * Where focus goes back on close, ahead of the control that opened the dialog (which stays the next
   * choice when this one is gone). For a panel opened on someone's behalf, such as a member's profile
   * opened from the 3D card. Read when the dialog closes.
   */
  returnFocus?: ReturnTarget | readonly ReturnTarget[];
  /** Mount the dialog on the page body instead of in place (out of a parent's stacking context). */
  portal?: boolean;
  /** Inline style for the panel (position of an 'anchored' panel). */
  panelStyle?: MotionStyle;
  /**
   * When a focused control inside goes away (a 重试 that turns into a spinner) or focus is blurred to
   * nowhere, put focus back on the panel instead of leaving it on the page body. Default false.
   */
  reclaimFocus?: boolean;
  /** Extra data-* attributes for the panel (say, which member a profile panel is for). */
  panelData?: Readonly<Record<`data-${string}`, string>>;
  children: ReactNode;
}

/** Where focus went back from each dialog's panel; lets a dialog opened from a closing one inherit it. */
const chains = new WeakMap<HTMLElement, HTMLElement[]>();

/** Where focus goes when nothing that opened the dialog is left: the message box, when there is one. */
function fallbackTarget(): HTMLElement | null {
  return document.querySelector<HTMLElement>('[data-testid="composer-textarea"]');
}

function usable(el: HTMLElement): boolean {
  return el.isConnected && el !== document.body && el.getClientRects().length > 0 && !el.closest('[inert], [aria-hidden="true"]');
}

function focusables(panel: HTMLElement): HTMLElement[] {
  return [...panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)].filter((el) => el.tabIndex >= 0 && el.getClientRects().length > 0);
}

/** What had focus when the dialog opened, followed by where the dialog it sat in would have sent focus back, and the place it was in. */
function openerChain(): HTMLElement[] {
  const active = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
  if (!active) return [];
  const host = active.closest<HTMLElement>('[data-dialog-panel]');
  const place = placeOf(active);
  return [active, ...((host && chains.get(host)) ?? []), ...(place ? [place] : [])];
}

/**
 * Where focus would go back if the dialog holding `from` closed now: for handing on to a panel that
 * replaces it (the command palette opening a member's profile passes this as the profile's opener).
 */
export function dialogReturnTarget(from: Element | null): HTMLElement | null {
  const host = from?.closest<HTMLElement>('[data-dialog-panel]') ?? null;
  return pickReturnTarget(host ? (chains.get(host) ?? []) : [], usable, fallbackTarget());
}

const REDUCE_QUERY = '(prefers-reduced-motion: reduce)';

function subscribeReducedMotion(onChange: () => void): () => void {
  if (typeof window === 'undefined' || !window.matchMedia) return () => {};
  const media = window.matchMedia(REDUCE_QUERY);
  media.addEventListener('change', onChange);
  return () => media.removeEventListener('change', onChange);
}

/** The system's "reduce motion" setting, read live (it can change while the app is open). */
function useReducedMotionSetting(): boolean {
  return useSyncExternalStore(
    subscribeReducedMotion,
    () => typeof window !== 'undefined' && !!window.matchMedia && window.matchMedia(REDUCE_QUERY).matches,
    () => false,
  );
}

const MOTION: Record<DialogPlacement, { from: Record<string, number>; to: Record<string, number> }> = {
  center: { from: { opacity: 0, scale: 0.98 }, to: { opacity: 1, scale: 1 } },
  top: { from: { opacity: 0, y: -8 }, to: { opacity: 1, y: 0 } },
  left: { from: { opacity: 0.6, x: -320 }, to: { opacity: 1, x: 0 } },
  right: { from: { opacity: 0.6, x: 320 }, to: { opacity: 1, x: 0 } },
  anchored: { from: { opacity: 0, y: -4 }, to: { opacity: 1, y: 0 } },
};

const LAYOUT: Record<DialogPlacement, string> = {
  center: 'items-center justify-center p-4 sm:p-5',
  top: 'items-start justify-center pt-[12vh] px-4',
  left: 'items-stretch justify-start',
  right: 'items-stretch justify-end',
  anchored: '',
};

/** A dialog's content; not updated while the dialog closes (see `keepContentWhileClosing`). */
const DialogContent = React.memo(({ children }: { open: boolean; children: ReactNode }) => <>{children}</>, keepContentWhileClosing);
DialogContent.displayName = 'DialogContent';

/**
 * The shared dialog and drawer shell: role=dialog with aria-modal and a name; focus moves in when it
 * opens, Tab and Shift+Tab stay inside, Escape closes only the dialog on top (and goes no further, so
 * the floating workspace or side panel underneath stays), and on close focus goes back to the control
 * that opened it (or, when that is gone, to where the dialog it came from would have sent it, then the
 * message box). A click on the backdrop closes unless closeOnBackdrop is false. With reduced motion it
 * appears and goes without sliding or scaling.
 */
export const Dialog: React.FC<DialogProps> = ({
  open,
  onClose,
  title,
  labelledBy,
  describedBy,
  initialFocus,
  closeOnBackdrop = true,
  placement = 'center',
  as = 'div',
  className = '',
  layerClassName = 'z-50',
  backdropClassName = 'ao-frost-scrim',
  testId,
  returnFocus,
  portal = false,
  panelStyle,
  reclaimFocus = false,
  panelData,
  children,
}) => {
  const id = useId();
  const [present, setPresent] = useState(open);
  if (open && !present) setPresent(true);
  const openRef = useRef(open);
  const panelRef = useRef<HTMLElement | null>(null);
  const closeRef = useRef(onClose);
  const returnFocusRef = useRef(returnFocus);
  const returnFrameRef = useRef<number | null>(null);
  useLayoutEffect(() => {
    openRef.current = open;
    closeRef.current = onClose;
    returnFocusRef.current = returnFocus;
  });
  const reduced = useReducedMotionSetting();

  // Layout effect (before paint): the dialog joins dialogStack, takes focus and listens for Escape
  // synchronously on commit, so a side panel underneath cannot steal an Escape pressed as soon as the
  // modal appears (especially on first lazy mount of SettingsModal).
  useLayoutEffect(() => {
    if (!open) return;
    if (returnFrameRef.current !== null) {
      cancelAnimationFrame(returnFrameRef.current);
      returnFrameRef.current = null;
    }
    const panel = panelRef.current;
    // Reopened while the last close was still fading out: the same panel comes back, usable again.
    if (panel) panel.inert = false;
    const openers = openerChain();
    const backTo = () => returnChain(resolveReturnTargets(returnFocusRef.current), openers);
    if (panel) chains.set(panel, backTo());
    dialogStack.open(id);
    if (panel) {
      const first = initialFocus?.current ?? panel.querySelector<HTMLElement>('[data-autofocus]') ?? focusables(panel)[0] ?? panel;
      first.focus({ preventScroll: true });
    }
    // A key with focus outside the panel (the page body after a control vanished, or the top bar a click
    // left focus on): the dialog on top still owns Escape and Tab. Window capture, so it runs before the
    // 3D view's own Escape (the member card) and the side panels' (shop, wardrobe), which step aside
    // while a dialog is open; keys inside the panel are left to the panel's handler below, so nested
    // fields and dialogs go first.
    const onOutsideKey = (e: KeyboardEvent) => {
      if (!panel || !dialogStack.isTop(id)) return;
      const target = e.target instanceof Node ? e.target : null;
      const plan = outsideKeyPlan(e.key, !!target && panel.contains(target), e.isComposing);
      if (!plan) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (plan === 'close') {
        closeRef.current();
        return;
      }
      const items = focusables(panel);
      (items.length ? items[e.shiftKey ? items.length - 1 : 0] : panel).focus({ preventScroll: true });
    };
    window.addEventListener('keydown', onOutsideKey, true);
    const reclaim = () => {
      const active = document.activeElement;
      if (panel?.isConnected && dialogStack.isTop(id) && (!active || active === document.body || !active.isConnected)) panel.focus({ preventScroll: true });
    };
    const guard = reclaimFocus && panel ? new MutationObserver(reclaim) : null;
    if (guard && panel) guard.observe(panel, { childList: true, subtree: true });
    const onFocusOut = (e: FocusEvent) => {
      if (e.relatedTarget === null) queueMicrotask(reclaim);
    };
    if (reclaimFocus) panel?.addEventListener('focusout', onFocusOut);
    return () => {
      window.removeEventListener('keydown', onOutsideKey, true);
      guard?.disconnect();
      panel?.removeEventListener('focusout', onFocusOut);
      dialogStack.close(id);
      // The key that closed it may still be down: it presses nothing where the focus goes back to.
      spendHeldKeys();
      // A closing panel stays on the page while it fades out: no focus, no clicks, not read out any more.
      if (panel?.isConnected) panel.inert = true;
      // Next frame: the click or key that closed it may still be moving focus. Focus is only taken back
      // when it was left nowhere (the page body, or still inside this dialog); a click on another control,
      // or a dialog opened from this one, keeps its focus.
      returnFrameRef.current = requestAnimationFrame(() => {
        returnFrameRef.current = null;
        const active = document.activeElement;
        const lost = !active || active === document.body || !active.isConnected || (panel?.contains(active) ?? false);
        if (!lost) return;
        focusOrPlace(pickReturnTarget(backTo(), usable, fallbackTarget()));
      });
    };
    // The latest onClose is read through closeRef; the rest is stable for the dialog's life.
  }, [open, id, initialFocus, reclaimFocus]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLElement>) => {
    const panel = panelRef.current;
    if (!panel) return;
    const target = e.target instanceof Element ? e.target : null;
    if (e.key === 'Escape') {
      if (e.nativeEvent.isComposing || escapeBelongsToInner(target, panel) || !dialogStack.isTop(id)) return;
      e.preventDefault();
      e.stopPropagation();
      closeRef.current();
      return;
    }
    if (e.key !== 'Tab' || e.defaultPrevented) return;
    // A dialog nested inside keeps Tab to itself.
    const inner = target?.closest('[role="dialog"], [role="alertdialog"]');
    if (inner && inner !== panel) return;
    const items = focusables(panel);
    if (!items.length) {
      e.preventDefault();
      panel.focus();
      return;
    }
    const next = tabWrapTarget(items.length, items.indexOf(document.activeElement as HTMLElement), e.shiftKey);
    if (next === null) return;
    e.preventDefault();
    items[next].focus();
  };

  const motionSpec = MOTION[placement];
  const from = reduced ? { opacity: 0 } : motionSpec.from;
  const to = reduced ? { opacity: 1 } : motionSpec.to;
  const transition = reduced ? { duration: 0 } : MOTION_BASE;
  const Panel = as === 'aside' ? motion.aside : motion.div;

  const layer = present ? (
    <div data-handles-escape="" className={`fixed inset-0 flex ${LAYOUT[placement]} ${layerClassName}`}>
      <motion.div
        aria-hidden="true"
        data-testid={testId ? `${testId}-backdrop` : undefined}
        initial={{ opacity: 0 }}
        animate={{ opacity: open ? 1 : 0 }}
        transition={transition}
        onClick={closeOnBackdrop ? () => { if (openRef.current) closeRef.current(); } : undefined}
        className={`absolute inset-0 ${backdropClassName}`}
      />
      <Panel
        ref={(el: HTMLElement | null) => {
          panelRef.current = el;
        }}
        role="dialog"
        aria-modal="true"
        aria-label={labelledBy ? undefined : title}
        aria-labelledby={labelledBy}
        aria-describedby={describedBy}
        tabIndex={-1}
        {...panelData}
        data-dialog-panel=""
        data-testid={testId}
        onKeyDown={onKeyDown}
        variants={{ closed: from, open: to }}
        initial="closed"
        animate={open ? 'open' : 'closed'}
        transition={transition}
        onAnimationComplete={(definition) => {
          if (definition === 'closed' && !keepLayerAfterExit(openRef.current)) setPresent(false);
        }}
        style={panelStyle}
        className={`${placement === 'anchored' ? 'absolute' : 'relative'} outline-none ${className}`}
      >
        <DialogContent open={open}>{children}</DialogContent>
      </Panel>
    </div>
  ) : null;
  const host = portalTarget(portal, typeof document === 'undefined' ? undefined : document);
  return host ? createPortal(layer, host) : layer;
};

export default Dialog;
