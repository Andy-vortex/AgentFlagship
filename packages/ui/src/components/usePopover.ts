import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

type Placement = { position: 'fixed'; left: number; width: number; top?: number; bottom?: number };

/**
 * 轻量弹出层：贴着触发按钮用 fixed 定位，所以放在会裁剪溢出的侧栏里也不会被挡住。
 * 点外面或按 Esc 收起，收起后焦点回到触发按钮。
 */
export function usePopover(options: { width: number; placement?: 'below' | 'above' | 'right'; gap?: number }) {
  const { width, placement = 'below', gap = 4 } = options;
  const [open, setOpen] = useState(false);
  const [style, setStyle] = useState<Placement>({ position: 'fixed', left: -9999, width });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const place = useCallback(() => {
    const el = triggerRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const clampX = (x: number) => Math.max(8, Math.min(x, vw - width - 8));
    if (placement === 'right') {
      setStyle({ position: 'fixed', left: Math.min(r.right + gap, vw - width - 8), bottom: Math.max(8, vh - r.bottom), width });
    } else if (placement === 'above') {
      setStyle({ position: 'fixed', left: clampX(r.left), bottom: vh - r.top + gap, width });
    } else {
      setStyle({ position: 'fixed', left: clampX(r.left), top: r.bottom + gap, width });
    }
  }, [gap, placement, width]);

  useLayoutEffect(() => {
    if (open) place();
  }, [open, place]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (panelRef.current?.contains(t) || triggerRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    window.addEventListener('mousedown', onDown);
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('resize', place);
    return () => {
      window.removeEventListener('mousedown', onDown);
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('resize', place);
    };
  }, [open, place]);

  return { open, setOpen, triggerRef, panelRef, style };
}
