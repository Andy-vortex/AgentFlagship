// One member as a person: a Kenney character that walks to its spot with soft easing and then sits or
// stands; types and leans while working; nods or shakes its head once when asked (personMotion.ts).
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { SEAT_Y, type Spot } from '../logic/layout.ts';
import { lookupAsset } from '../logic/appearance.ts';
import { useMemberLook } from '../hooks/useMemberProfile';
import { Accessories } from './Accessories';
import { RUN_SPEED, type Act } from './acts.ts';
import { eyelids } from './closedEyes.ts';
import { hangFolder, keepHeld, type HeldItem } from './dress';
import { GestureRig, noteGesture, onGesture } from './gestures.ts';
import { useLoadedModel } from './Model';
import { cutMesh, looksWorried } from './meshCuts.ts';
import {
  CHEER_SECONDS, CLIPS, HoldingArm, TypingArms, baseClip, cheerSwing, emoteClip, emoteRepeats, hopHeight, nextGrip, onEmote, personSeed, restingAt, shareSkeletons, startWalk, advanceMotion, typingSwing, workLean,
  type ClipName, type Emote, type MotionState,
} from './personMotion';
import { PersonBody } from './personBody.ts';
import { useSceneRuntime } from './sceneContext';
import { hangSweat } from './sweat.ts';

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
  /** Something went wrong (`failed`): a drop of sweat runs down the temple; with reduced motion it stays there. */
  sweating?: boolean;
  /** The corners of the mouth down, the brows up (scene/meshCuts.ts). */
  worried?: boolean;
  /** Rests in the lunch break: asleep while sitting. */
  napping?: boolean;
  /** Never leaves the seat, not even for a hop (OfficeCanvas.tsx ScenePerson). */
  seatFixed?: boolean;
  /** What the person is at for a while (scene/acts.ts). */
  act?: Act;
  /** A place on the floor to keep looking at. */
  gaze?: { x: number; z: number };
  selected: boolean;
  onPick: (id: string) => void;
}

/** Where the hand is along the arm at bind pose (dress.ts GRIP), a little above it, and turned back so it faces ahead. */
const folderMatrix = (side: 'left' | 'right') => {
  const s = side === 'left' ? 1 : -1;
  return new THREE.Matrix4().makeRotationY(1.05 * s).setPosition(0.275 * s, 0.075, 0.03);
};
/** One white point: with a picture on it the ring is drawn by the same program as the shadow under the room (FloatShadow in Room.tsx). */
const WHITE_POINT = new Uint8Array([255, 255, 255, 255]);

export function Person({ id, model, spot, working, carrying = false, sweating = false, worried = false, napping = false, seatFixed = false, act, gaze, selected, onPick }: PersonProps) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const scene = useThree(s => s.scene);
  const loaded = useLoadedModel(model);
  const group = useRef<THREE.Group>(null);
  const state = useRef<MotionState & { at: Spot | null }>({ ...restingAt(spot), at: null });
  const seed = useMemo(() => personSeed(id), [id]);

  const rig = useMemo(() => {
    if (!loaded) return null;
    const root = cloneSkinned(loaded.gltf.scene);
    // Body and head share one skeleton (one bone texture per person instead of two).
    const skeletons = shareSkeletons(root);
    const eyes = eyelids(root);
    const holder = new THREE.Group();
    root.position.copy(loaded.offset);
    holder.add(root);
    const mixer = new THREE.AnimationMixer(root);
    const actions = new Map<ClipName, THREE.AnimationAction>();
    for (const name of Object.values(CLIPS)) {
      const clip = loaded.gltf.animations.find(a => a.name === name);
      if (clip) actions.set(name, mixer.clipAction(clip));
    }
    const bone = (name: string) => skeletons[0]?.bones.find(b => b.name === name) ?? null;
    return { holder, mixer, actions, skeletons, eyes, arms: new TypingArms(bone('arm-left'), bone('arm-right')), holding: new HoldingArm(bone('arm-right')), gestures: new GestureRig(bone, loaded.gltf.animations), bone };
  }, [loaded]);

  /** What the person has in the right hand (look slot `hand`), set by Accessories. */
  const held = useRef<HeldItem | null>(null);
  const hold = useCallback((item: HeldItem | null) => { held.current = item; }, []);
  /** How much of the holding pose the right arm has (personMotion.ts nextGrip): a gesture takes it over smoothly. */
  const grip = useRef(1);

  const workingRef = useRef(working);
  useEffect(() => {
    workingRef.current = working;
    invalidate();
  }, [working, invalidate]);

  // ---- Gestures, acts and where the head looks (block SW-F: scene/gestures.ts, scene/acts.ts) ----
  const headKey = useMemberLook(id).head;
  const headphones = useMemo(() => {
    const e = lookupAsset(headKey, 'head');
    return e?.kind === 'procedural' && e.shape === 'headphones';
  }, [headKey]);
  const [body] = useState(() => new PersonBody(id, runtime));
  useEffect(() => {
    body.want({ act, gaze, carrying, headphones, napping, seatFixed }, held.current !== null);
    invalidate();
  }, [body, act, gaze, carrying, headphones, napping, seatFixed, invalidate]);
  useEffect(() => {
    const off = onGesture(id, cue => {
      if (!rig || !body.take(cue)) return false;
      invalidate();
      return true;
    });
    return () => {
      off();
      body.stop();
    };
  }, [id, body, invalidate, rig]);

  // The folder hangs in the hand, so it goes where the arm goes.
  useEffect(() => {
    if (!rig || !carrying) return;
    const side = body.side;
    const arm = rig.bone('arm-' + side);
    if (!arm) return;
    const folder = hangFolder(scene, arm);
    folder.matrix.copy(folderMatrix(side));
    invalidate();
    return () => {
      folder.remove();
      invalidate();
    };
  }, [rig, scene, carrying, body, invalidate]);

  useEffect(() => {
    const head = rig?.bone('head');
    if (!head || !sweating) return;
    const drop = hangSweat(scene, head);
    body.sweats(drop);
    invalidate();
    return () => {
      body.sweats(null);
      drop.remove();
      invalidate();
    };
  }, [rig, scene, sweating, body, invalidate]);

  // The face of somebody whose work went wrong; a still picture too, so it is there with reduced motion.
  useLayoutEffect(() => {
    const head = worried ? rig?.holder.getObjectByName('head-mesh') as THREE.SkinnedMesh | undefined : undefined;
    if (!head) return;
    const undo = cutMesh(head, { worried: true });
    noteGesture(id, looksWorried(head) ? 'worried' : 'smiling');
    invalidate();
    return () => {
      undo();
      noteGesture(id, looksWorried(head) ? 'worried' : 'smiling');
      invalidate();
    };
  }, [rig, id, worried, invalidate]);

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

  // A new spot: walk there (or cut, with reduced motion or on first appearance).
  useEffect(() => {
    const s = state.current;
    if (!s.at || runtime.reducedMotion) {
      Object.assign(s, restingAt(spot));
    } else if (Math.hypot(s.at.x - spot.x, s.at.z - spot.z) > 1e-3) {
      s.walk = startWalk(s, s.at, spot);
      runtime.setMoving('walk:' + id, true);
    }
    s.at = spot;
    invalidate();
  }, [spot, id, runtime, invalidate]);

  useEffect(() => {
    if (!rig) return;
    const s = state.current;
    play(baseClip(!!s.walk, s.at?.pose));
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
      runtime.setMoving('grip:' + id, false);
    };
  }, [id, runtime]);

  useFrame(({ camera }, rawDelta) => {
    const g = group.current;
    if (!g) return;
    const s = state.current;
    const target = s.at ?? spot;
    // In place, one shared result: nothing is allocated per frame for a person who is not walking.
    const step = advanceMotion(s, target, rawDelta);
    runtime.setMoving('walk:' + id, !step.settled);
    play(baseClip(!!s.walk || body.running, target.pose));
    g.position.set(s.pos.x, s.y, s.pos.z);
    g.rotation.y = s.heading;
    if (!rig) return;
    const dt = Math.min(rawDelta, 0.1);

    // Emote: start once standing still, stop after its repeats.
    const e = emote.current;
    if (e.pending && (!s.walk || e.pending === CLIPS.jump)) {
      const pose = s.walk ? 'stand' : target.pose;
      const asked = emoteClip(e.pending, pose);
      // The folder is in the left hand when the right one holds something: then that one hands it over.
      const clip = asked === CLIPS.wave && body.handsOverLeft ? CLIPS.waveLeft : asked;
      const action = rig.actions.get(clip);
      const jumps = e.pending === CLIPS.jump;
      e.pending = null;
      if (action && !runtime.reducedMotion) {
        cheer.current = { seconds: jumps ? 0 : CHEER_SECONDS, pose };
        e.action?.stop();
        action.reset().setLoop(THREE.LoopRepeat, emoteRepeats(asked));
        action.clampWhenFinished = false;
        action.fadeIn(EMOTE_FADE).play();
        e.action = action;
        e.left = Math.max(action.getClip().duration * emoteRepeats(asked), jumps ? CHEER_SECONDS : 0);
      } else runtime.setMoving('emote:' + id, false);
    }
    const c = cheer.current;
    if (c.seconds < CHEER_SECONDS) {
      c.seconds = runtime.reducedMotion ? CHEER_SECONDS : c.seconds + dt;
      g.position.y = s.y + (seatFixed ? 0 : hopHeight(c.seconds, c.pose));
    }
    if (e.action) {
      e.left -= dt;
      if (e.left <= 0 || runtime.reducedMotion) {
        e.action.stop();
        e.action = null;
        // On the floor before the frames may stop.
        c.seconds = CHEER_SECONDS;
        g.position.y = s.y;
        runtime.setMoving('emote:' + id, false);
      }
    }

    // Working at the desk: lean gently towards the screen and type. Only while looping animations run and
    // never with reduced motion; otherwise the person sits upright and still.
    const typing = workingRef.current && !s.walk && target.pose === 'sit' && runtime.animate && !runtime.reducedMotion;
    const seconds = performance.now() / 1000;
    rig.holder.rotation.set(typing ? workLean(seconds) : 0, 0, 0);
    // With reduced motion the pose is applied but looping clips do not advance.
    // Last applied, first undone: during a cheer both turn the right arm.
    rig.holding.reset();
    rig.gestures.reset();
    rig.arms.reset();
    const running = body.running && !s.walk;
    rig.mixer.update(runtime.animate || s.walk || e.action ? (running ? dt * RUN_SPEED : dt) : 0);
    // The typing dip goes on top of the clip's arms (and is undone before the next mixer update).
    if (c.seconds < CHEER_SECONDS) rig.arms.apply(cheerSwing(c.seconds));
    else if (typing) rig.arms.apply(typingSwing(seconds, seed));
    const hands = body.frame(rig, g, camera, s, target, { dt, seconds, typing, emoting: !!e.action || e.pending !== null, handFull: !!held.current && !(target.kind === 'desk' && target.pose === 'sit') });
    if (rig.eyes(body.asleep)) noteGesture(id, body.asleep ? 'eyes-shut' : 'eyes-open');
    // Something to hold: on the desk while sitting at it, otherwise in the hand (a gesture keeps the arm).
    const item = held.current;
    if (item) {
      grip.current = runtime.reducedMotion ? 1 : nextGrip(grip.current, !!e.action || hands, dt);
      keepHeld(item, rig.holding, g, target, { walking: !!s.walk, gesturing: !!e.action || hands, grip: grip.current });
    }
    runtime.setMoving('grip:' + id, !!item && !e.action && !hands && grip.current < 1);
  });

  const handleClick = (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > 4) return;
    e.stopPropagation();
    onPick(id);
  };

  return (
    <group ref={group} name={'person:' + id}>
      {rig && <primitive object={rig.holder} />}
      {rig && <Accessories id={id} model={model} root={rig.holder.children[0]} onHold={hold} />}
      {selected && (
        <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, spot.pose === 'sit' ? 0.012 - SEAT_Y : 0.012, 0]} receiveShadow={false}>
          <ringGeometry args={[0.3, 0.36, 48]} />
          <meshBasicMaterial color="#0284c7" transparent opacity={0.55} depthWrite={false}>
            <dataTexture attach="map" args={[WHITE_POINT, 1, 1]} needsUpdate />
          </meshBasicMaterial>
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
