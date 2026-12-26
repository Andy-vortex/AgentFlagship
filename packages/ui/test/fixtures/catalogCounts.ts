// How many items the catalog has in each category. The numbers are written down once, in the kernel
// (EXPECTED_COUNTS, crates/kernel/src/world/catalog/mod.rs); every test that counts items reads them from there.
// 并入别的小世界块时由计划方重算。
import { readFileSync } from 'node:fs';
import type { CatalogCategory } from '@agent-office/shared/world';

const source = readFileSync(new URL('../../../../crates/kernel/src/world/catalog/mod.rs', import.meta.url), 'utf8');
const table = /EXPECTED_COUNTS: \[\(Category, usize\); (\d+)\] = \[([^;]*?)\];/.exec(source);
if (!table) throw new Error('EXPECTED_COUNTS is no longer in the kernel\'s catalog module');
const rows = [...table[2].matchAll(/Category::(\w+), (\d+)/g)].map(m => [m[1].toLowerCase(), Number(m[2])] as const);
if (rows.length !== Number(table[1])) throw new Error('EXPECTED_COUNTS could not be read');

export const CATALOG_COUNTS = Object.fromEntries(rows) as Record<CatalogCategory, number>;
export const CATALOG_TOTAL = rows.reduce((n, [, count]) => n + count, 0);
