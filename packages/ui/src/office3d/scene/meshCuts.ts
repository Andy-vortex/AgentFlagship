// What is left out of a cloned character's own head and body: what a hat, glasses or a cup covers
// (scene/hiddenPieces.ts), and the finer corners while the person is seen from far away (scene/simplify.ts); and the
// smile of somebody whose work went wrong (scene/worriedFace.ts), and the open eyes of somebody asleep
// (scene/closedEyes.ts).
// Several of these can hold for one mesh at a time and end in any order; the mesh always shows exactly those
// that hold now. People of one model with the same cuts share the geometry; the model's own is never changed.
// Covered by test/office3d/accessories.test.ts and test/office3d/farView.test.ts.
import * as THREE from 'three';
import { closeEyes } from './closedEyes.ts';
import { freeRightHandIndex, tuckHair, visibleHeadIndex, type HeadCover } from './hiddenPieces.ts';
import { acquireGeometry, releaseGeometry } from './sharedGeometry.ts';
import { simplifiedIndex } from './simplify.ts';
import { worry } from './worriedFace.ts';

/** Share of a character's triangles kept in the simple version: a little more of the head, where the face is. */
export const FAR_KEEP = { head: 0.55, body: 0.5 } as const;

export interface Cuts {
  /** A head under something worn. */
  cover?: HeadCover;
  /** A body whose right hand holds something: the model it is of. */
  freeHand?: string;
  /** Seen from far away. */
  far?: boolean;
  /** A head: worried instead of smiling. */
  worried?: boolean;
  /** A head: the eyes closed. */
  asleep?: boolean;
}

interface State { full: THREE.BufferGeometry; cuts: Cuts; key: string | null }
const states = new WeakMap<THREE.SkinnedMesh, State>();
/** Indices already worked out, per geometry as loaded; null = that cut takes nothing away. */
const known = new WeakMap<THREE.BufferGeometry, Map<string, Uint16Array | null>>();

const coverName = (cover: HeadCover) => Object.entries(cover).filter(([, on]) => on).map(([k]) => k).sort().join('+');

/** Its own copy of the attributes: disposing it must not take the model's buffers with it. */
function copyWith(full: THREE.BufferGeometry, index: THREE.TypedArray, { cover, worried, asleep }: Cuts): THREE.BufferGeometry {
  const copy = full.clone();
  copy.setIndex(new THREE.BufferAttribute(index, 1));
  if (cover?.hat) tuckHair(copy.getAttribute('position'));
  if (asleep) closeEyes(copy);
  if (worried) worry(copy);
  return copy;
}

function indexFor(full: THREE.BufferGeometry, name: string, cuts: Cuts, keep: number): Uint16Array | null {
  let byName = known.get(full);
  if (!byName) known.set(full, (byName = new Map()));
  const hit = byName.get(name);
  if (hit !== undefined) return hit;
  const { position, uv } = full.attributes;
  const attrs = { position, uv, index: full.index };
  let index = cuts.cover ? visibleHeadIndex(attrs, cuts.cover) : cuts.freeHand ? freeRightHandIndex(attrs, cuts.freeHand) : null;
  if (cuts.far) {
    const shown = index ? copyWith(full, index, { cover: cuts.cover }) : full;
    index = simplifiedIndex(shown, keep);
    if (shown !== full) shown.dispose();
  }
  byName.set(name, index);
  return index;
}

function apply(mesh: THREE.SkinnedMesh, state: State): void {
  const { full, cuts } = state;
  const name = [cuts.cover && coverName(cuts.cover), cuts.freeHand && 'right-hand', cuts.far && 'far'].filter(Boolean).join('|');
  const ready = full.index && full.attributes.position && full.attributes.uv;
  const cut = name && ready ? indexFor(full, name, cuts, /head/i.test(mesh.name) ? FAR_KEEP.head : FAR_KEEP.body) : null;
  // A changed face needs a copy of its own even where nothing is left out.
  const index = cut ?? ((cuts.worried || cuts.asleep) && ready ? full.index!.array as THREE.TypedArray : null);
  const old = state.key;
  // The model's geometry is one object per loaded file, so its uuid names the model.
  state.key = index ? `cut:${full.uuid}:${name}${cuts.worried ? '|worried' : ''}${cuts.asleep ? '|asleep' : ''}` : null;
  mesh.geometry = index && state.key ? acquireGeometry(state.key, () => copyWith(full, index, cuts)) : full;
  if (old) releaseGeometry(old);
  // The model's own geometry leaves the GPU with the last person who shows it: otherwise what is uploaded would depend
  // on who was seen before (somebody who comes in awake and then falls asleep). Whoever still shows it uploads it again.
  else if (state.key) full.dispose();
}

/** Leaves `cuts` out of `mesh`, on top of what is left out already. Returns the undo of just these. */
export function cutMesh(mesh: THREE.SkinnedMesh, cuts: Cuts): () => void {
  const state = states.get(mesh) ?? { full: mesh.geometry, cuts: {}, key: null };
  states.set(mesh, state);
  Object.assign(state.cuts, cuts);
  apply(mesh, state);
  let done = false;
  return () => {
    if (done) return;
    done = true;
    for (const k of Object.keys(cuts) as Array<keyof Cuts>) delete state.cuts[k];
    apply(mesh, state);
  };
}
