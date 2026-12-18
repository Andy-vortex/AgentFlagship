import { it } from 'node:test';

// Salaries (stage 3): one salary per task of a merged run at its tier with 10% to the treasury,
// none for a blocked run or NO_CHANGES, one only for a merge done in recovery, none repeated after
// a restart, and a lower tier after rework.
//
// Shell: block W10 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-salary: cases not written yet', { skip: supported ? 'cases come with block W10' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
