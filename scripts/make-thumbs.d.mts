// Types for scripts/make-thumbs.mjs, so the UI test that imports it is type-checked (packages/ui/tsconfig.test.json).
// Hand-written; declares only what the test uses.
import type { DRAWERS } from '../packages/ui/src/office3d/offscreen/itemModel.ts';
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared';

export const THUMBS_DIR: string;
export const TOLERANCE: number;
export interface ThumbModels { load(path: string): Promise<unknown> }
export function openModels(): ThumbModels;
export function thumbOf(item: WorldCatalogItem, models: ThumbModels, drawers?: typeof DRAWERS): Promise<Buffer>;
export function difference(a: Buffer, b: Buffer): number;
export function checkThumbs(dir?: string, catalog?: Pick<WorldCatalog, 'items'>): Promise<string[]>;
