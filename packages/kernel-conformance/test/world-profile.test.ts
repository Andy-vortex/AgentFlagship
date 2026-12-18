import { it } from 'node:test';

// World and member profiles (stage 2): defaults of the world snapshot on a new database, renaming
// the world and its event, editing and resetting every member profile field and its event, revision
// conflicts, one refusal per validation rule, unknown members, profiles kept across a restart, and
// the session title limit (100 characters, no control characters, 400 INVALID_SESSION).
//
// Shell: block W6 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-profile: cases not written yet', { skip: supported ? 'cases come with block W6' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
