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

/** A licence page (or other) record: no kind, and none of the download fields of an official pack. */
export interface AssetPageEvidence {
  kind?: undefined;
  url: string;
  quote: string;
  checkedAt: string;
  note?: string;
  pack?: undefined;
  packVersion?: undefined;
  downloadUrl?: undefined;
  zipFile?: undefined;
  zipBytes?: undefined;
  zipSha256?: undefined;
}

/** A recorded download of an official kenney.nl pack (kind "official-pack"). */
export interface AssetOfficialPackEvidence {
  kind: 'official-pack';
  url: string;
  quote: string;
  checkedAt: string;
  pack: string;
  packVersion: string;
  downloadUrl: string;
  zipFile: string;
  zipBytes: number;
  zipSha256: string;
  note?: string;
}

export type AssetEvidence = AssetPageEvidence | AssetOfficialPackEvidence;

/** Fields every file entry of packages/ui/public/models/ASSETS.json has. */
interface AssetFileEntryBase {
  file: string;
  kind: 'model' | 'texture';
  sha256: string;
  bytes: number;
  triangles: number | null;
  pack: string;
  author: string;
  sourceUrl: string;
  mirror?: { repo: string; commit: string; url: string; gitBlobSha1: string };
  /** The mirror copy an official file replaced (block B9b), kept as history; not checked against the folder. */
  previous?: { provenance: 'mirror'; url: string; gitBlobSha1: string; sha256: string; bytes: number; replacedAt: string };
  license: string;
  licenseUrl: string;
  licenseStatus: 'verified' | 'unverified';
  checkedAt: string;
  evidence: string[];
  note?: string;
}

/** A file byte-identical to official.pathInZip in the official zip that official.evidence records. */
export interface AssetOfficialFileEntry extends AssetFileEntryBase {
  provenance: 'official';
  official: { evidence: string; pathInZip: string };
  officialComparison?: undefined;
}

/** How the official zip's counterpart of a mirror file compares: it differs (its sha256 and bytes), or there is none. */
export type AssetOfficialComparison =
  | { evidence: string; pathInZip: string; result: 'different'; sha256: string; bytes: number }
  | { evidence: string; pathInZip: string; result: 'missing' };

/** A file taken from the GitHub mirror; officialComparison says why it is not the official file. */
export interface AssetMirrorFileEntry extends AssetFileEntryBase {
  provenance: 'mirror';
  official?: undefined;
  officialComparison: AssetOfficialComparison;
}

/** One file entry of packages/ui/public/models/ASSETS.json. */
export type AssetFileEntry = AssetOfficialFileEntry | AssetMirrorFileEntry;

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
export const MODELS_BUDGET_BYTES: number;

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
