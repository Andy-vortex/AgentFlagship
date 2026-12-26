// Things the view reads from the page: whether it can be seen, reduced motion, and the local clock.
import { useEffect, useState, type RefObject } from 'react';
import { BENCH_CHANGE_EVENT, benchOverride } from '../logic/demoTeam.ts';
import { clockOverride, localMinutes } from '../logic/lighting.ts';

/** True while the element is on screen, has a size, and the window is not hidden. */
export function useVisible(ref: RefObject<HTMLElement | null>): boolean {
  const [onScreen, setOnScreen] = useState(true);
  const [pageVisible, setPageVisible] = useState(() => typeof document === 'undefined' || document.visibilityState !== 'hidden');

  useEffect(() => {
    const onVis = () => setPageVisible(document.visibilityState !== 'hidden');
    document.addEventListener('visibilitychange', onVis);
    return () => document.removeEventListener('visibilitychange', onVis);
  }, []);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver === 'undefined') return;
    const io = new IntersectionObserver(entries => {
      const e = entries[entries.length - 1];
      setOnScreen(e.isIntersecting && e.boundingClientRect.width > 0 && e.boundingClientRect.height > 0);
    });
    io.observe(el);
    return () => io.disconnect();
  }, [ref]);

  return onScreen && pageVisible;
}

export function useReducedMotion(): boolean {
  const query = '(prefers-reduced-motion: reduce)';
  const [reduced, setReduced] = useState(() => typeof window !== 'undefined' && !!window.matchMedia?.(query).matches);
  useEffect(() => {
    const mq = window.matchMedia?.(query);
    if (!mq) return;
    const on = () => setReduced(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return reduced;
}

/**
 * Minutes since local midnight, refreshed every minute. A numeric `window.__AO_OFFICE3D_CLOCK__`
 * replaces the clock; it exists only for screenshots and can be set only by code running in the page
 * itself (nothing the kernel or a remote sends is read into it).
 */
function readMinutes(): number {
  return clockOverride(typeof window === 'undefined' ? undefined : window) ?? localMinutes(new Date());
}

export function useLocalMinutes(): number {
  const [minutes, setMinutes] = useState(readMinutes);
  useEffect(() => {
    const read = () => setMinutes(readMinutes());
    const id = window.setInterval(read, 30_000);
    // Benchmark mode only: the driver has set another time and does not wait for the next look at the clock.
    if (benchOverride(window)) window.addEventListener(BENCH_CHANGE_EVENT, read);
    return () => {
      window.clearInterval(id);
      window.removeEventListener(BENCH_CHANGE_EVENT, read);
    };
  }, []);
  return minutes;
}
