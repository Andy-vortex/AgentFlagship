// The WebGL part of the office: a transparent canvas, rendered on demand, only while the view is visible.
import { useEffect, useMemo, useRef, useState } from 'react';
import { addAfterEffect, addEffect, Canvas, useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { whatLives } from '../logic/alive.ts';
import { benchOverride, quietOverride } from '../logic/demoTeam.ts';
import { FramePace, type PaceMode } from '../logic/framePace.ts';
import { combinePasses, renderTargetBytes, textureBytes, type GpuBytesEstimate } from '../logic/frameStats.ts';
import type { RoomPlan, Spot, Vec2 } from '../logic/layout.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';
import { floorOf } from '../logic/wheelRoute.ts';
import type { LightState, SkyState } from '../logic/lighting.ts';
import type { OfficeDecor } from '../logic/decor.ts';
import type { Placement } from '../logic/furniture.ts';
import type { DeskGear } from '../logic/gear.ts';
import type { MemberPosition } from '../logic/positions.ts';
import { canBeCheaper, isSimplest, type Quality } from '../logic/quality.ts';
import { headBox, type Rect, type TagInput } from '../logic/tags.ts';
import type { CameraCommand } from '../logic/cameraControl.ts';
import type { HabitId } from '../logic/habits.ts';
import type { RoutineAct, RoutineProp } from '../logic/routine.ts';
import { CameraRig, type CameraReport } from './CameraRig';
import type { CameraOrder } from '../hooks/useCameraOrders.ts';
import { Confetti } from './Confetti';
import { dressingSpot } from '../logic/wardrobe.ts';
import { ChestBadges } from './ChestBadges';
import { DetailDriver } from './DetailDriver';
import { Lights } from './Lights';
import { hangingIn } from './hanging.ts';
import { ModelCache, disposeObject } from './modelCache';
import { Person } from './Person';
import { Pets, type PetsProps } from './Pets';
import { Room, type DeskView } from './Room';
import { HabitTokens, RoutineProps } from './RoutineProps';
import { SwingRide } from './SwingRide';
import { WALL_H } from './instancing.ts';
import { roomPalette, type RoomTheme } from './palette.ts';
import { setRimLight } from './rimLight.ts';
import { PictureClock, shadowPassOf } from './pictureCost.ts';
import { createSafePointerEvents, setupOfficeCanvas } from './safeEvents.ts';
import { SceneContext, SceneRuntime, useSceneRuntime } from './sceneContext';

export interface ScenePerson {
  id: string;
  model: string;
  spot: Spot;
  working: boolean;
  /** As they were when the connection to the kernel went down: nobody is really there (logic/alive.ts). */
  away?: boolean;
  /** Carries a folder to a colleague (logic/handoff.ts, block WU6). */
  carrying?: boolean;
  /** What the body does where it is (scene/acts.ts), and what is in the right hand for it (logic/routine.ts, block U8). */
  act?: RoutineAct;
  prop?: RoutineProp;
  /** A drop of sweat (`failed`), and where they keep looking (block SW-F). */
  sweating?: boolean;
  /** A worried face (`failed`, everybody; the drops are only for the first few). */
  worried?: boolean;
  /**
   * Their seat goes nowhere and they never leave it for a gesture (a wheelchair, block SW-C): they celebrate and roll up
   * their sleeves where they sit, no chair rolls back, nothing lifts them off the floor.
   */
  seatFixed?: boolean;
  /** Their task is halted (logic/members.ts isHalted): nothing looks like work. */
  halted?: boolean;
  gaze?: { x: number; z: number };
}

export interface OfficeCanvasProps {
  people: readonly ScenePerson[];
  plan: OfficePlan;
  desks: readonly DeskView[];
  pieces: ReadonlyArray<{ id: string; model: string; at: Placement; scale: number }>;
  /** Chairs and stools a wheelchair stands in the place of (logic/wheelRoom.ts). */
  taken: readonly Vec2[];
  light: LightState;
  /** The little habit of each member (logic/habits.ts): one small thing on their desk. */
  habits: ReadonlyMap<string, HabitId>;
  /** What is put up in the room, and the sky outside the windows (block U3). */
  decor: OfficeDecor;
  sky: SkyState;
  waitingCount: number;
  /** Dark app theme: the same daylight, shown a little softer so the room does not glare on a dark page. */
  dark: boolean;
  quality: Quality;
  visible: boolean;
  reducedMotion: boolean;
  selectedId: string | null;
  /** Who is being dressed or tries something on: they come to where they can be seen (logic/wardrobe.ts dressingSpot). */
  shownId?: string | null;
  resetToken: number;
  /** Width covered by the card or panel on the right, in CSS pixels. */
  insetRight: number;
  /** Height in CSS pixels covered by the toolbar at the top; the camera frames below it. */
  insetTop?: number;
  /** Zone jump or keyboard camera move (CameraRig). */
  cameraCommand?: CameraCommand | null;
  /** The numbers the camera was asked for with (CameraRig). */
  cameraOrder?: CameraOrder;
  /** Where the camera ended up after a move (CameraRig). */
  onCameraReport?: (report: CameraReport) => void;
  /** Bumped by the view on any change or pointer activity: the loops run a little faster for a while after it (logic/framePace.ts). */
  activityToken: string;
  /** Position badges to wear on the chest, by member id. */
  positions: ReadonlyMap<string, MemberPosition>;
  /** Confetti over this part of the floor (block U17); null: none. */
  confetti?: { seed: number; area: Bounds } | null;
  onConfettiDone?: () => void;
  onPick: (id: string) => void;
  /** Who of those that would be asleep is up or moves at this moment (scene/acts.ts asleepInPicture). */
  onStirring?: (ids: ReadonlySet<string>) => void;
  onAnchors: (anchors: TagInput[], view: { width: number; height: number }) => void;
  /** Optional ref populated with a cached reader that projects the room's 8 corners to view CSS pixels. */
  roomBoundsReaderRef?: { current: (() => Rect | null) | null };
  onContextLost: () => void;
  onRenderer: (info: { software: boolean }) => void;
  onFrameTiming: (averageMs: number) => void;
  /** An office left alone costs too much even at the lowest rate: a lower quality, please (logic/framePace.ts). */
  onTooDear: () => void;
  /** The pictures have been cheap for a while: a step up again, as far as the level this device began with. */
  onCheap: () => void;
  bestLevel: number;
  /** The door leaf stands open (hooks/useIdleMotion: somebody comes in or goes out; block WU6b). */
  doorOpen?: boolean;
  /** The members' own desk equipment (block U12c). */
  gear?: ReadonlyMap<string, DeskGear>;
  /** Who has which executive office (L6). */
  offices?: ReadonlyMap<string, number>;
  /** The company's pets (block U9); absent: none. */
  pets?: PetsProps;
}

function setExposure(gl: THREE.WebGLRenderer, exposure: number) {
  gl.toneMappingExposure = exposure;
}

interface StatsWindow { __AO_OFFICE3D_STATS__?: Record<string, unknown> }

function recordStats(key: string, gl: THREE.WebGLRenderer, extra: Record<string, unknown> = {}) {
  const w = window as unknown as StatsWindow;
  const m = gl.info.memory;
  const programs = gl.info.programs ?? [];
  w.__AO_OFFICE3D_STATS__ = { ...(w.__AO_OFFICE3D_STATS__ ?? {}), [key]: {
    geometries: m.geometries, textures: m.textures, programs: programs.length,
    // Which materials the remaining programs belong to (for example the shadow pass's own depth material).
    programNames: programs.map(p => p.name), ...extra, at: Date.now(),
  } };
}

function publishStats(entries: Record<string, unknown>) {
  const w = window as unknown as StatsWindow;
  w.__AO_OFFICE3D_STATS__ = { ...(w.__AO_OFFICE3D_STATS__ ?? {}), ...entries };
}

type AnyAttribute = THREE.BufferAttribute | THREE.InterleavedBufferAttribute;

function attributeBytes(a: AnyAttribute): number {
  return 'isInterleavedBufferAttribute' in a && a.isInterleavedBufferAttribute ? a.data.array.byteLength : (a as THREE.BufferAttribute).array.byteLength;
}

/** Rough GPU bytes of what the scene holds: distinct geometries, distinct textures and shadow maps. */
function estimateGpuBytes(scene: THREE.Scene): GpuBytesEstimate {
  const seen = new Set<string>();
  let geometries = 0;
  let textures = 0;
  let renderTargets = 0;
  const addTexture = (tex: THREE.Texture | null | undefined) => {
    if (!tex?.isTexture || seen.has(tex.uuid)) return;
    seen.add(tex.uuid);
    const image = tex.image as { width?: number; height?: number } | null | undefined;
    const mipmaps = tex.generateMipmaps && tex.minFilter !== THREE.NearestFilter && tex.minFilter !== THREE.LinearFilter;
    textures += textureBytes(image?.width ?? 0, image?.height ?? 0, mipmaps, tex.type === THREE.FloatType ? 16 : 4);
  };
  scene.traverse(o => {
    const mesh = o as THREE.Mesh & Partial<THREE.SkinnedMesh>;
    const geometry = mesh.geometry;
    if (geometry?.isBufferGeometry && !seen.has(geometry.uuid)) {
      seen.add(geometry.uuid);
      for (const a of Object.values(geometry.attributes)) geometries += attributeBytes(a);
      if (geometry.index) geometries += geometry.index.array.byteLength;
    }
    const materials = mesh.material ? (Array.isArray(mesh.material) ? mesh.material : [mesh.material]) : [];
    for (const m of materials) {
      for (const v of Object.values(m)) if ((v as THREE.Texture | null)?.isTexture) addTexture(v as THREE.Texture);
    }
    if (mesh.isSkinnedMesh) addTexture(mesh.skeleton?.boneTexture);
    const light = o as THREE.DirectionalLight;
    if (light.isLight && light.shadow?.map) renderTargets += renderTargetBytes(light.shadow.map.width, light.shadow.map.height);
  });
  if ((scene.background as THREE.Texture | null)?.isTexture) addTexture(scene.background as THREE.Texture);
  addTexture(scene.environment);
  return { geometries, textures, renderTargets, total: geometries + textures + renderTargets };
}

/**
 * Benchmark mode only (test only; mounted when `window.__AO_OFFICE3D_BENCH__ === true`): publishes the
 * numbers of the last rendered frame as `__AO_OFFICE3D_STATS__.frame`, where the camera was in it as `.eye` and a memory estimate as
 * `__AO_OFFICE3D_STATS__.gpuBytesEstimate`. three resets `renderer.info.render` after the shadow pass, so
 * the shadow pass is counted by itself (scene/pictureCost.ts) and what `info.render` holds afterwards is the
 * main pass. Without the switch this component is not mounted.
 */
function FrameProbe() {
  const gl = useThree(s => s.gl);
  const scene = useThree(s => s.scene);
  const runtime = useSceneRuntime();
  const gpu = useRef<GpuBytesEstimate | null>(null);
  const rendered = useRef(0);
  const estimatedAt = useRef('');
  const renderer = useRef('');
  /** Where the camera was in the last frame, the one the renderer holds the numbers of. */
  const eye = useRef<readonly number[]>([]);

  useEffect(() => {
    renderer.current = rendererName(gl);
    shadowPassOf(gl);
  }, [gl]);

  useFrame(({ camera }) => {
    // Runs before this frame is rendered: renderer.info still holds the previous frame.
    const info = gl.info;
    publishStats({ eye: eye.current });
    eye.current = camera.position.toArray();
    if (info.render.frame === 0) return;
    rendered.current += 1;
    // The scene walk is the costly part: redo it when the renderer's counts change (models arriving,
    // the shadow map being made), and otherwise every 30 rendered frames.
    const memory = `${info.memory.geometries}/${info.memory.textures}`;
    if (memory !== estimatedAt.current || rendered.current % 30 === 0) {
      gpu.current = estimateGpuBytes(scene);
      estimatedAt.current = memory;
    }
    const frame = combinePasses(
      { calls: info.render.calls, triangles: info.render.triangles, points: info.render.points, lines: info.render.lines },
      { ...shadowPassOf(gl) },
      { geometries: info.memory.geometries, textures: info.memory.textures, programs: (info.programs ?? []).length },
    );
    const [drops, folders] = [hangingIn(scene, 'ao-sweat'), hangingIn(scene, 'ao-folder')];
    let shadowMapSize = 0;
    for (const o of scene.children) {
      const l = o as THREE.DirectionalLight;
      if (l.isLight && l.castShadow && l.shadow?.map) {
        shadowMapSize = l.shadow.map.width;
        break;
      }
    }
    publishStats({
      frame: { ...frame, shadowMapSize, small: { drops: drops.count, folders: folders.count, drawn: drops.drawn + folders.drawn }, people: runtime.people.size, frame: info.render.frame, renderer: renderer.current, at: Date.now() },
      gpuBytesEstimate: gpu.current,
    });
  });
  return null;
}

/**
 * Asks for the pictures: every frame while something moves, a few a second as long as anything in the room lives, none
 * while the view cannot be seen (logic/framePace.ts). The browser checks read the rate it is at from the stats (`pace`).
 * In benchmark mode (test only) it renders every animation frame with animations on and reports no frame
 * timing, so the quality level the view started with stays put while the numbers are read.
 */
function FrameDriver({ visible, alive, quality, bestLevel, activityToken, onFrameTiming, onTooDear, onCheap, bench }: {
  visible: boolean; alive: boolean; quality: Quality; bestLevel: number; activityToken: string; onFrameTiming: (ms: number) => void; onTooDear: () => void; onCheap: () => void; bench: boolean;
}) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const gl = useThree(s => s.gl);
  const [always] = useState(() => quietOverride(window));
  const [pace] = useState(() => new FramePace(!always && isSoftwareRenderer(gl)));
  const { level } = quality;
  const simplest = isSimplest(quality);
  const canLower = canBeCheaper(quality);
  const canRaise = level > bestLevel;
  const tell = useRef({ onFrameTiming, onTooDear, onCheap });
  useEffect(() => {
    tell.current = { onFrameTiming, onTooDear, onCheap };
  }, [onFrameTiming, onTooDear, onCheap]);

  // What each picture took. React Three Fiber calls the first before anything of a frame is worked out, the last once it is drawn.
  const drawing = useRef({ start: 0, mine: false, mode: 'rest' as PaceMode });
  useFrame(() => {
    drawing.current.mine = true;
  });
  useEffect(() => {
    if (bench) return;
    const now = drawing.current;
    const clock = new PictureClock();
    const shadows = shadowPassOf(gl);
    const offs = [
      addEffect(() => {
        now.start = performance.now();
        now.mine = false;
      }),
      addAfterEffect(() => {
        if (!now.mine) return;
        now.mine = false;
        pace.drew(gl.info.render.calls + shadows.calls);
        // At the full rate the time between the frames says how fast the machine is.
        if (!always && now.mode !== 'full') clock.time(gl, now.start, ms => {
          pace.took(ms);
          publishStats({ pictureMs: Math.round(ms * 10) / 10 });
        });
      }),
    ];
    return () => {
      offs.forEach(off => off());
      clock.stop();
    };
  }, [gl, pace, bench, always]);

  useEffect(() => {
    pace.wake(performance.now());
    invalidate();
  }, [activityToken, pace, invalidate]);

  useEffect(() => {
    if (!visible) return;
    let raf = 0;
    let mode: PaceMode | null = null;
    pace.begin();
    const loop = (now: number) => {
      raf = requestAnimationFrame(loop);
      if (bench) {
        runtime.setAnimate(!runtime.reducedMotion);
        invalidate();
        return;
      }
      const step = pace.next(now, { busy: runtime.busy, gentle: runtime.gentle, alive, simplest, canLower, level, canRaise, reducedMotion: runtime.reducedMotion });
      drawing.current.mode = step.mode;
      if (runtime.setAnimate(step.animate) || step.draw) invalidate();
      if (step.averageMs !== null && !always) tell.current.onFrameTiming(step.averageMs);
      if (step.tooDear) tell.current.onTooDear();
      if (step.cheap) tell.current.onCheap();
      if (step.mode === mode) return;
      mode = step.mode;
      publishStats({ pace: mode });
    };
    raf = requestAnimationFrame(loop);
    invalidate();
    return () => {
      cancelAnimationFrame(raf);
      publishStats({ pace: 'hidden' });
    };
  }, [visible, alive, simplest, canLower, level, canRaise, runtime, pace, invalidate, bench, always]);
  return null;
}

/** The box in view pixels around everything drawn of a person: body in its pose, clothes, aid (not the ring on the floor). */
function pictureBox(group: THREE.Object3D, camera: THREE.Camera, size: { width: number; height: number }): Rect {
  const box = { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
  const v = new THREE.Vector3();
  group.updateWorldMatrix(true, true);
  camera.updateMatrixWorld();
  group.traverseVisible(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh || mesh.geometry.type === 'RingGeometry') return;
    const drawn = mesh.geometry.index;
    const count = drawn?.count ?? mesh.geometry.getAttribute('position').count;
    for (let k = 0; k < count; k++) {
      mesh.getVertexPosition(drawn ? drawn.getX(k) : k, v).applyMatrix4(mesh.matrixWorld).project(camera);
      const [x, y] = [((v.x + 1) / 2) * size.width, ((1 - v.y) / 2) * size.height];
      box.left = Math.min(box.left, x); box.right = Math.max(box.right, x);
      box.top = Math.min(box.top, y); box.bottom = Math.max(box.bottom, y);
    }
  });
  return box;
}

/** Projects each person's head to view pixels after every rendered frame, for the DOM name tags. */
function TagProjector({
  plan,
  onAnchors,
  roomBoundsReaderRef,
}: {
  plan: RoomPlan;
  onAnchors: OfficeCanvasProps['onAnchors'];
  roomBoundsReaderRef?: OfficeCanvasProps['roomBoundsReaderRef'];
}) {
  const runtime = useSceneRuntime();
  const initialCamera = useThree(s => s.camera);
  const initialSize = useThree(s => s.size);
  const scratch = useRef(new THREE.Vector3());
  const stateRef = useRef({ camera: initialCamera, size: initialSize, plan });
  useEffect(() => {
    stateRef.current.camera = initialCamera;
    stateRef.current.size = initialSize;
    stateRef.current.plan = plan;
  }, [initialCamera, initialSize, plan]);

  const roomCache = useRef({
    vp: new THREE.Matrix4(),
    prevVp: new THREE.Matrix4(),
    corner: new THREE.Vector3(),
    width: -1,
    height: -1,
    halfW: -1,
    halfD: -1,
    hasCache: false,
    valid: false,
    rect: { left: 0, top: 0, right: 0, bottom: 0 } as Rect,
  });

  useEffect(() => {
    if (!roomBoundsReaderRef) return;
    const read = (): Rect | null => {
      const { camera, size, plan: curPlan } = stateRef.current;
      if (size.width <= 0 || size.height <= 0) return null;
      const c = roomCache.current;
      // Ensure matrixWorldInverse matches the latest camera pose before computing view-projection.
      camera.updateMatrixWorld();
      c.vp.multiplyMatrices(camera.projectionMatrix, camera.matrixWorldInverse);
      let changed = !c.hasCache
        || c.width !== size.width
        || c.height !== size.height
        || c.halfW !== curPlan.halfW
        || c.halfD !== curPlan.halfD;
      if (!changed) {
        const a = c.vp.elements;
        const b = c.prevVp.elements;
        for (let i = 0; i < 16; i++) {
          if (a[i] !== b[i]) {
            changed = true;
            break;
          }
        }
      }
      if (!changed) return c.valid ? c.rect : null;

      c.prevVp.copy(c.vp);
      c.width = size.width;
      c.height = size.height;
      c.halfW = curPlan.halfW;
      c.halfD = curPlan.halfD;
      c.hasCache = true;

      let minX = Infinity;
      let minY = Infinity;
      let maxX = -Infinity;
      let maxY = -Infinity;
      const hw = curPlan.halfW;
      const hd = curPlan.halfD;
      const v = c.corner;
      for (let yi = 0; yi < 2; yi++) {
        const y = yi === 0 ? 0 : WALL_H;
        for (let xi = 0; xi < 2; xi++) {
          const x = xi === 0 ? -hw : hw;
          for (let zi = 0; zi < 2; zi++) {
            const z = zi === 0 ? -hd : hd;
            v.set(x, y, z).applyMatrix4(c.vp);
            if (!Number.isFinite(v.x) || !Number.isFinite(v.y) || v.z < -1 || v.z > 1) continue;
            const px = ((v.x + 1) / 2) * size.width;
            const py = ((1 - v.y) / 2) * size.height;
            if (px < minX) minX = px;
            if (px > maxX) maxX = px;
            if (py < minY) minY = py;
            if (py > maxY) maxY = py;
          }
        }
      }
      const left = Math.max(0, Math.min(size.width, Math.round(minX)));
      const right = Math.max(0, Math.min(size.width, Math.round(maxX)));
      const top = Math.max(0, Math.min(size.height, Math.round(minY)));
      const bottom = Math.max(0, Math.min(size.height, Math.round(maxY)));
      if (!Number.isFinite(minX) || right <= left || bottom <= top) {
        c.valid = false;
        return null;
      }
      c.rect.left = left;
      c.rect.top = top;
      c.rect.right = right;
      c.rect.bottom = bottom;
      c.valid = true;
      return c.rect;
    };
    roomBoundsReaderRef.current = read;
    return () => {
      if (roomBoundsReaderRef.current === read) roomBoundsReaderRef.current = null;
    };
  }, [roomBoundsReaderRef]);

  // For the browser checks: where a person is in the picture, to the pixel (scripts/world_wardrobe_checks.py).
  useEffect(() => {
    publishStats({ personBox: (id: string) => {
      const group = runtime.people.get(id)?.group;
      return group ? pictureBox(group, stateRef.current.camera, stateRef.current.size) : null;
    } });
    return () => publishStats({ personBox: undefined });
  }, [runtime]);

  useFrame(({ camera, size }) => {
    stateRef.current.camera = camera;
    stateRef.current.size = size;
    const v = scratch.current;
    const list: TagInput[] = [];
    for (const [id, handle] of runtime.people) {
      handle.group.getWorldPosition(v);
      v.y += handle.anchorHeight();
      // Pixels to the unit at this distance, for the place the head takes in the picture.
      const scale = (camera.projectionMatrix.elements[5] * size.height) / 2 / Math.max(0.1, -v.applyMatrix4(camera.matrixWorldInverse).z);
      v.applyMatrix4(camera.projectionMatrix);
      const visible = v.z > -1 && v.z < 1 && Math.abs(v.x) <= 1.1 && Math.abs(v.y) <= 1.1;
      const x = ((v.x + 1) / 2) * size.width;
      const y = ((1 - v.y) / 2) * size.height;
      list.push({ id, x, y, width: 0, height: 0, visible, face: headBox(x, y, scale) });
    }
    onAnchors(list, { width: size.width, height: size.height });
  });
  return null;
}

/** Everything in the canvas; test/office3d/materialTable.test.ts mounts it without one. */
export function SceneRoot(props: OfficeCanvasProps) {
  const gl = useThree(s => s.gl);
  const scene = useThree(s => s.scene);
  // One runtime per mounted canvas; reduced motion is updated in place so a change never rebuilds the scene.
  const [runtime] = useState(() => new SceneRuntime(new ModelCache(window.location.origin), props.reducedMotion, benchOverride(window)));
  useEffect(() => runtime.setReducedMotion(props.reducedMotion), [runtime, props.reducedMotion]);
  const { onStirring } = props;
  useEffect(() => (onStirring ? runtime.listenStirring(onStirring) : undefined), [runtime, onStirring]);
  const invalidate = useThree(s => s.invalidate);
  const theme: RoomTheme = props.dark ? 'dark' : 'light';
  const exposure = roomPalette(theme).exposure;
  useEffect(() => {
    setExposure(gl, exposure);
    setRimLight(theme === 'dark');
    invalidate();
  }, [gl, invalidate, exposure, theme]);
  const peak = useRef({ geometries: 0, textures: 0 });
  // Test-only benchmark switch, read once per mounted canvas (see logic/demoTeam.ts).
  const [bench] = useState(() => benchOverride(window));

  useEffect(() => {
    return () => {
      // By the time this runs React has already taken the scene's objects out of the scene and React
      // Three Fiber has disposed what was declared in JSX; people dispose their own clones and skeletons.
      recordStats('beforeDispose', gl);
      runtime.models.dispose();
      scene.traverse(o => {
        const light = o as THREE.DirectionalLight;
        if (light.isLight && light.shadow?.map) {
          light.shadow.map.dispose();
          light.shadow.map = null;
        }
      });
      disposeObject(scene);
      recordStats('afterModelDispose', gl);
      // Read again while the context is still alive (React Three Fiber drops it 500 ms after unmount),
      // and once more after it is gone.
      window.setTimeout(() => recordStats('afterUnmount', gl), 50);
      window.setTimeout(() => recordStats('afterContextLoss', gl), 900);
    };
  }, [runtime, gl, scene]);

  useFrame(() => {
    const m = gl.info.memory;
    if (m.geometries > peak.current.geometries || m.textures > peak.current.textures) {
      peak.current = { geometries: Math.max(m.geometries, peak.current.geometries), textures: Math.max(m.textures, peak.current.textures) };
      recordStats('mounted', gl);
    }
  });

  const { people, plan, shownId, pieces, taken } = props;
  useEffect(() => {
    runtime.traffic.setFloor(floorOf(plan, pieces.filter(p => p.at.y < 0.05).map(p => p.at), taken));
  }, [runtime, plan, pieces, taken]);
  const shownSpot = people.find(p => p.id === shownId)?.spot;
  const shown = useMemo(() => (shownId && shownSpot ? { id: shownId, spot: dressingSpot(shownSpot, plan) } : null), [shownId, shownSpot, plan]);
  const focusSpot = shown?.id === props.selectedId ? shown?.spot : people.find(p => p.id === props.selectedId)?.spot;

  return (
    <SceneContext.Provider value={runtime}>
      <Lights light={props.light} shadowMapSize={props.quality.shadowMapSize} plan={props.plan} theme={theme} lampColor={props.decor.light?.lamp} />
      <Room plan={props.plan} decor={props.decor} sky={props.sky} particles={!isSimplest(props.quality)} desks={props.desks} light={props.light} waitingCount={props.waitingCount} pieces={props.pieces} taken={props.taken} gear={props.gear} offices={props.offices} theme={theme}
        doorOpen={!!props.doorOpen} doorStill={props.reducedMotion} />
      {props.people.map(p => (
        <Person key={p.id} id={p.id} model={p.model} spot={p.id === shown?.id ? shown.spot : p.spot} shown={p.id === shown?.id} working={p.working && p.id !== shown?.id} carrying={!!p.carrying} sweating={p.sweating} worried={p.worried} seatFixed={p.seatFixed} halted={p.halted}
          act={p.id === shown?.id ? undefined : p.act} gaze={p.id === shown?.id ? undefined : p.gaze} selected={p.id === props.selectedId} onPick={props.onPick} />
      ))}
      {props.pets && <Pets {...props.pets} />}
      <ChestBadges people={props.people} positions={props.positions} />
      <RoutineProps people={shown ? props.people.filter(p => p.id !== shown.id) : props.people} />
      <SwingRide places={props.plan.facilities} />
      <HabitTokens desks={props.desks} habits={props.habits} evening={props.light.lamps > 0.5} />
      {props.confetti && props.onConfettiDone && <Confetti key={props.confetti.seed} seed={props.confetti.seed} area={props.confetti.area} onDone={props.onConfettiDone} />}
      <CameraRig focusId={props.selectedId} focusAt={focusSpot ? { x: focusSpot.x, z: focusSpot.z, dressed: shown?.id === props.selectedId } : null} resetToken={props.resetToken} insetRight={props.insetRight} insetTop={props.insetTop ?? 0} room={props.plan}
        command={props.cameraCommand} order={props.cameraOrder} onReport={props.onCameraReport} />
      <DetailDriver plan={props.plan} insetTop={props.insetTop ?? 0} />
      <FrameDriver visible={props.visible} alive={whatLives({ people: props.people, pets: props.pets?.pets ?? [], falling: props.decor.window?.falling }).length > 0} quality={props.quality} bestLevel={props.bestLevel} activityToken={props.activityToken} onFrameTiming={props.onFrameTiming} onTooDear={props.onTooDear} onCheap={props.onCheap} bench={bench} />
      <TagProjector plan={props.plan} onAnchors={props.onAnchors} roomBoundsReaderRef={props.roomBoundsReaderRef} />
      {bench && <FrameProbe />}
    </SceneContext.Provider>
  );
}

function rendererName(gl: THREE.WebGLRenderer): string {
  try {
    const ctx = gl.getContext();
    const ext = ctx.getExtension('WEBGL_debug_renderer_info');
    return ext ? String(ctx.getParameter(ext.UNMASKED_RENDERER_WEBGL)) : '';
  } catch {
    return '';
  }
}

function isSoftwareRenderer(gl: THREE.WebGLRenderer): boolean {
  return /swiftshader|llvmpipe|software|basic render/i.test(rendererName(gl));
}

export default function OfficeCanvas(props: OfficeCanvasProps) {
  const { onContextLost, onRenderer } = props;
  const cleanupContextLostRef = useRef<(() => void) | null>(null);
  useEffect(() => {
    return () => {
      cleanupContextLostRef.current?.();
      cleanupContextLostRef.current = null;
    };
  }, []);
  return (
    <Canvas
      className="o3d-canvas"
      events={createSafePointerEvents}
      frameloop={props.visible ? 'demand' : 'never'}
      dpr={props.quality.dpr}
      shadows="soft"
      flat={false}
      gl={{ alpha: true, antialias: true, powerPreference: 'default' }}
      camera={{ fov: 30, near: 0.1, far: 80, position: [6, 7, 8] }}
      onCreated={({ gl, events }) => {
        cleanupContextLostRef.current?.();
        cleanupContextLostRef.current = setupOfficeCanvas({
          gl,
          events,
          toneMapping: THREE.NeutralToneMapping,
          exposure: roomPalette(props.dark ? 'dark' : 'light').exposure,
          isSoftwareRenderer,
          onContextLost,
          onRenderer,
        });
      }}
    >
      <SceneRoot {...props} />
    </Canvas>
  );
}
