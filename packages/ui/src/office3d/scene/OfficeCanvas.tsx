// The WebGL part of the office: a transparent canvas, rendered on demand, only while the view is visible.
import { useEffect, useRef, useState } from 'react';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { RoomPlan, Spot } from '../logic/layout.ts';
import type { LightState } from '../logic/lighting.ts';
import type { Placement } from '../logic/furniture.ts';
import type { Quality } from '../logic/quality.ts';
import type { TagInput } from '../logic/tags.ts';
import { CameraRig } from './CameraRig';
import { Lights } from './Lights';
import { ModelCache, disposeObject } from './modelCache';
import { Person } from './Person';
import { Room, type DeskView } from './Room';
import { SceneContext, SceneRuntime, useSceneRuntime } from './sceneContext';

export interface ScenePerson {
  id: string;
  model: string;
  spot: Spot;
  working: boolean;
}

export interface OfficeCanvasProps {
  people: readonly ScenePerson[];
  plan: RoomPlan;
  desks: readonly DeskView[];
  pieces: ReadonlyArray<{ id: string; model: string; at: Placement; scale: number }>;
  light: LightState;
  waitingCount: number;
  /** Dark app theme: the same daylight, shown a little softer so the room does not glare on a dark page. */
  dark: boolean;
  quality: Quality;
  visible: boolean;
  reducedMotion: boolean;
  selectedId: string | null;
  resetToken: number;
  /** Width covered by the card or panel on the right, in CSS pixels. */
  insetRight: number;
  /** Bumped by the view on any change or pointer activity: looping animations run for a while after it. */
  activityToken: string;
  onPick: (id: string) => void;
  onAnchors: (anchors: TagInput[], view: { width: number; height: number }) => void;
  onContextLost: () => void;
  onRenderer: (info: { software: boolean }) => void;
  onFrameTiming: (averageMs: number) => void;
}

/** Looping animations (breathing, sitting) keep running this long after the last change, then rest. */
const ANIMATE_MS = 15000;
/** Exposure in the dark theme: daylight still follows the clock, toned down to sit on a dark page. */
const DARK_EXPOSURE = 0.86;

function setExposure(gl: THREE.WebGLRenderer, exposure: number) {
  gl.toneMappingExposure = exposure;
}
const IDLE_FPS = 20;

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

/** Renders while something moves; otherwise only at a low rate while animations are allowed, then not at all. */
function FrameDriver({ visible, activityToken, onFrameTiming }: { visible: boolean; activityToken: string; onFrameTiming: (ms: number) => void }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const animateUntil = useRef(0);
  const timing = useRef(onFrameTiming);
  useEffect(() => {
    timing.current = onFrameTiming;
  }, [onFrameTiming]);

  useEffect(() => {
    animateUntil.current = performance.now() + ANIMATE_MS;
    invalidate();
  }, [activityToken, invalidate]);

  useEffect(() => {
    if (!visible) return;
    let raf = 0;
    let last = 0;
    let lastIdle = 0;
    let samples: number[] = [];
    const loop = (now: number) => {
      raf = requestAnimationFrame(loop);
      runtime.setAnimate(!runtime.reducedMotion && now < animateUntil.current);
      if (runtime.busy) {
        if (last > 0) samples.push(now - last);
        last = now;
        if (samples.length >= 45) {
          timing.current(samples.reduce((a, b) => a + b, 0) / samples.length);
          samples = [];
        }
        invalidate();
      } else {
        last = 0;
        if (runtime.animate && now - lastIdle >= 1000 / IDLE_FPS) {
          lastIdle = now;
          invalidate();
        }
      }
    };
    raf = requestAnimationFrame(loop);
    invalidate();
    return () => cancelAnimationFrame(raf);
  }, [visible, runtime, invalidate]);
  return null;
}

/** Projects each person's head to view pixels after every rendered frame, for the DOM name tags. */
function TagProjector({ onAnchors }: { onAnchors: OfficeCanvasProps['onAnchors'] }) {
  const runtime = useSceneRuntime();
  const scratch = useRef(new THREE.Vector3());
  useFrame(({ camera, size }) => {
    const v = scratch.current;
    const list: TagInput[] = [];
    for (const [id, handle] of runtime.people) {
      handle.group.getWorldPosition(v);
      v.y += handle.anchorHeight();
      v.project(camera);
      const visible = v.z > -1 && v.z < 1 && Math.abs(v.x) <= 1.1 && Math.abs(v.y) <= 1.1;
      list.push({ id, x: ((v.x + 1) / 2) * size.width, y: ((1 - v.y) / 2) * size.height, width: 0, height: 0, visible });
    }
    onAnchors(list, { width: size.width, height: size.height });
  });
  return null;
}

function SceneRoot(props: OfficeCanvasProps) {
  const gl = useThree(s => s.gl);
  const scene = useThree(s => s.scene);
  // One runtime per mounted canvas; reduced motion is updated in place so a change never rebuilds the scene.
  const [runtime] = useState(() => new SceneRuntime(new ModelCache(window.location.origin), props.reducedMotion));
  useEffect(() => runtime.setReducedMotion(props.reducedMotion), [runtime, props.reducedMotion]);
  const invalidate = useThree(s => s.invalidate);
  useEffect(() => {
    setExposure(gl, props.dark ? DARK_EXPOSURE : 1);
    invalidate();
  }, [gl, invalidate, props.dark]);
  const peak = useRef({ geometries: 0, textures: 0 });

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

  return (
    <SceneContext.Provider value={runtime}>
      <Lights light={props.light} shadowMapSize={props.quality.shadowMapSize} plan={props.plan} />
      <Room plan={props.plan} desks={props.desks} light={props.light} waitingCount={props.waitingCount} pieces={props.pieces} />
      {props.people.map(p => (
        <Person key={p.id} id={p.id} model={p.model} spot={p.spot} working={p.working} selected={p.id === props.selectedId} onPick={props.onPick} />
      ))}
      <CameraRig focusId={props.selectedId} resetToken={props.resetToken} insetRight={props.insetRight} room={props.plan} />
      <FrameDriver visible={props.visible} activityToken={props.activityToken} onFrameTiming={props.onFrameTiming} />
      <TagProjector onAnchors={props.onAnchors} />
    </SceneContext.Provider>
  );
}

function isSoftwareRenderer(gl: THREE.WebGLRenderer): boolean {
  try {
    const ctx = gl.getContext();
    const ext = ctx.getExtension('WEBGL_debug_renderer_info');
    const name = ext ? String(ctx.getParameter(ext.UNMASKED_RENDERER_WEBGL)) : '';
    return /swiftshader|llvmpipe|software|basic render/i.test(name);
  } catch {
    return false;
  }
}

export default function OfficeCanvas(props: OfficeCanvasProps) {
  const { onContextLost, onRenderer } = props;
  return (
    <Canvas
      className="o3d-canvas"
      frameloop={props.visible ? 'demand' : 'never'}
      dpr={props.quality.dpr}
      shadows="soft"
      flat={false}
      gl={{ alpha: true, antialias: true, powerPreference: 'default' }}
      camera={{ fov: 30, near: 0.1, far: 80, position: [6, 7, 8] }}
      onCreated={({ gl }) => {
        gl.setClearColor(0x000000, 0);
        gl.toneMapping = THREE.NeutralToneMapping;
        gl.toneMappingExposure = 1.0;
        const canvas = gl.domElement;
        canvas.setAttribute('role', 'presentation');
        canvas.setAttribute('aria-hidden', 'true');
        canvas.addEventListener('webglcontextlost', e => {
          e.preventDefault();
          onContextLost();
        });
        onRenderer({ software: isSoftwareRenderer(gl) });
      }}
    >
      <SceneRoot {...props} />
    </Canvas>
  );
}
