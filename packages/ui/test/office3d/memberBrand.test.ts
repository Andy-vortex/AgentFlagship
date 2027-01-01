// The picture on a name tag and a card of the 3D office is the one the roster shows for the same member: useMemberProfile.ts
// hands the brand icon one name it knows, not the id and the name in one string, which 「amp」 was never found in.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { load } from '../fixtures/uiVite.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';

const { useMemberProfiles } = await load('/src/office3d/hooks/useMemberProfile.ts');
const { Avatar } = await load('/src/office3d/ui/Avatar.tsx');
const { CliBrandIcon, getCliTheme } = await load('/src/utils/cliTheme.tsx');

type Member = { id: string; name: string };
/** Every tool the kernel can find (crates/kernel/src/cli.rs), and the stand-in team with the names it goes by. */
const rust = readFileSync(new URL('../../../../crates/kernel/src/cli.rs', import.meta.url), 'utf8');
const TOOLS: Member[] = [...rust.matchAll(/^\s+id: "([^"]+)",\s+name: "([^"]+)",/gm)].map(([, id, name]) => ({ id, name }));
const DEMO: Member[] = demoTeam(20).map((m) => ({ id: m.id, name: m.toolName }));

/** What the 3D office makes of a member: the brand it hands on and the picture drawn from it. */
function drawn({ id, name }: Member): { brand: string; tile: string; picture: string } {
  let out: { brand: string; tile: string; picture: string } | null = null;
  const Probe = () => {
    const profile = useMemberProfiles([id], new Map([[id, name]])).get(id)!;
    out = { brand: profile.avatar.brand, tile: profile.avatar.tileBg, picture: pathsOf(renderToStaticMarkup(createElement(Avatar, { profile }))) };
    return null;
  };
  renderToStaticMarkup(createElement(Probe));
  return out!;
}
/** The shapes of an icon, without its size and the ids React makes up. */
const pathsOf = (html: string) => [...html.matchAll(/<(?:path|rect|circle|polygon|ellipse)[^>]*>/g)].map(([t]) => t.replace(/url\(#[^)]*\)/g, 'url()')).join('');
const inRoster = (id: string) => pathsOf(renderToStaticMarkup(createElement(CliBrandIcon, { agentIdOrName: id, onTile: true })));
const CLOUD = inRoster('nobody-knows-this-one');

test('every tool has the same picture in the 3D office and in the roster, and none of them the cloud of an unknown one', () => {
  assert.ok(TOOLS.length >= 24, `${TOOLS.length} tools read from cli.rs`);
  assert.ok(TOOLS.some((t) => t.id === 'amp'));
  for (const tool of TOOLS) {
    const now = drawn(tool);
    assert.equal(now.picture, inRoster(tool.id), tool.id);
    assert.equal(now.tile, getCliTheme(tool.id).tileBg, tool.id);
    assert.notEqual(now.picture, CLOUD, tool.id);
  }
});

test('of the stand-in team only those without a picture of their own are a cloud', () => {
  assert.deepEqual(DEMO.filter((m) => drawn(m).picture === CLOUD).map((m) => m.id), ['roo', 'iflow', 'warp']);
});

test('an id nobody knows is looked up by its name; one that is known goes by its id, as in the roster', () => {
  const named = (id: string, name: string) => getCliTheme(drawn({ id, name }).brand).key;
  assert.equal(named('custom-1', 'Claude 备用'), 'claude');
  assert.equal(named('custom-2', 'Amp'), 'amp');
  assert.equal(named('codex', '接 Claude 的班'), 'codex');
  assert.equal(named('minimax-cn', 'MiniMax CN'), 'api', 'a word in a name is not a tool');
});

test('nothing in the 3D office puts an id and a name in one string for the brand', () => {
  for (const file of ['Office3DView.tsx', 'hooks/useMemberProfile.ts', 'ui/TagLayer.tsx', 'logic/profile.ts']) {
    const text = readFileSync(new URL(`../../src/office3d/${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(text, /getCliTheme\(`|brand: `/, file);
  }
});
