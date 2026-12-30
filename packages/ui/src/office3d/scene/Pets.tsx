// The pets in the room (block U9): moves them (logic/pets.ts stepPets), draws them as one mesh (scene/petHerd.ts), and
// lets one stroke them. Asks for every frame only while one of them walks, changes its pose or is glad; otherwise they
// breathe and blink at the low rate of an office that is left alone (logic/framePace.ts).
import { useEffect, useMemo, useRef } from 'react';
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { onStroke, strokePet } from '../logic/petStroke.ts';
import type { Vec2 } from '../logic/layout.ts';
import type { Rect } from '../logic/tags.ts';
import { PET_REGISTRY, petAt, petPlace, stepPets, strokesOfLovers, type PetDemo, type PetFloor, type PetGoal, type PetHome, type PetMotion, type PetPerson } from '../logic/pets.ts';
import { FRAME_ORDER } from './frameOrder.ts';
import { PetHerd } from './petHerd.ts';
import { GLAD_SECONDS } from './petPose.ts';
import { headOf, keepsClear, petBox } from './petScreen.ts';
import { CLIPS, playEmote } from './personMotion';
import { useSceneRuntime } from './sceneContext';

/** How far the heart (scene/petShapes.ts) reaches above a pet's head. */
const HEART_ROOM = 0.2;

export interface PetAnchor {
  id: string;
  x: number;
  y: number;
  visible: boolean;
  /** What no name tag may hang in front of (scene/petScreen.ts). */
  keepClear?: Rect;
  /** Where in the room to look for it (logic/pets.ts petPlace). */
  place?: ReturnType<typeof petPlace>;
}

export interface PetsProps {
  pets: readonly PetDemo[];
  goals: ReadonlyMap<string, PetGoal>;
  homes: ReadonlyMap<string, PetHome>;
  floor: PetFloor;
  people: readonly PetPerson[];
  /** Members who are mad about pets: they stroke whoever comes to them. */
  lovers: ReadonlySet<string>;
  /** Reduced motion, a hidden view or the lowest picture quality: everybody is where they want to be at once. */
  still: boolean;
  onHover: (id: string | null) => void;
  /** Where each pet's head is in the picture, after every frame. */
  onAnchors: (anchors: PetAnchor[]) => void;
}

const MOVING = 'pets';
const spot = new THREE.Vector3();

export function Pets({ pets, goals, homes, floor, people, lovers, still, onHover, onAnchors }: PetsProps) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const herd = useMemo(() => new PetHerd(pets), [pets]);
  useEffect(() => () => herd.dispose(), [herd]);
  const motions = useRef(new Map<string, PetMotion>());
  const hits = useRef(new Map<string, THREE.Mesh>());
  /** Seconds since each was stroked. */
  const glad = useRef(new Map<string, number>());
  /** Which member stroked each on the visit that still goes on. */
  const visits = useRef(new Map<string, string>());
  const clock = useRef(0);
  const fresh = useRef(true);

  useEffect(() => {
    fresh.current = true;
    invalidate();
  }, [herd, goals, homes, still, invalidate]);

  useEffect(() => {
    const places = runtime.ornaments;
    const mine = pets.map(p => 'pet:' + p.id);
    for (const id of mine) places.set(id, { x: 0, y: 0, z: 0 });
    const off = runtime.onNear(() => {
      fresh.current = true;
      invalidate();
    });
    return () => {
      off();
      for (const id of mine) places.delete(id);
      runtime.setMoving(MOVING, false);
    };
  }, [runtime, pets, invalidate]);

  useEffect(() => onStroke(id => {
    if (!pets.some(p => p.id === id)) return;
    if (!runtime.reducedMotion) glad.current.set(id, 0);
    fresh.current = true;
    invalidate();
  }), [pets, runtime, invalidate]);

  // Who is new, or goes to their place at once, is there before it is decided who is near: they walk only after that.
  useFrame(() => {
    for (const p of pets) {
      const goal = goals.get(p.id);
      const place = runtime.ornaments.get('pet:' + p.id);
      if (goal && place && (still || !motions.current.has(p.id))) Object.assign(place, { x: goal.x, y: goal.y, z: goal.z });
    }
  }, FRAME_ORDER.placed);

  useFrame(({ camera, size }, rawDelta) => {
    const dt = Math.min(rawDelta, 0.1);
    const m = motions.current;
    const pinned = pets.filter(p => p.pin);
    // Where the people are whom pets go to, and the members who stroke them.
    const live = new Map<string, Vec2>();
    for (const id of new Set([...[...goals.values()].flatMap(g => g.person ?? []), ...lovers])) {
      const at = runtime.people.get(id)?.group.position;
      if (at) live.set(id, { x: at.x, z: at.z });
    }
    const onTheirWay = stepPets(pets, m, goals, floor, dt, still, live);
    if (!still && !runtime.reducedMotion) {
      for (const s of strokesOfLovers(goals, m, people, lovers, visits.current, live)) {
        // Down to the pet, or a hand out to it from the seat.
        playEmote(s.person, s.pose === 'stand' ? CLIPS.pickUp : CLIPS.wave);
        strokePet(s.pet, s.person);
      }
    }
    for (const p of pinned) if (!m.has(p.id)) m.set(p.id, petAt(p.pin!));
    let busy = onTheirWay;
    for (const [id, t] of glad.current) {
      if (t + dt >= GLAD_SECONDS) glad.current.delete(id);
      else glad.current.set(id, t + dt);
      busy = true;
    }
    const alive = runtime.animate && !runtime.reducedMotion && !still;
    if (alive || busy) clock.current += dt;
    if (alive || busy || herd.settling || fresh.current) {
      fresh.current = false;
      herd.write(m, homes, id => (runtime.isNear('pet:' + id) ? 'near' : 'far'), id => glad.current.get(id) ?? GLAD_SECONDS, clock.current, dt, still);
    }
    runtime.setMoving(MOVING, busy || herd.settling);
    const anchors: PetAnchor[] = [];
    for (const p of pets) {
      const at = m.get(p.id);
      if (!at) continue;
      const place = runtime.ornaments.get('pet:' + p.id);
      if (place) Object.assign(place, { x: at.x, y: at.y, z: at.z });
      const h = headOf(p.kind);
      hits.current.get(p.id)?.position.set(at.x, at.y + h / 2, at.z);
      // The name goes above the heart that comes up when a pet is stroked.
      spot.set(at.x, at.y + h + HEART_ROOM, at.z).project(camera);
      const anchor: PetAnchor = { id: p.id, x: ((spot.x + 1) / 2) * size.width, y: ((1 - spot.y) / 2) * size.height, visible: spot.z > -1 && spot.z < 1 && Math.abs(spot.x) < 1 && Math.abs(spot.y) < 1 };
      const goal = goals.get(p.id);
      if (goal) anchor.place = petPlace(goal, at);
      if (anchor.visible && keepsClear(p.kind, goal, at, goal?.person ? live.get(goal.person) : undefined)) anchor.keepClear = petBox(p.kind, at, camera, size);
      anchors.push(anchor);
    }
    onAnchors(anchors);
  });

  const click = (id: string) => (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > 4) return;
    e.stopPropagation();
    strokePet(id);
  };

  return (
    <group name="pets">
      <primitive object={herd.batch.object} />
      {/* What the pointer hits: never drawn, like the people's (scene/Person.tsx). */}
      {pets.map(p => (
        <mesh
          key={p.id}
          ref={el => {
            if (el) hits.current.set(p.id, el);
            else hits.current.delete(p.id);
          }}
          name={'hit-pet:' + p.id}
          visible={false}
          onClick={click(p.id)}
          onPointerOver={e => {
            e.stopPropagation();
            document.body.style.cursor = 'pointer';
            onHover(p.id);
          }}
          onPointerOut={() => {
            document.body.style.cursor = '';
            onHover(null);
          }}
        >
          <cylinderGeometry args={[PET_REGISTRY[p.kind].settled ? 0.2 : 0.17, 0.17, headOf(p.kind), 8]} />
        </mesh>
      ))}
    </group>
  );
}
