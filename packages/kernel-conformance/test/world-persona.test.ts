import { it } from 'node:test';

// Member tone in prompts (stage 2): a worker with a profile gets the tone block in its prompt,
// planning and review prompts never do, and dispatch, review verdict and merge result are the same
// as without a profile; with default profiles the worker prompt is byte for byte what it is without
// the world feature.
//
// Shell: block W6 writes these cases against docs/kernel-contract/world-operations.json and
// the world events in ws/server-events.schema.json. The world routes exist in the Rust kernel only;
// a kernel that has them is announced by listing `world` in AO_KERNEL_FEATURES, otherwise the file
// is skipped. Until the cases are written the file is always skipped, which keeps it not-yet in
// docs/kernel-contract/rust-kernel-progress.json.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('world');

it('world-persona: cases not written yet', { skip: supported ? 'cases come with block W6' : 'AO_KERNEL_FEATURES does not list world' }, () => {});
