// Types for scripts/assets-notices.mjs, so the UI tests that import it are type-checked
// (packages/ui/tsconfig.test.json). Hand-written; declares only what the tests use, so add an export here
// when a test starts using it.

/** What readAssetFacts / fileFacts find in one file's bytes. */
export interface AssetFacts {
  sha256: string;
  bytes: number;
  gitBlobSha1: string;
  /** Triangles of a GLB; null for anything that is not one. */
  triangles: number | null;
  /** Image URIs a GLB references (data: URIs left out). */
  images: string[];
}

export interface AssetEvidence {
  url: string;
  quote: string;
  checkedAt: string;
  note?: string;
}

/** One file entry of packages/ui/public/models/ASSETS.json. */
export interface AssetFileEntry {
  file: string;
  kind: 'model' | 'texture';
  sha256: string;
  bytes: number;
  triangles: number | null;
  pack: string;
  author: string;
  sourceUrl: string;
  provenance: 'official' | 'mirror';
  mirror?: { repo: string; commit: string; url: string; gitBlobSha1: string };
  license: string;
  licenseUrl: string;
  licenseStatus: 'verified' | 'unverified';
  checkedAt: string;
  evidence: string[];
  note?: string;
}

export type AssetKeyTarget = { kind: 'file'; file: string } | { kind: 'procedural' };

/** ASSETS.json as the checker expects it. readManifest only parses the file; checkAssets validates it. */
export interface AssetManifest {
  schema: number;
  about: string;
  evidence: Record<string, AssetEvidence>;
  files: AssetFileEntry[];
  assetKeys: Record<string, AssetKeyTarget>;
}

/** The code's side: every model path it can load ('/models/...') and which texture paths the loader accepts. */
export interface AssetRegistry {
  models: ReadonlySet<string>;
  isAllowedTexture(path: string): boolean;
}

export const MODELS_DIR: string;
export const NOTICES_PATH: string;

export function listFiles(dir: string): string[];
export function fileFacts(buf: Buffer): AssetFacts;
export function readAssetFacts(dir?: string): Map<string, AssetFacts>;
export function readManifest(file?: string): AssetManifest;
/** `manifest` may be anything: every malformed part is reported, not thrown. */
export function checkAssets(manifest: unknown, actual: ReadonlyMap<string, AssetFacts>, registry: AssetRegistry): string[];
/** `catalog` may be anything: an item list, an object with `items`, or something malformed (reported). */
export function checkCatalogAssetKeys(catalog: unknown, manifest: unknown, registryKeys?: readonly string[]): string[];
export function renderNotices(manifest: AssetManifest): string;
export function spliceNotices(doc: string, block: string): string;
