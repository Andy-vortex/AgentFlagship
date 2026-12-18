import { it } from 'node:test';

// Catalog (stage 3): the catalog matches its schema, item ids are unique and the eight free
// character items are present.
//
// Shell: block W10 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-catalog: cases not written yet', { skip: supported ? 'cases come with block W10' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
