import { it } from 'node:test';

// Purchases and equipment (stage 3): insufficient funds, a purchase after a salary with its ledger
// event and acquired items, duplicate and reused request ids, non-stackable items, locked items,
// equipping, replacing and emptying a slot, owner and slot mismatches, ledger pages, and balances
// and items kept across a restart.
//
// Shell: block W10 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-economy: cases not written yet', { skip: supported ? 'cases come with block W10' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
