import type { TestContext } from 'node:test';
import { ConsentStore } from '../../src/db/consent-store.js';

/**
 * Stands in for a user who confirms each workspace command set the first time it is shown.
 * Tests that are about delivery, not about the confirmation step, use this; the confirmation
 * itself is covered in workspace-command-consent.test.ts. Restored when the test ends.
 */
export function confirmWorkspaceCommands(t: TestContext): void {
  const original = ConsentStore.prototype.checkCommands;
  t.mock.method(ConsentStore.prototype, 'checkCommands', function (this: ConsentStore, ...args: Parameters<ConsentStore['checkCommands']>) {
    const request = original.apply(this, args);
    return request.status === 'pending' ? this.decideCommands(request.id, 'approve', request.contentHash) ?? request : request;
  });
}
