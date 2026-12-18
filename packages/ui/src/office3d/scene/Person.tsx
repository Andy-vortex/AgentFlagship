// One member as a person: a Kenney character that walks to its spot with soft easing and then sits or stands.
import { useEffect, useMemo, useRef } from 'react';
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { pathLength, pointAlong, SEAT_Y, walkPath, type Spot, type Vec2 } from '../logic/layout.ts';
import { angleDelta, approach, easeInOutSine, walkDuration } from '../logic/motion.ts';
import { Accessories } from './Accessories';
import { useLoadedModel } from './Model';
import { useSceneRuntime } from './sceneContext';

/** Animation clips of the Kenney mini characters used here (each model has 32). */
export const CLIPS = { idle: 'idle', walk: 'walk', sit: 'sit' } as const;
type ClipName = (typeof CLIPS)[keyof typeof CLIPS];

const STANDING_ANCHOR = 0.9;
const SITTING_ANCHOR = 0.78;
const FADE = 0.35;

interface PersonProps {
  id: string;
  model: string;
  spot: Spot;
  /** Working at the desk: a small, slow lean towards the screen while animations run. */
  working: boolean;
  selected: boolean;
  onPick: (id: string) => void;
}

/** The working motion: lean towards the screen by up to this angle, one slow cycle every few seconds. */
const WORK_LEAN = 0.06;
const WORK_PERIOD = 2.6;

interface Walk {
  path: Vec2[];
  length: number;
  duration: number;
  elapsed: number;
}

export function Person({ id, model, spot, working, selected, onPick }: PersonProps) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const loaded = useLoadedModel(model);
  const group = useRef<THREE.Group>(null);
  const state = useRef<{ pos: Vec2; heading: number; walk: Walk | null; at: Spot | null; y: number }>({
    pos: { x: spot.x, z: spot.z }, heading: spot.rotationY, walk: null, at: null, y: spot.pose === 'sit' ? SEAT_Y : 0,
  });

  const rig = useMemo(() => {
    if (!loaded) return null;
    const root = cloneSkinned(loaded.gltf.scene);
    const holder = new THREE.Group();
    root.position.copy(loaded.offset);
    holder.add(root);
    const mixer = new THREE.AnimationMixer(root);
    const actions = new Map<ClipName, THREE.AnimationAction>();
    for (const name of Object.values(CLIPS)) {
      const clip = loaded.gltf.animations.find(a => a.name === name);
      if (clip) actions.set(name, mixer.clipAction(clip));
    }
    return { holder, mixer, actions };
  }, [loaded]);

  const workingRef = useRef(working);
  useEffect(() => {
    workingRef.current = working;
    invalidate();
  }, [working, invalidate]);

  const currentClip = useRef<ClipName | null>(null);
  const play = (name: ClipName) => {
    if (!rig || currentClip.current === name) return;
    const next = rig.actions.get(name);
    if (!next) return;
    const prev = currentClip.current ? rig.actions.get(currentClip.current) : undefined;
    next.reset().play();
    if (prev && !runtime.reducedMotion) next.crossFadeFrom(prev, FADE, false);
    else prev?.stop();
    currentClip.current = name;
  };

  // A new spot: walk there (or cut, with reduced motion or on first appearance).
  useEffect(() => {
    const s = state.current;
    if (!s.at || runtime.reducedMotion) {
      s.pos = { x: spot.x, z: spot.z };
      s.heading = spot.rotationY;
      s.walk = null;
      s.y = spot.pose === 'sit' ? SEAT_Y : 0;
    } else if (Math.hypot(s.at.x - spot.x, s.at.z - spot.z) > 1e-3) {
      const from = s.walk ? { x: s.pos.x, z: s.pos.z } : { x: s.pos.x, z: s.pos.z, way: s.at.way };
      const path = walkPath(from, spot);
      const length = pathLength(path);
      s.walk = { path, length, duration: walkDuration(length), elapsed: 0 };
      runtime.setMoving('walk:' + id, true);
    }
    s.at = spot;
    invalidate();
  }, [spot, id, runtime, invalidate]);

  useEffect(() => {
    if (!rig) return;
    const s = state.current;
    play(s.walk ? CLIPS.walk : s.at?.pose === 'sit' ? CLIPS.sit : CLIPS.idle);
    rig.mixer.update(0);
    invalidate();
    return () => {
      currentClip.current = null;
      rig.mixer.stopAllAction();
      rig.mixer.uncacheRoot(rig.holder.children[0]);
      // The clone shares geometry and materials with the cached model (the cache frees those), but its
      // skeleton is its own: free the bone texture it uploaded.
      rig.holder.traverse(o => {
        const skinned = o as THREE.SkinnedMesh;
        if (skinned.isSkinnedMesh) skinned.skeleton.dispose();
      });
    };
    // play reads rig; re-run only when the rig changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rig, invalidate]);

  useEffect(() => {
    const g = group.current;
    if (!g) return;
    runtime.people.set(id, { group: g, anchorHeight: () => (state.current.at?.pose === 'sit' && !state.current.walk ? SITTING_ANCHOR : STANDING_ANCHOR) });
    return () => {
      runtime.people.delete(id);
      runtime.setMoving('walk:' + id, false);
    };
  }, [id, runtime]);

  useFrame((_, rawDelta) => {
    const g = group.current;
    if (!g) return;
    const dt = Math.min(rawDelta, 0.1);
    const s = state.current;
    const target = s.at ?? spot;
    if (s.walk) {
      const w = s.walk;
      w.elapsed += dt;
      const p = pointAlong(w.path, easeInOutSine(w.elapsed / w.duration) * w.length);
      s.pos = { x: p.x, z: p.z };
      s.heading += angleDelta(s.heading, p.heading) * Math.min(1, dt * 10);
      s.y = approach(s.y, 0, 0.995, dt);
      play(CLIPS.walk);
      if (w.elapsed >= w.duration) {
        s.walk = null;
        s.pos = { x: target.x, z: target.z };
        play(target.pose === 'sit' ? CLIPS.sit : CLIPS.idle);
      }
    } else {
      const turn = angleDelta(s.heading, target.rotationY);
      s.heading += turn * Math.min(1, dt * 8);
      const seat = target.pose === 'sit' ? SEAT_Y : 0;
      s.y = approach(s.y, seat, 0.995, dt);
      const settled = Math.abs(turn) < 0.002 && Math.abs(s.y - seat) < 0.001;
      if (settled) {
        s.heading = target.rotationY;
        s.y = seat;
      }
      runtime.setMoving('walk:' + id, !settled);
      if (target.pose === 'sit') play(CLIPS.sit);
      else play(CLIPS.idle);
    }
    g.position.set(s.pos.x, s.y, s.pos.z);
    g.rotation.y = s.heading;
    // Working: lean gently towards the screen and back. Only while looping animations run and never
    // with reduced motion; otherwise the person sits upright and still.
    if (rig) {
      const lean = workingRef.current && !s.walk && runtime.animate && !runtime.reducedMotion
        ? WORK_LEAN * (0.5 - 0.5 * Math.cos((performance.now() / 1000) * ((2 * Math.PI) / WORK_PERIOD)))
        : 0;
      rig.holder.rotation.set(lean, 0, 0);
    }
    // With reduced motion the pose is applied but looping clips do not advance.
    if (rig) rig.mixer.update(runtime.animate || s.walk ? dt : 0);
  });

  const handleClick = (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > 4) return;
    e.stopPropagation();
    onPick(id);
  };

  return (
    <group ref={group} name={'person:' + id}>
      {rig && <primitive object={rig.holder} />}
      {rig && <Accessories id={id} model={model} root={rig.holder.children[0]} />}
      {selected && (
        <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, spot.pose === 'sit' ? 0.012 - SEAT_Y : 0.012, 0]} receiveShadow={false}>
          <ringGeometry args={[0.3, 0.36, 48]} />
          <meshBasicMaterial color="#0284c7" transparent opacity={0.55} depthWrite={false} />
        </mesh>
      )}
      {/*
        Hit zone for picking and hover. Not drawn (no draw call, nothing uploaded): three's raycaster and
        React Three Fiber's events test meshes whether visible or not, so picking is unchanged.
      */}
      <mesh
        name={'hit:' + id}
        visible={false}
        position={[0, 0.45, 0]}
        onClick={handleClick}
        onPointerOver={e => {
          e.stopPropagation();
          document.body.style.cursor = 'pointer';
        }}
        onPointerOut={() => {
          document.body.style.cursor = '';
        }}
      >
        <cylinderGeometry args={[0.3, 0.3, 0.95, 12]} />
      </mesh>
    </group>
  );
}
