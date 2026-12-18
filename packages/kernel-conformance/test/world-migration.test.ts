import { it } from 'node:test';

// Database upgrade to version 7 (stage 2): a version 6 database is upgraded,
// history.db.schema-v6.bak is written, old sessions stay, and the world snapshot route answers.
//
// Shell: block W6 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-migration: cases not written yet', { skip: supported ? 'cases come with block W6' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
