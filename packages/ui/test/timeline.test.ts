import assert from 'node:assert/strict';
import test from 'node:test';
import type { ChatMessage, TimelinePage } from '@agent-office/shared';
import { carryStreams, liveWindow, restoreWindow } from '../src/utils/timeline.ts';

let seq = 0;

function makeMessage(content: string, extra: Partial<ChatMessage> = {}): ChatMessage {
  seq += 1;
  return {
    id: `m-${seq}`,
    sessionId: 's-1',
    senderId: 'user',
    type: 'USER_TEXT',
    content,
    attachments: [],
    timestamp: 42,
    ...extra,
  };
}

function makePage(
  messages: ChatMessage[],
  start: number,
  total: number,
  versions?: Record<string, string>,
): { messages: ChatMessage[]; history: TimelinePage } {
  return {
    messages,
    history: {
      ids: messages.map((m) => m.id),
      start,
      total,
      versions: versions ?? Object.fromEntries(messages.map((m) => [m.id, `${m.id}:1`])),
    },
  };
}

test('changed text, new rows and deleted IDs reconstruct the exact new order', () => {
  const a = makeMessage('a');
  const b = makeMessage('b');
  const c = makeMessage('c');
  const old = makePage([a, b, c], 0, 3);
  const editedA: ChatMessage = { ...a, content: 'edited' };
  const d = makeMessage('d');
  const next = makePage([editedA, c, d], 0, 3, {
    [a.id]: `${a.id}:2`,
    [c.id]: old.history.versions[c.id],
    [d.id]: `${d.id}:1`,
  });
  const diff = next.messages.filter((m) => old.history.versions[m.id] !== next.history.versions[m.id]);
  assert.deepEqual(diff.map((m) => m.content), ['edited', 'd']);
  assert.deepEqual(restoreWindow(old.messages, diff, next.history.ids), next.messages);
  assert.equal(restoreWindow([], diff, next.history.ids), null);
});

test('live additions are bounded; browsing an older page does not jump to the tail', () => {
  const all = Array.from({ length: 200 }, () => makeMessage('m'));
  const last = makePage(all.slice(100), 100, 200);
  const old = makePage(all.slice(0, 100), 0, 200);
  const row = makeMessage('new');
  const expectedTailIds = [...all.slice(101).map((m) => m.id), row.id];
  const live = liveWindow(last, row, true);
  assert.deepEqual(live.history!.ids, expectedTailIds);
  assert.equal(live.messages.length, 100);
  assert.equal(Object.keys(live.history!.versions).length, 99);
  const reading = liveWindow(old, row, true);
  assert.equal(reading.history!.total, 201);
  assert.deepEqual(reading.messages, old.messages);
});

test('active text streams survive page changes and invalidate stored fingerprints', () => {
  const row = makeMessage('saved');
  const active: ChatMessage = { ...row, content: 'live', streaming: true };
  const page = makePage([row], 0, 1);
  const carried = carryStreams([active], page.messages, page.history);
  assert.deepEqual(carried.messages, [active]);
  assert.deepEqual(carried.history.versions, {});
  assert.deepEqual(carryStreams([active], [], page.history).messages, [active]);
});
