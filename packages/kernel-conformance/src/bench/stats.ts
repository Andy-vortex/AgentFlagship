/** Summary statistics for benchmark samples. Pure functions, covered by test/bench.test.ts. */

export interface Summary {
  count: number;
  min: number;
  median: number;
  p95: number;
  max: number;
  mean: number;
  /** Sample standard deviation (n - 1); 0 for fewer than two samples. */
  stdev: number;
}

/**
 * Percentile by linear interpolation between closest ranks (the method spreadsheets call
 * PERCENTILE.INC): p in [0, 100]; p = 50 is the median.
 */
export function percentile(samples: readonly number[], p: number): number {
  if (!samples.length) throw new Error('percentile of an empty sample');
  if (!(p >= 0 && p <= 100)) throw new Error('percentile must be between 0 and 100');
  const sorted = [...samples].sort((a, b) => a - b);
  const rank = (p / 100) * (sorted.length - 1);
  const low = Math.floor(rank);
  const high = Math.ceil(rank);
  return sorted[low] + (sorted[high] - sorted[low]) * (rank - low);
}

export function summarize(samples: readonly number[]): Summary {
  if (!samples.length) throw new Error('summary of an empty sample');
  const mean = samples.reduce((a, b) => a + b, 0) / samples.length;
  const variance = samples.length > 1
    ? samples.reduce((sum, x) => sum + (x - mean) ** 2, 0) / (samples.length - 1)
    : 0;
  return {
    count: samples.length,
    min: Math.min(...samples),
    median: percentile(samples, 50),
    p95: percentile(samples, 95),
    max: Math.max(...samples),
    mean,
    stdev: Math.sqrt(variance),
  };
}

/** Rounds every number in a summary for display and storage (milliseconds to 0.01, bytes stay whole). */
export function rounded(summary: Summary, digits = 2): Summary {
  const f = 10 ** digits;
  const r = (x: number) => Math.round(x * f) / f;
  return { count: summary.count, min: r(summary.min), median: r(summary.median), p95: r(summary.p95),
    max: r(summary.max), mean: r(summary.mean), stdev: r(summary.stdev) };
}
