// One member as a person: a Kenney character that walks to its spot with soft easing and then sits or
// stands; types and leans while working; nods or shakes its head once when asked (personMotion.ts).
import { useCallback, useEffect, useMemo, useRef } from 'react';
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { isHandAid, isWheeled, WHEELED_Y, wheeledSpot } from '../logic/aids.ts';
import { DRESSING_WALK_SECONDS } from '../logic/wardrobe.ts';
import { SEAT_Y, type Spot } from '../logic/layout.ts';
import { statureOf } from '../logic/profile.ts';
import { useMemberAid } from '../hooks/useMemberProfile';
import { Accessories } from './Accessories';
import { AID_TURN } from './aids.ts';
import { keepAid, keepHeld, type HeldItem, type WornAid } from './dress';
import { lightMaterial, litMaterial, setLight, setSurface, whiteCorners } from './materials.ts';
import { useLoadedModel } from './Model';
import { OnePerson } from './onePerson.ts';
import { OneThing, useDisposed } from './OneThing';
import {
  CHEER_SECONDS, CLIPS, HoldingArm, TypingArms, baseClip, cheerSwing, emoteClip, emoteRepeats, hopHeight, nextGrip, onEmote, personSeed, reportWay, shareSkeletons, typingSwing, workLean,
  type ClipName, type Emote,
} from './personMotion';
import { useSceneRuntime } from './sceneContext';
import { placeOf, traveller, underWay, type Traveller } from './traffic.ts';

export { CLIPS } from './personMotion';

const STANDING_ANCHOR = 0.9;
const SITTING_ANCHOR = 0.78;
const FADE = 0.35;
const EMOTE_FADE = 0.12;

interface PersonProps {
  id: string;
  model: string;
  spot: Spot;
  /** Working at the desk: a small, slow lean towards the screen and typing arms while animations run. */
  working: boolean;
  /** Carries a folder (a hand-over, logic/handoff.ts): a small card held at the right hand, no shadow. */
  carrying?: boolean;
  selected: boolean;
  /** Being dressed: they hurry to the place they are shown at. */
  shown?: boolean;
  onPick: (id: string) => void;
}

/** The folder of a hand-over: held at the right hand, in front of the body, at hip height (block WU6). */
const FOLDER_AT: [number, number, number] = [0.14, 0.3, 0.1];
const FOLDER_COLOR = '#f2b84b';
function Folder({ id }: { id: string }) {
  const geometry = useMemo(() => whiteCorners(new THREE.BoxGeometry(0.13, 0.17, 0.02)), []);
  const material = useMemo(() => {
    const m = litMaterial({ roughness: 0.8 });
    setSurface(m, { color: FOLDER_COLOR });
    return m;
  }, []);
  useDisposed(geometry);
  useDisposed(material);
  return <OneThing geometry={geometry} material={material} position={FOLDER_AT} rotation={[0, 0, 0.15]} name={'folder:' + id} />;
}

/** The ring on the floor around whoever is selected, `y` above their own zero. */
function SelectionRing({ y }: { y: number }) {
  const geometry = useMemo(() => whiteCorners(new THREE.RingGeometry(0.3, 0.36, 48)), []);
  const material = useMemo(() => {
    const m = lightMaterial('over');
    setLight(m, { color: '#0284c7', opacity: 0.55 });
    return m;
  }, []);
  useDisposed(geometry);
  useDisposed(material);
  return <mesh geometry={geometry} material={material} rotation={[-Math.PI / 2, 0, 0]} position={[0, y, 0]} />;
}

export function Person({ id, model, spot: given, working, carrying = false, selected, shown = false, onPick }: PersonProps) {
  // What aid they use decides where they stop and how they move (logic/aids.ts).
  const aid = useMemberAid(id);
  const wheeled = isWheeled(aid);
  const spot = useMemo(() => (wheeled ? wheeledSpot(given) : given), [given, wheeled]);
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const loaded = useLoadedModel(model);
  const group = useRef<THREE.Group>(null);
  const self = useRef<Traveller>(traveller(id, spot));
  const seed = useMemo(() => personSeed(id), [id]);

  const rig = useMemo(() => {
    if (!loaded) return null;
    const root = cloneSkinned(loaded.gltf.scene);
    // Body and head share one skeleton (one bone texture per person instead of two).
    const skeletons = shareSkeletons(root);
    const holder = new THREE.Group();
    holder.name = 'person-body'; // turned by scene/SwingRide.tsx
    root.position.copy(loaded.offset);
    root.scale.set(...statureOf(model));
    holder.add(root);
    const mixer = new THREE.AnimationMixer(root);
    const actions = new Map<ClipName, THREE.AnimationAction>();
    for (const name of Object.values(CLIPS)) {
      const clip = loaded.gltf.animations.find(a => a.name === name);
      if (clip) actions.set(name, mixer.clipAction(clip));
    }
    const bone = (name: string) => skeletons[0]?.bones.find(b => b.name === name) ?? null;
    return { holder, mixer, actions, skeletons, one: OnePerson.of(root), arms: new TypingArms(bone('arm-left'), bone('arm-right')), holding: new HoldingArm(bone('arm-right')), leaning: new HoldingArm(bone('arm-left'), AID_TURN) };
  }, [loaded, model]);

  /** What the person has in the right hand (look slot `hand`), set by Accessories. */
  const held = useRef<HeldItem | null>(null);
  const hold = useCallback((item: HeldItem | null) => { held.current = item; }, []);
  const wornAid = useRef<WornAid | null>(null);
  const takeAid = useCallback((worn: WornAid | null) => { wornAid.current = worn; }, []);
  /** How much of the holding pose the right arm has (personMotion.ts nextGrip): a gesture takes it over smoothly. */
  const grip = useRef(1);

  const workingRef = useRef(working);
  useEffect(() => {
    workingRef.current = working;
    invalidate();
  }, [working, invalidate]);

  const aidRef = useRef(aid);
  useEffect(() => {
    aidRef.current = aid;
    invalidate();
  }, [aid, invalidate]);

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

  // One-shot emotes (personMotion.ts playEmote). The base clip keeps running underneath, so a seated person
  // nods while staying seated. A walking person plays it on arrival, but jumps for joy on the way: the moment
  // of a delivery is when everybody leaves the desks. Never with reduced motion.
  const emote = useRef<{ pending: Emote | null; action: THREE.AnimationAction | null; left: number }>({ pending: null, action: null, left: 0 });
  /** Seconds into a cheer, the jump (hopHeight) and the raised arms (cheerSwing), and the pose it began in. */
  const cheer = useRef<{ seconds: number; pose: Spot['pose'] }>({ seconds: CHEER_SECONDS, pose: 'stand' });
  useEffect(() => {
    const key = 'emote:' + id;
    const off = onEmote(id, name => {
      if (runtime.reducedMotion || !rig?.actions.has(name)) return false;
      emote.current.pending = name;
      runtime.setMoving(key, true);
      invalidate();
      return true;
    });
    return () => {
      off();
      emote.current = { pending: null, action: null, left: 0 };
      runtime.setMoving(key, false);
    };
  }, [id, runtime, invalidate, rig]);

  useEffect(() => {
    const one = self.current;
    runtime.traffic.join(one);
    return () => runtime.traffic.leave(one);
  }, [runtime]);

  // A new spot: walk there (or cut, with reduced motion or on first appearance).
  useEffect(() => {
    const one = self.current;
    runtime.traffic.aim(one, spot, wheeled, runtime.reducedMotion, shown ? DRESSING_WALK_SECONDS : undefined);
    const going = !!one.state.walk || !!one.asked;
    if (going) runtime.setMoving('walk:' + id, true);
    reportWay(id, going);
    invalidate();
  }, [spot, wheeled, shown, id, runtime, invalidate]);

  useEffect(() => {
    if (!rig) return;
    play(baseClip(underWay(self.current), placeOf(self.current)?.pose, aidRef.current));
    rig.mixer.update(0);
    invalidate();
    return () => {
      currentClip.current = null;
      emote.current.action = null;
      rig.mixer.stopAllAction();
      rig.mixer.uncacheRoot(rig.holder.children[0]);
      // The clone shares geometry and materials with the cached model (the cache frees those), but its
      // skeleton is its own: free the bone texture it uploaded.
      for (const skeleton of rig.skeletons) skeleton.dispose();
      rig.one?.dispose();
    };
    // play reads rig; re-run only when the rig changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rig, invalidate]);

  useEffect(() => {
    const g = group.current;
    if (!g) return;
    runtime.people.set(id, { group: g, anchorHeight: () => (placeOf(self.current)?.pose === 'sit' && (!underWay(self.current) || isWheeled(aidRef.current)) ? SITTING_ANCHOR : STANDING_ANCHOR) });
    return () => {
      runtime.people.delete(id);
      runtime.setMoving('walk:' + id, false);
      reportWay(id, false);
      runtime.setMoving('grip:' + id, false);
    };
  }, [id, runtime]);

  useFrame(({ clock }, rawDelta) => {
    const g = group.current;
    if (!g) return;
    const one = self.current;
    const s = one.state;
    // In place, one shared result: nothing is allocated per frame for a person who is not walking.
    const step = runtime.traffic.frame(one, rawDelta, clock.elapsedTime);
    runtime.setMoving('walk:' + id, !step.settled);
    if (step.arrived) reportWay(id, false);
    const target = placeOf(one) ?? spot;
    play(baseClip(underWay(one), target.pose, aid));
    // A wheelchair stays on the floor, whoever sits in it.
    const floor = wheeled ? WHEELED_Y * statureOf(model)[1] : s.y;
    g.position.set(s.pos.x, floor, s.pos.z);
    g.rotation.y = s.heading;
    if (!rig) return;
    const dt = Math.min(rawDelta, 0.1);

    // Emote: start once standing still, stop after its repeats.
    const e = emote.current;
    if (e.pending && (!s.walk || e.pending === CLIPS.jump)) {
      const pose = s.walk ? 'stand' : target.pose;
      const clip = emoteClip(e.pending, pose, aid);
      const action = rig.actions.get(clip);
      const jumps = e.pending === CLIPS.jump;
      e.pending = null;
      if (action && !runtime.reducedMotion) {
        cheer.current = { seconds: jumps ? 0 : CHEER_SECONDS, pose };
        e.action?.stop();
        action.reset().setLoop(THREE.LoopRepeat, emoteRepeats(clip));
        action.clampWhenFinished = false;
        action.fadeIn(EMOTE_FADE).play();
        e.action = action;
        e.left = Math.max(action.getClip().duration * emoteRepeats(clip), jumps ? CHEER_SECONDS : 0);
      } else runtime.setMoving('emote:' + id, false);
    }
    const c = cheer.current;
    if (c.seconds < CHEER_SECONDS) {
      c.seconds = runtime.reducedMotion ? CHEER_SECONDS : c.seconds + dt;
      g.position.y = floor + hopHeight(c.seconds, c.pose, aid);
    }
    if (e.action) {
      e.left -= dt;
      if (e.left <= 0 || runtime.reducedMotion) {
        e.action.stop();
        e.action = null;
        // On the floor before the frames may stop.
        c.seconds = CHEER_SECONDS;
        g.position.y = floor;
        runtime.setMoving('emote:' + id, false);
      }
    }

    // Working at the desk: lean gently towards the screen and type. Only while looping animations run and
    // never with reduced motion; otherwise the person sits upright and still.
    const typing = workingRef.current && !s.walk && target.pose === 'sit' && runtime.animate && !runtime.reducedMotion;
    const seconds = performance.now() / 1000;
    rig.holder.rotation.set(typing && !wheeled ? workLean(seconds) : 0, 0, 0);
    // With reduced motion the pose is applied but looping clips do not advance.
    // Last applied, first undone: during a cheer both turn the right arm.
    rig.leaning.reset();
    rig.holding.reset();
    rig.arms.reset();
    rig.mixer.update(runtime.animate || s.walk || e.action ? dt : 0);
    // The typing dip goes on top of the clip's arms (and is undone before the next mixer update).
    if (c.seconds < CHEER_SECONDS) rig.arms.apply(cheerSwing(c.seconds));
    else if (typing) rig.arms.apply(typingSwing(seconds, seed));
    // Something to hold: on the desk while sitting at it, otherwise in the hand (a gesture keeps the arm).
    const item = held.current;
    if (item) {
      grip.current = runtime.reducedMotion ? 1 : nextGrip(grip.current, !!e.action, dt);
      keepHeld(item, rig.holding, g, target, { walking: !!s.walk, gesturing: !!e.action, grip: grip.current });
    }
    // A cane or a crutch is in the left hand on the way and while standing, and put aside while sitting.
    if (isHandAid(aid)) {
      keepAid(wornAid.current, aid, rig.leaning, target, { walking: !!s.walk, swing: !runtime.reducedMotion, elapsed: s.walk?.elapsed ?? 0 });
    }
    runtime.setMoving('grip:' + id, !!item && !e.action && grip.current < 1);
    // Body, head, hat and cup are drawn as one mesh, as they are now.
    rig.one?.update(g);
  });

  const handleClick = (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > 4) return;
    e.stopPropagation();
    onPick(id);
  };

  return (
    <group ref={group} name={'person:' + id}>
      {rig && <primitive object={rig.holder} />}
      {rig && <Accessories id={id} model={model} root={rig.holder.children[0]} onHold={hold} onAid={takeAid} />}
      {carrying && <Folder id={id} />}
      {selected && <SelectionRing y={wheeled ? 0.012 - WHEELED_Y * statureOf(model)[1] : spot.pose === 'sit' ? 0.012 - SEAT_Y : 0.012} />}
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
