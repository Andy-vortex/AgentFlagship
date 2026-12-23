export interface BuildInfo {
  version: string;
  buildTime: string;
  gitCommit: string;
  channel: 'stable' | 'dev';
}

export function normalizeAppVersion(value: string): string {
  return value.trim().replace(/^v/i, '');
}

/** The build details packed next to the UI. Same-origin file; null when it is missing (development). */
export async function fetchBuildInfo(
  fetchImpl: typeof fetch = fetch,
): Promise<BuildInfo | null> {
  try {
    const res = await fetchImpl('/build-info.json', { cache: 'no-store' });
    if (!res.ok) return null;
    const raw = (await res.json()) as Partial<BuildInfo>;
    if (!raw.version || !raw.buildTime || !raw.gitCommit) return null;
    return {
      version: normalizeAppVersion(raw.version),
      buildTime: raw.buildTime,
      gitCommit: raw.gitCommit,
      channel: raw.channel === 'stable' ? 'stable' : 'dev',
    };
  } catch {
    return null;
  }
}
