// One member as a person: a Kenney character that walks to its spot with soft easing and then sits or
// stands; types and leans while working; nods or shakes its head once when asked (personMotion.ts).
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { setDrinking } from '../logic/drinking.ts';
import { footingOf, howTo, isHandAid, isWheeled, WHEELED_Y, wheeledSpot } from '../logic/aids.ts';
import { DRESSING_WALK_SECONDS } from '../logic/wardrobe.ts';
import { SEAT_Y, type Spot } from '../logic/layout.ts';
import { lookupAsset } from '../logic/appearance.ts';
import { MovingBoundsCache, PersonBoundsCache } from '../logic/personPick.ts';
import { statureOf } from '../logic/profile.ts';
import { useMemberAid, useMemberLook } from '../hooks/useMemberProfile';
import { Accessories } from './Accessories';
import { RUN_SPEED, type Act } from './acts.ts';
import { AID_TURN } from './aids.ts';
import { eyelids } from './closedEyes.ts';
import { hangFolder, keepAid, keepHeld, type HeldItem, type WornAid } from './dress';
import { GestureRig, noteGesture, onGesture } from './gestures.ts';
import { lightMaterial, setLight, whiteCorners } from './materials.ts';
import { useLoadedModel } from './Model';
import { cutMesh, looksWorried } from './meshCuts.ts';
import { OnePerson } from './onePerson.ts';
import { useDisposed } from './OneThing';
import { measurePersonLocalBounds } from './personBounds.ts';
import {
  CHEER_SECONDS, CLIPS, HoldingArm, TypingArms, baseClip, cheerSwing, emoteClip, emoteRepeats, hopHeight, nextGrip, onEmote, personSeed, reportWay, shareSkeletons, typingSwing, workLean,
  type ClipName, type Emote,
} from './personMotion';
import { FIRST_STEP, PersonBody } from './personBody.ts';
import { hasArmTurn, letGoOfArm } from './routineHand.ts';
import { useSceneRuntime } from './sceneContext';
import { hangSweat } from './sweat.ts';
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
  /** Something went wrong (`failed`): a drop of sweat runs down the temple; with reduced motion it stays there. */
  sweating?: boolean;
  /** The corners of the mouth down, the brows up (scene/meshCuts.ts). */
  worried?: boolean;
  /** Never leaves the seat, not even for a hop (OfficeCanvas.tsx ScenePerson). */
  seatFixed?: boolean;
  /** Their task is halted: nothing looks like work. */
  halted?: boolean;
  /** What the person is at for a while (scene/acts.ts). */
  act?: Act;
  /** A place on the floor to keep looking at. */
  gaze?: { x: number; z: number };
  selected: boolean;
  /** Being dressed: they hurry to the place they are shown at. */
  shown?: boolean;
  /** Picking is handled by scene/PersonPicker.tsx; kept optional for callers and scene tests. */
  onPick?: (id: string) => void;
}

/** In the fist, which closes around its lower part (dress.ts GRIP is where the hand is along the arm), and turned back so it faces ahead. */
const folderMatrix = (side: 'left' | 'right') => {
  const s = side === 'left' ? 1 : -1;
  return new THREE.Matrix4().makeRotationY(1.05 * s).setPosition(0.262 * s, 0.04, 0.01);
};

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

export function PeopleDriver() {
  const runtime = useSceneRuntime();
  useFrame(({ camera, clock }, rawDelta) => {
    runtime.tickPeople(camera, clock, rawDelta);
  });
  return null;
}

function StandalonePersonTick({ tickRef }: { tickRef: { current: (camera: THREE.Camera, clock: THREE.Clock, rawDelta: number) => void } }) {
  useFrame(({ camera, clock }, rawDelta) => {
    tickRef.current(camera, clock, rawDelta);
  });
  return null;
}

export function Person({ id, model, spot: given, working, carrying = false, sweating = false, worried = false, seatFixed = false, halted = false, act, gaze, selected, shown = false }: PersonProps) {
  // What aid they use decides where they stop and how they move (logic/aids.ts).
  const aid = useMemberAid(id);
  const wheeled = isWheeled(aid);
  const spot = useMemo(() => (wheeled ? wheeledSpot(given) : given), [given, wheeled]);
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const scene = useThree(s => s.scene);
  const loaded = useLoadedModel(model);
  const group = useRef<THREE.Group>(null);
  const self = useRef<Traveller>(traveller(id, spot));
  const seed = useMemo(() => personSeed(id), [id]);

  const rig = useMemo(() => {
    if (!loaded) return null;
    const root = cloneSkinned(loaded.gltf.scene);
    // Body and head share one skeleton (one bone texture per person instead of two).
    const skeletons = shareSkeletons(root);
    const eyes = eyelids(root);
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
    return { holder, mixer, actions, skeletons, eyes, one: OnePerson.of(root), arms: new TypingArms(bone('arm-left'), bone('arm-right')), holding: new HoldingArm(bone('arm-right')), gestures: new GestureRig(bone, loaded.gltf.animations), bone, armRight: bone('arm-right'), leaning: new HoldingArm(bone('arm-left'), AID_TURN) };
  }, [loaded, model]);

  /** What the person has in the right hand (look slot `hand`), set by Accessories. */
  const dirty = useRef(true);
  const oneDirty = useRef(true);
  const lastSettled = useRef(false);
  const lastAnimate = useRef(runtime.animate);
  const lastReducedMotion = useRef(runtime.reducedMotion);
  const held = useRef<HeldItem | null>(null);
  const hold = useCallback((item: HeldItem | null) => {
    held.current = item;
    dirty.current = true;
    oneDirty.current = true;
  }, []);
  const wornAid = useRef<WornAid | null>(null);
  const takeAid = useCallback((worn: WornAid | null) => {
    wornAid.current = worn;
    dirty.current = true;
    oneDirty.current = true;
  }, []);
  const onDress = useCallback(() => {
    dirty.current = true;
    oneDirty.current = true;
  }, []);
  /** How much of the holding pose the right arm has (personMotion.ts nextGrip): a gesture takes it over smoothly. */
  const grip = useRef(1);

  const workingRef = useRef(working);
  useEffect(() => {
    workingRef.current = working;
    dirty.current = true;
    invalidate();
  }, [working, invalidate]);

  // ---- Gestures, acts and where the head looks (block SW-F: scene/gestures.ts, scene/acts.ts) ----
  const look = useMemberLook(id);
  const headKey = look.head;
  const boundsCache = useRef(new PersonBoundsCache());
  const boundsVersion = useRef(0);
  const liveFrame = useRef(0);
  const movingBounds = useRef(new MovingBoundsCache());
  const rigRef = useRef(rig);
  const outfitKey = `${model}|${look.top ?? ''}|${look.bottom ?? ''}|${look.head ?? ''}|${look.face ?? ''}|${look.hand ?? ''}|${aid ?? ''}|${carrying ? 1 : 0}`;
  const outfitKeyRef = useRef(outfitKey);
  useEffect(() => {
    rigRef.current = rig;
    outfitKeyRef.current = outfitKey;
    boundsCache.current.invalidate();
    movingBounds.current.invalidate();
    boundsVersion.current += 1;
    dirty.current = true;
    oneDirty.current = true;
  }, [outfitKey, rig]);
  const headphones = useMemo(() => {
    const e = lookupAsset(headKey, 'head');
    return e?.kind === 'procedural' && e.shape === 'headphones';
  }, [headKey]);
  const [body] = useState(() => new PersonBody(id, runtime));
  useEffect(() => {
    body.want({ act, gaze, carrying, headphones, aid, seatFixed, stopped: halted || worried, stature: statureOf(model) }, held.current !== null);
    dirty.current = true;
    invalidate();
  }, [body, act, gaze, carrying, headphones, seatFixed, halted, worried, aid, model, invalidate]);
  // The cup over the name tag goes with the sip, and with nothing else (logic/bubbles.ts withDrinking).
  useEffect(() => {
    setDrinking(id, act === 'sip');
    return () => setDrinking(id, false);
  }, [id, act]);
  useEffect(() => {
    const off = onGesture(id, cue => {
      if (!rig || !body.take(cue)) return false;
      dirty.current = true;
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
    const side = body.folderHand;
    const arm = rig.bone('arm-' + side);
    if (!arm) return;
    const folder = hangFolder(scene, arm);
    folder.matrix.copy(folderMatrix(side));
    dirty.current = true;
    oneDirty.current = true;
    invalidate();
    return () => {
      folder.remove();
      dirty.current = true;
      oneDirty.current = true;
      invalidate();
    };
  }, [rig, scene, carrying, body, invalidate]);

  useEffect(() => {
    const head = rig?.bone('head');
    if (!head || !sweating) return;
    const drop = hangSweat(scene, head);
    body.sweats(drop);
    dirty.current = true;
    invalidate();
    return () => {
      body.sweats(null);
      drop.remove();
      dirty.current = true;
      invalidate();
    };
  }, [rig, scene, sweating, body, invalidate]);

  // The face of somebody whose work went wrong; a still picture too, so it is there with reduced motion.
  useLayoutEffect(() => {
    const head = worried ? rig?.holder.getObjectByName('head-mesh') as THREE.SkinnedMesh | undefined : undefined;
    if (!head) return;
    const undo = cutMesh(head, { worried: true });
    noteGesture(id, looksWorried(head) ? 'worried' : 'smiling');
    dirty.current = true;
    oneDirty.current = true;
    invalidate();
    return () => {
      undo();
      noteGesture(id, looksWorried(head) ? 'worried' : 'smiling');
      dirty.current = true;
      oneDirty.current = true;
      invalidate();
    };
  }, [rig, id, worried, invalidate]);

  const aidRef = useRef(aid);
  useEffect(() => {
    aidRef.current = aid;
    dirty.current = true;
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
    boundsVersion.current += 1;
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
      dirty.current = true;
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
    dirty.current = true;
    lastSettled.current = false;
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
    dirty.current = true;
    oneDirty.current = true;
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
    const isSitting = () => placeOf(self.current)?.pose === 'sit' && (!underWay(self.current) || isWheeled(aidRef.current));
    const bodyBounds = (exact = false) => {
      // While moving or playing a one-shot emote, bones shift every frame; throttle hover re-measures
      // to once every MOVING_BOUNDS_STRIDE frames, while click/press (`exact = true`) always measures fresh.
      if (underWay(self.current) || emote.current.action !== null) {
        return movingBounds.current.get(liveFrame.current, exact, () => {
          boundsCache.current.invalidate();
          return measurePersonLocalBounds(g);
        });
      }
      const pose = isSitting() ? 'sit' : 'stand';
      const clip = currentClip.current ?? '';
      const meshGeom = rigRef.current?.one?.mesh.geometry.uuid ?? '';
      const key = `${pose}|${clip}|${outfitKeyRef.current}|${meshGeom}`;
      return boundsCache.current.get(key, () => measurePersonLocalBounds(g));
    };
    runtime.people.set(id, { group: g, anchorHeight: () => (isSitting() ? SITTING_ANCHOR : STANDING_ANCHOR), pose: () => (isSitting() ? 'sit' : 'stand'), bodyBounds, boundsVersion: () => boundsVersion.current });
    return () => {
      runtime.people.delete(id);
      runtime.setMoving('walk:' + id, false);
      reportWay(id, false);
      runtime.setMoving('grip:' + id, false);
    };
  }, [id, runtime]);

  const tickRef = useRef<(camera: THREE.Camera, clock: THREE.Clock, rawDelta: number) => void>(() => {});
  useLayoutEffect(() => {
    tickRef.current = (camera: THREE.Camera, clock: THREE.Clock, rawDelta: number) => {
    liveFrame.current += 1;
    const g = group.current;
    if (!g) return;
    const one = self.current;
    const s = one.state;
    const e = emote.current;
    const c = cheer.current;
    const animate = runtime.animate;
    const reducedMotion = runtime.reducedMotion;
    if (animate !== lastAnimate.current || reducedMotion !== lastReducedMotion.current) {
      lastAnimate.current = animate;
      lastReducedMotion.current = reducedMotion;
      dirty.current = true;
    }
    if (
      !dirty.current
      && !oneDirty.current
      && rig !== null
      && lastSettled.current
      && s.walk === null
      && one.asked === null
      && e.pending === null
      && e.action === null
      && c.seconds >= CHEER_SECONDS
      && (!animate || reducedMotion)
      && !body.needsFrame
      && !(held.current && grip.current < 1)
      && !hasArmTurn(rig.armRight)
    ) {
      return;
    }
    dirty.current = false;
    // In place, one shared result: nothing is allocated per frame for a person who is not walking.
    const step = runtime.traffic.frame(one, rawDelta, clock.elapsedTime);
    lastSettled.current = step.settled;
    runtime.setMoving('walk:' + id, !step.settled);
    if (step.arrived) reportWay(id, false);
    const target = placeOf(one) ?? spot;
    play(baseClip(underWay(one) || body.running, target.pose, aid));
    // A wheelchair stays on the floor, whoever sits in it.
    const floor = wheeled ? WHEELED_Y * statureOf(model)[1] : s.y;
    g.position.set(s.pos.x, floor, s.pos.z);
    g.rotation.y = s.heading;
    if (!rig) return;
    // What is under way goes by the clock, however few the frames (scene/personBody.ts); after a rest nothing jumps ahead.
    const dt = e.action ? rawDelta : Math.min(rawDelta, FIRST_STEP);

    // Emote: start once standing still, stop after its repeats.
    if (e.pending && (!s.walk || e.pending === CLIPS.jump)) {
      const pose = s.walk ? 'stand' : target.pose;
      const asked = emoteClip(e.pending, pose, aid);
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
    const ch = cheer.current;
    if (ch.seconds < CHEER_SECONDS) {
      ch.seconds = runtime.reducedMotion ? CHEER_SECONDS : ch.seconds + dt;
      g.position.y = floor + (seatFixed ? 0 : hopHeight(ch.seconds, ch.pose, aid));
    }
    if (e.action) {
      e.left -= dt;
      if (e.left <= 0 || runtime.reducedMotion) {
        e.action.stop();
        e.action = null;
        // On the floor before the frames may stop.
        ch.seconds = CHEER_SECONDS;
        g.position.y = floor;
        runtime.setMoving('emote:' + id, false);
      }
    }

    // Working at the desk: lean gently towards the screen and type. Only while looping animations run and
    // never with reduced motion; otherwise the person sits upright and still.
    const typing = workingRef.current && !s.walk && target.pose === 'sit' && runtime.animate && !runtime.reducedMotion;
    const seconds = performance.now() / 1000;
    rig.holder.rotation.set(typing && howTo('lean', footingOf(aid, true)) === 'do' ? workLean(seconds) : 0, 0, 0);
    // With reduced motion the pose is applied but looping clips do not advance.
    // Last applied, first undone: a thing in the hand (RoutineProps.tsx) and during a cheer several of these turn one arm.
    letGoOfArm(rig.armRight);
    rig.leaning.reset();
    rig.holding.reset();
    rig.gestures.reset();
    rig.arms.reset();
    const running = body.running && !s.walk;
    rig.mixer.update(runtime.animate || s.walk || e.action ? (running ? dt * RUN_SPEED : dt) : 0);
    // The typing dip goes on top of the clip's arms (and is undone before the next mixer update).
    if (ch.seconds < CHEER_SECONDS) rig.arms.apply(cheerSwing(ch.seconds));
    else if (typing) rig.arms.apply(typingSwing(seconds, seed));
    const hands = body.frame(rig, g, camera, s, target, { dt: rawDelta, seconds, typing, emoting: !!e.action || e.pending !== null, handFull: !!held.current && !(target.kind === 'desk' && target.pose === 'sit') });
    if (rig.eyes(body.asleep)) noteGesture(id, body.asleep ? 'eyes-shut' : 'eyes-open');
    // Something to hold: on the desk while sitting at it, otherwise in the hand (a gesture keeps the arm).
    const item = held.current;
    if (item) {
      // One hand on the cane, a folder in the other: the cup waits until it is handed over.
      item.mesh.visible = !(carrying && body.folderHand === 'right');
      grip.current = runtime.reducedMotion ? 1 : nextGrip(grip.current, !!e.action || hands, dt);
      keepHeld(item, rig.holding, g, target, { walking: !!s.walk, gesturing: !!e.action || hands, grip: grip.current });
    }
    // A cane or a crutch is in the left hand on the way and while standing, and put aside while sitting.
    if (isHandAid(aid)) {
      keepAid(wornAid.current, aid, rig.leaning, target, { walking: !!s.walk, swing: !runtime.reducedMotion, elapsed: s.walk?.elapsed ?? 0, inPod: act === 'nap' });
    }
    runtime.setMoving('grip:' + id, !!item && !e.action && !hands && grip.current < 1);
    // Body, head, hat and cup are drawn as one mesh, as they are now.
    if (oneDirty.current) {
      oneDirty.current = false;
      rig.one?.update(g);
    }
    };
  });

  useEffect(() => {
    const tick = (camera: THREE.Camera, clock: THREE.Clock, rawDelta: number) => {
      tickRef.current(camera, clock, rawDelta);
    };
    runtime.personTicks.set(id, tick);
    return () => {
      if (runtime.personTicks.get(id) === tick) runtime.personTicks.delete(id);
    };
  }, [id, runtime]);

  return (
    <group ref={group} name={'person:' + id}>
      {!runtime.hasPeopleDriver && <StandalonePersonTick tickRef={tickRef} />}
      {rig && <primitive object={rig.holder} />}
      {rig && <Accessories id={id} model={model} root={rig.holder.children[0]} onHold={hold} onAid={takeAid} onDress={onDress} hideHeadwear={act === 'nap'} />}
      {selected && <SelectionRing y={wheeled ? 0.012 - WHEELED_Y * statureOf(model)[1] : spot.pose === 'sit' ? 0.012 - SEAT_Y : 0.012} />}
    </group>
  );
}
