// How coin amounts look everywhere in the wallet and the ledger (block B14), and the count-up of the
// treasury number. Pure: no React, so the unit tests and the payroll toast (B16) can use it too.
// Amounts are whole coins from the kernel; the UI never computes money, it only formats it.

/** Ruling 11: the currency is called 金币, never ¥ or $. The catalog carries the name; this is the fallback. */
export const DEFAULT_CURRENCY = '金币';

/** The minus sign used for spending (U+2212, the same width as the plus sign). */
export const MINUS = '\u2212';

/** The currency name from the catalog, or 金币 while the catalog is not loaded. */
export function currencyName(catalog: { currency?: { name?: unknown } } | null | undefined): string {
  const name = catalog?.currency?.name;
  return typeof name === 'string' && name.trim() ? name.trim() : DEFAULT_CURRENCY;
}

function wholeCoins(value: number): number {
  return Number.isFinite(value) ? Math.trunc(value) : 0;
}

/** 1240 -> "1,240"; -200 -> "−200". Non-numbers show as 0 (never "NaN"). */
export function formatCoins(value: number): string {
  const n = wholeCoins(value);
  const digits = String(Math.abs(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return n < 0 ? MINUS + digits : digits;
}

/** 1240 -> "1,240 金币". */
export function formatCoinAmount(value: number, currency: string = DEFAULT_CURRENCY): string {
  return `${formatCoins(value)} ${currency}`;
}

/** A change: "+270", "−200", "0". */
export function formatCoinDelta(value: number): string {
  const n = wholeCoins(value);
  return n > 0 ? '+' + formatCoins(n) : formatCoins(n);
}

/** What a screen reader hears for a change: "收入 270 金币", "支出 200 金币", "没有变化". */
export function speakCoinDelta(value: number, currency: string = DEFAULT_CURRENCY): string {
  const n = wholeCoins(value);
  if (n === 0) return '没有变化';
  return `${n > 0 ? '收入' : '支出'} ${formatCoins(Math.abs(n))} ${currency}`;
}

/** How long the treasury number takes to roll to a new value (design 6.6). */
export const COUNT_UP_MS = 600;

/**
 * The number shown `elapsed` ms into a roll from `from` to `to` (ease-out, whole coins). At or after
 * `duration`, or with any input that is not a finite number, it is `to`: the roll can only end on
 * the kernel's value.
 */
export function tweenCoins(from: number, to: number, elapsed: number, duration: number = COUNT_UP_MS): number {
  const target = wholeCoins(to);
  if (!Number.isFinite(from) || !Number.isFinite(elapsed) || !Number.isFinite(duration) || duration <= 0) return target;
  if (elapsed >= duration) return target;
  const t = Math.max(0, elapsed) / duration;
  const eased = 1 - (1 - t) ** 3;
  return Math.round(wholeCoins(from) + (target - wholeCoins(from)) * eased);
}
