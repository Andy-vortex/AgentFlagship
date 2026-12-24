// Things in the hands of resting people (logic/routine.ts: a cup, a book, a watering can) and the small thing a habit
// puts on a desk (block U8). Mounted beside the people in the canvas; what somebody wears in the hand themselves
// (scene/Accessories.tsx) goes first. One draw call per thing, no shadow, no new kind of material.
import { useEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { HabitId } from '../logic/habits.ts';
import type { DeskPlace } from '../logic/layout.ts';
import { easeInOutSine } from '../logic/motion.ts';
import type { RoutineProp } from '../logic/routine.ts';
import { mergeParts } from './accessoryShapes.ts';
import { DESK_TOP } from './instancing.ts';
import type { ScenePerson } from './OfficeCanvas';
import { nextGrip } from './personMotion';
import { HAND_USE, HandProp, type HandUse } from './routineHand.ts';
import { propParts, tokenParts } from './routineShapes.ts';
import { useSceneRuntime } from './sceneContext';
import { acquireGeometry, releaseGeometry } from './sharedGeometry.ts';

/** The same settings as the things people wear (scene/dress.ts), so it is the same shader. */
function propMaterial(): THREE.MeshStandardMaterial {
  return new THREE.MeshStandardMaterial({ vertexColors: true, flatShading: true, roughness: 0.62, metalness: 0 });
}

function PropInHand({ id, prop, acting, material }: { id: string; prop: RoutineProp; acting: boolean; material: THREE.Material }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const item = useRef<HandProp | null>(null);
  const grip = useRef(0);
  /** The arm of the thing in use, kept until it is down again. */
  const using = useRef<{ use: HandUse; lift: number; seconds: number } | undefined>(undefined);
  useEffect(() => {
    const key = 'routine:' + prop;
    const made = new HandProp(acquireGeometry(key, () => mergeParts(propParts(prop))), material, prop === 'dumbbell', HAND_USE[prop]);
    item.current = made;
    invalidate();
    return () => {
      item.current = null;
      made.dispose();
      releaseGeometry(key);
      runtime.setMoving('prop:' + id, false);
      invalidate();
    };
  }, [id, prop, material, runtime, invalidate]);
  useFrame((_, dt) => {
    const person = runtime.people.get(id)?.group;
    if (!item.current || !person || !item.current.attach(person)) return;
    // During a pose of its own (drinking, reading) the arm belongs to that pose; otherwise it holds the thing upright.
    // Watering and turning things on the fire take a few seconds: the arm moves all the while.
    const use = HAND_USE[prop];
    const step = Math.min(dt, 0.1);
    const away = acting && !use;
    if (use && using.current?.use !== use) using.current = { use, lift: 0, seconds: 0 };
    const u = using.current;
    if (u) {
      u.lift = runtime.reducedMotion ? Number(!!use) : nextGrip(u.lift, !use, step / 2);
      if (!runtime.reducedMotion) u.seconds += step;
      if (!use && u.lift === 0) using.current = undefined;
    }
    grip.current = runtime.reducedMotion ? (away ? 0 : 1) : nextGrip(grip.current, away, step);
    item.current.hold(easeInOutSine(grip.current), u && { ...u, lift: easeInOutSine(u.lift) });
    runtime.setMoving('prop:' + id, (!!using.current && !runtime.reducedMotion) || (grip.current > 0 && grip.current < 1));
  });
  return null;
}

export function RoutineProps({ people }: { people: readonly ScenePerson[] }) {
  const material = useMemo(() => propMaterial(), []);
  useEffect(() => () => material.dispose(), [material]);
  return <>{people.map(p => (p.prop ? <PropInHand key={p.id} id={p.id} prop={p.prop} acting={!!p.act} material={material} /> : null))}</>;
}

/** Where the token stands in the desk's own frame: the front edge on the mouse's side, clear of deskProps' spots. */
const TOKEN_AT = { x: 0.36, z: -0.19 };

export function HabitTokens({ desks, habits, evening }: { desks: readonly DeskPlace[]; habits: ReadonlyMap<string, HabitId>; evening: boolean }) {
  const key = desks.map(d => `${d.x},${d.z}:${habits.get(d.memberId) ?? ''}`).join('|');
  const made = useMemo(() => {
    const merge = (pick: 'body' | 'glow') => {
      const parts = desks.flatMap(d => {
        const habit = habits.get(d.memberId);
        const own = habit ? tokenParts(habit)?.[pick] ?? [] : [];
        // The desk is turned half way round (scene/instancing.ts roomInstances), so its local x and z flip.
        return own.map(g => g.translate(d.x - TOKEN_AT.x, DESK_TOP, d.z - TOKEN_AT.z));
      });
      return parts.length > 0 ? mergeParts(parts) : null;
    };
    const material = propMaterial();
    const lit = propMaterial();
    lit.emissive.set('#ffb95e');
    return { body: merge('body'), glow: merge('glow'), material, lit };
    // The desks are made anew with every state change; the things only when a desk or a habit is another one.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  useEffect(() => () => {
    made.body?.dispose();
    made.glow?.dispose();
    made.material.dispose();
    made.lit.dispose();
  }, [made]);
  return (
    <>
      {made.body && <mesh name="habit-tokens" geometry={made.body} material={made.material} castShadow={false} receiveShadow={false} />}
      {made.glow && <mesh name="habit-lamps" geometry={made.glow} material={made.lit} material-emissiveIntensity={evening ? 1.4 : 0} castShadow={false} receiveShadow={false} />}
    </>
  );
}
