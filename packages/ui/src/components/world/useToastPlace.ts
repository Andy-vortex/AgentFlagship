// Keeps the toast stack (PayrollToasts) off what the user works with, measured on the page while toasts
// are showing: open 3D side panels (shop, arrange, wardrobe: .o3d-panel), dialogs and the message box are
// never covered; other controls as little as possible. Re-measured a few times a second (panels open and
// close, the window is resized); the stack only moves when that covers strictly less (toastPlacement.ts).
import { useEffect, useState, type RefObject } from 'react';
import { DEFAULT_TOAST_PLACE, nextToastPlace, samePlace, type Box, type ToastPlace } from '../../utils/toastPlacement.ts';

// Never covered: open dialogs; in the 3D view its side panels, name tags, coins, toolbar buttons and the
// 「等你处理」 bar (P3a: the stage must stay readable while a toast shows).
const HARD = '.o3d-panel, [data-dialog-panel], [data-testid="desk-tag"], [data-testid="coin-float"], [data-testid="desk-inbox"], .o3d-btn';
const CONTROLS = 'button, a[href], input, select, textarea, [role="tab"], [role="button"]';
const EVERY_MS = 400;

const boxOf = (el: Element): Box | null => {
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0 ? { left: r.left, top: r.top, right: r.right, bottom: r.bottom } : null;
};

function measure(stack: HTMLElement, narrowed: boolean) {
  const inStack = (el: Element) => stack.contains(el);
  const avoid: Box[] = [];
  for (const el of document.querySelectorAll(HARD)) {
    const b = !inStack(el) && boxOf(el);
    if (b) avoid.push(b);
  }
  // The message box: its text area and send button, as one box.
  const text = document.querySelector('[data-testid="composer-textarea"]');
  const send = document.querySelector('[data-testid="composer-send-button"]');
  const parts = [text, send].map((el) => (el ? boxOf(el) : null)).filter((b): b is Box => !!b);
  if (parts.length) {
    avoid.push({
      left: Math.min(...parts.map((b) => b.left)), top: Math.min(...parts.map((b) => b.top)),
      right: Math.max(...parts.map((b) => b.right)), bottom: Math.max(...parts.map((b) => b.bottom)),
    });
  }
  const soft: Box[] = [];
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  for (const el of document.querySelectorAll(CONTROLS)) {
    if (inStack(el) || el.closest('[aria-hidden="true"], [inert]')) continue;
    const b = boxOf(el);
    if (b && b.right > 0 && b.bottom > 0 && b.left < vw && b.top < vh) soft.push(b);
  }
  // Measure the two columns (workspace stage and chat column) plus the 「等你处理」 strip so toasts stay inside one column.
  const stageEl = document.querySelector('[data-testid="docked-workspace-panel"], [data-testid="floating-workspace-window"]');
  const chatEl = document.querySelector('[data-testid="center-cockpit-column"]');
  const inboxEl = document.querySelector('[data-testid="desk-inbox"]');
  const columns = {
    stage: stageEl ? boxOf(stageEl) : null,
    chat: chatEl ? boxOf(chatEl) : null,
    inbox: inboxEl ? boxOf(inboxEl) : null,
  };
  // The stack at its usual width: min(400px, 100vw - 32px); a narrowed stack has one more line of text.
  const s = stack.getBoundingClientRect();
  const height = narrowed ? Math.max(0, s.height - 22) : s.height;
  return { viewport: { width: vw, height: vh }, size: { width: Math.min(400, vw - 32), height }, avoid, soft, columns };
}

/** The stack's place while `active`; back to the usual spot when it is not. */
export function useToastPlace(active: boolean, stack: RefObject<HTMLElement | null>): ToastPlace {
  const [place, setPlace] = useState<ToastPlace>(DEFAULT_TOAST_PLACE);
  useEffect(() => {
    if (!active) return;
    // Each time toasts appear the stack starts from the usual spot, then stays put unless moving helps.
    let first = true;
    const tick = () => {
      const el = stack.current;
      if (!el) return;
      const fresh = first;
      first = false;
      setPlace((prev) => {
        const from = fresh ? DEFAULT_TOAST_PLACE : prev;
        const next = nextToastPlace(from, measure(el, !!from.width));
        return samePlace(next, prev) ? prev : next;
      });
    };
    const raf = requestAnimationFrame(tick);
    const id = window.setInterval(tick, EVERY_MS);
    window.addEventListener('resize', tick);
    return () => {
      cancelAnimationFrame(raf);
      window.clearInterval(id);
      window.removeEventListener('resize', tick);
    };
  }, [active, stack]);
  return active ? place : DEFAULT_TOAST_PLACE;
}
