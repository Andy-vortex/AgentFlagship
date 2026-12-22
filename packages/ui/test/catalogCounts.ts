// How many things the built-in catalog holds, in one place for every test of this package.
// 并入别的小世界块时由计划方重算: here, EXPECTED_COUNTS and EXPECTED_SETS (crates/kernel/src/world/catalog/mod.rs),
// COUNTS (packages/kernel-conformance/test/world-catalog.test.ts) and FURNITURE_KINDS (scripts/ui-screenshots.py).
import type { WorldCatalogItem } from '@agent-office/shared';

export const CATALOG_COUNTS: Record<WorldCatalogItem['category'], number> = { character: 16, apparel: 87, gear: 0, furniture: 65, decor: 30, room: 6, facility: 0, pet: 0 };
/** Clothes by where they are worn; together they are `CATALOG_COUNTS.apparel`. */
export const APPAREL_COUNTS = { top: 28, bottom: 12, head: 22, face: 13, desk: 4, hand: 8 } as const;
export const CATALOG_TOTAL = Object.values(CATALOG_COUNTS).reduce((sum, n) => sum + n, 0);
