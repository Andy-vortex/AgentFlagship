import { useSyncExternalStore } from 'react';

const listeners = new Set<() => void>();
let currentNow = Date.now();
let timerId: number | null = null;

function startClockIfNeeded() {
  if (timerId !== null || typeof window === 'undefined') return;
  currentNow = Date.now();
  timerId = window.setInterval(() => {
    currentNow = Date.now();
    listeners.forEach((listener) => listener());
  }, 1000);
}

function stopClockIfIdle() {
  if (listeners.size > 0 || timerId === null) return;
  window.clearInterval(timerId);
  timerId = null;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  startClockIfNeeded();
  return () => {
    listeners.delete(listener);
    stopClockIfIdle();
  };
}

function subscribeNoop(): () => void {
  return () => {};
}

function getSnapshot(): number {
  return currentNow;
}

/**
 * 共享 1 秒时钟：所有启用中的订阅者共用同一个全局定时器，
 * 没有任何订阅者时自动停止，避免每个卡片各起一个定时器。
 */
export function useSharedSecondClock(enabled: boolean): number {
  return useSyncExternalStore(enabled ? subscribe : subscribeNoop, getSnapshot, getSnapshot);
}
