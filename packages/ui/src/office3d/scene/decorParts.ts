// Geometry of the room's decor (block U3): the faces a wall picture is put on, the lamps of the light decor and
// the points that fall outside the windows. three only, no React: scene/DecorLayer.tsx mounts them,
// test/office3d/decor.test.ts counts and checks them.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import type { LightDecor, WallFace } from '../logic/decor.ts';
import { seeded, WALL_TILE } from './decorPaint.ts';

/** The wall picture stands this far off the wall: in front of it, behind skirting, frames, door and board. */
export const WALL_OFF = 0.003;

/** One flat face per wall, the picture running on in room units; two triangles each, one draw call in all. */
export function wallGeometry(faces: readonly WallFace[], height: number): THREE.BufferGeometry {
  const position: number[] = [];
  const normal: number[] = [];
  const uv: number[] = [];
  const index: number[] = [];
  faces.forEach((f, i) => {
    const at = f.at + WALL_OFF;
    // Seen from inside the room, left to right: +x along the back wall, -z along the left wall.
    const [a, b] = f.facing === 'z' ? [f.from, f.to] : [f.to, f.from];
    for (const [t, y] of [[a, 0], [b, 0], [b, height], [a, height]] as const) {
      position.push(...(f.facing === 'z' ? [t, y, at] : [at, y, t]));
      normal.push(...(f.facing === 'z' ? [0, 0, 1] : [1, 0, 0]));
      // The corner of the room is a seam of the picture on both walls.
      uv.push((f.facing === 'z' ? t - faces[0].from : f.from - t) / WALL_TILE, y / height);
    }
    index.push(i * 4, i * 4 + 1, i * 4 + 2, i * 4, i * 4 + 2, i * 4 + 3);
  });
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(position, 3));
  g.setAttribute('normal', new THREE.Float32BufferAttribute(normal, 3));
  g.setAttribute('uv', new THREE.Float32BufferAttribute(uv, 2));
  g.setIndex(index);
  return g;
}

/** Turns the panes' own 0..1 texture coordinates into their share of the one wide picture. */
export function sharePanorama(geometry: THREE.BufferGeometry, panes: number): void {
  const uv = geometry.getAttribute('uv');
  if (!uv || panes <= 0 || uv.count !== panes * 4) return;
  for (let i = 0; i < uv.count; i++) uv.setX(i, (Math.floor(i / 4) + uv.getX(i)) / panes);
  uv.needsUpdate = true;
}

// ---- Lamps ------------------------------------------------------------------------------------------------

/** The light decor as up to three geometries: painted parts, glowing parts (vertex colours) and soft halos (quads). */
export interface FixtureGeometry {
  solid: THREE.BufferGeometry | null;
  glow: THREE.BufferGeometry | null;
  halo: THREE.BufferGeometry | null;
}

type Tone = string | ((x: number, y: number, z: number) => THREE.Color);

/** Puts `g` at `at` and paints it; takes the texture coordinates off unless they are kept for halos. */
function tinted(g: THREE.BufferGeometry, at: THREE.Matrix4, tone: Tone, keepUv = false): THREE.BufferGeometry {
  const out = g.index ? g.toNonIndexed() : g;
  if (out !== g) g.dispose();
  if (!keepUv) out.deleteAttribute('uv');
  const pos = out.getAttribute('position');
  const colors = new Float32Array(pos.count * 3);
  const flat = typeof tone === 'string' ? new THREE.Color(tone) : null;
  for (let i = 0; i < pos.count; i++) (flat ?? (tone as Exclude<Tone, string>)(pos.getX(i), pos.getY(i), pos.getZ(i))).toArray(colors, i * 3);
  out.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  return out.applyMatrix4(at);
}

function merged(parts: THREE.BufferGeometry[]): THREE.BufferGeometry | null {
  if (parts.length === 0) return null;
  const g = mergeGeometries(parts, false);
  for (const p of parts) p.dispose();
  if (!g) throw new Error('decor parts could not be merged');
  return g;
}

/** Frame of a wall face: x along the wall (from its left end as seen), y up, z out into the room. */
function faceFrame(f: WallFace): { length: number; at: (x: number, y: number, z: number) => THREE.Matrix4 } {
  const base = f.facing === 'z'
    ? new THREE.Matrix4().makeTranslation(f.from, 0, f.at)
    : new THREE.Matrix4().makeRotationY(Math.PI / 2).setPosition(f.at, 0, f.to);
  return { length: f.to - f.from, at: (x, y, z) => base.clone().multiply(new THREE.Matrix4().makeTranslation(x, y, z)) };
}

const turned = (at: THREE.Matrix4, rz: number) => at.multiply(new THREE.Matrix4().makeRotationZ(rz));

function starShape(r: number): THREE.BufferGeometry {
  const s = new THREE.Shape();
  for (let k = 0; k < 10; k++) {
    const t = Math.PI / 2 + (k / 10) * Math.PI * 2;
    const q = k % 2 === 0 ? r : r * 0.5;
    if (k === 0) s.moveTo(Math.cos(t) * q, Math.sin(t) * q);
    else s.lineTo(Math.cos(t) * q, Math.sin(t) * q);
  }
  s.closePath();
  return new THREE.ShapeGeometry(s);
}

const CORD = '#6d5a4b';

/** A hanging cord between supports: `each` is called for every hung thing at its place on the curve. */
function garland(length: number, span: number, sag: number, perSpan: number, y: number, z: number,
  segment: (x: number, y: number, len: number, turn: number, z: number) => void, each: (x: number, y: number, i: number, slope: number) => void): number[] {
  const n = Math.max(1, Math.round(length / span));
  const step = length / n;
  const curve = (t: number) => y - sag * 4 * t * (1 - t);
  let hung = 0;
  for (let s = 0; s < n; s++) {
    const steps = 6;
    for (let k = 0; k < steps; k++) {
      const [x0, x1] = [(s + k / steps) * step, (s + (k + 1) / steps) * step];
      const [y0, y1] = [curve(k / steps), curve((k + 1) / steps)];
      segment((x0 + x1) / 2, (y0 + y1) / 2, Math.hypot(x1 - x0, y1 - y0), Math.atan2(y1 - y0, x1 - x0), z);
    }
    for (let k = 0; k < perSpan; k++) {
      const t = (k + 0.5) / perSpan;
      each((s + t) * step, curve(t), hung++, sag * 4 * (2 * t - 1));
    }
  }
  return Array.from({ length: n + 1 }, (_, i) => i * step);
}

/** Heart outline, about one unit wide, for the neon sign. */
class Heart extends THREE.Curve<THREE.Vector3> {
  // three's types keep the base constructor protected.
  constructor() {
    super();
  }

  override getPoint(u: number, target = new THREE.Vector3()): THREE.Vector3 {
    const t = u * Math.PI * 2;
    return target.set(16 * Math.sin(t) ** 3, 13 * Math.cos(t) - 5 * Math.cos(2 * t) - 2 * Math.cos(3 * t) - Math.cos(4 * t), 0).multiplyScalar(1 / 32);
  }
}

/** Builds the lamps of `decor` along the wall `faces` (null when it has no fixture of its own). */
export function fixtureGeometry(decor: LightDecor, faces: readonly WallFace[], windows: readonly number[], height: number): FixtureGeometry | null {
  if (decor.fixture === 'none') return null;
  const solid: THREE.BufferGeometry[] = [];
  const glow: THREE.BufferGeometry[] = [];
  const halo: THREE.BufferGeometry[] = [];
  const tones = decor.tones;
  const haloAt = (at: THREE.Matrix4, w: number, h: number, color: string) => halo.push(tinted(new THREE.PlaneGeometry(w, h), at, color, true));
  // The halo picture is round; a strip takes half of its middle column: bright at the strip, gone `h` away on the
  // side the wall is on (`up`), so nothing glows in the air above the wall or in the floor.
  const stripHalo = (at: THREE.Matrix4, w: number, h: number, up: boolean, color: string) => {
    const g = new THREE.PlaneGeometry(w, h);
    const uv = g.getAttribute('uv');
    for (let i = 0; i < uv.count; i++) uv.setXY(i, 0.5, uv.getY(i) > 0.5 === up ? 1 : 0.5);
    halo.push(tinted(g, at.multiply(new THREE.Matrix4().makeTranslation(0, (up ? h : -h) / 2, 0)), color, true));
  };
  for (const [f, face] of faces.entries()) {
    const { length, at } = faceFrame(face);
    if (length < 0.5) continue;
    const cord = (x: number, y: number, len: number, turn: number, z: number) => {
      solid.push(tinted(new THREE.PlaneGeometry(len, 0.011), turned(at(x, y, z), turn), CORD));
    };
    switch (decor.fixture) {
      case 'stars':
        // Draped just under the wall's top edge, over the windows.
        garland(length, 1.2, 0.1, 5, height - 0.02, 0.05, cord, (x, y, i, slope) => {
          const color = tones[(i + f) % tones.length];
          glow.push(tinted(starShape(i % 2 ? 0.042 : 0.054), turned(at(x, y - 0.045, 0.056), slope * 0.6), color));
          haloAt(at(x, y - 0.045, 0.052), 0.26, 0.26, color);
        });
        break;
      case 'neon': {
        for (const [y, up, color] of [[height - 0.045, false, tones[0]], [0.075, true, tones[1]]] as const) {
          glow.push(tinted(new THREE.BoxGeometry(length, 0.02, 0.02), at(length / 2, y, 0.026), color));
          stripHalo(at(length / 2, y, 0.022), length, 0.24, up, color);
        }
        if (face.facing === 'x') {
          const x = length * 0.5;
          glow.push(tinted(new THREE.TubeGeometry(new Heart(), 28, 0.03, 4, true), at(x, 0.8, 0.035).scale(new THREE.Vector3(0.42, 0.42, 0.42)), tones[0]));
          glow.push(tinted(new THREE.TubeGeometry(new Heart(), 20, 0.045, 4, true), at(x + 0.24, 0.98, 0.035).scale(new THREE.Vector3(0.17, 0.17, 0.17)), tones[2]));
          haloAt(at(x, 0.8, 0.02), 0.95, 0.95, tones[0]);
        }
        break;
      }
      case 'lanterns': {
        // Poles stand on the wall; the lanterns hang between them, above the windows.
        const poles = garland(length, 1.6, 0.14, 2, height + 0.42, 0, cord, (x, y, i) => {
          const r = i % 2 ? 0.088 : 0.108;
          const color = new THREE.Color(tones[(i + f) % tones.length]);
          const pale = color.clone().lerp(new THREE.Color('#fff6df'), 0.55);
          cord(x, y - 0.03, 0.06, Math.PI / 2, 0.001);
          const body = at(x, y - 0.06 - r * 0.82, 0);
          // Brightest in the middle, where the candle is.
          glow.push(tinted(new THREE.SphereGeometry(r, 10, 4), body.clone().scale(new THREE.Vector3(1, 0.84, 1)), (_x, ly) => color.clone().lerp(pale, 1 - Math.min(1, Math.abs(ly) / r))));
          for (const s of [-1, 1]) solid.push(tinted(new THREE.CylinderGeometry(r * 0.42, r * 0.42, 0.018, 6), body.clone().multiply(new THREE.Matrix4().makeTranslation(0, s * r * 0.84, 0)), '#8a5a3c'));
          solid.push(tinted(new THREE.ConeGeometry(0.014, 0.07, 3), body.clone().multiply(new THREE.Matrix4().makeTranslation(0, -r * 0.84 - 0.04, 0)), '#d9634f'));
          haloAt(body.clone().multiply(new THREE.Matrix4().makeTranslation(0, 0, 0.02)), r * 4.4, r * 4.4, tones[(i + f) % tones.length]);
        });
        // The left wall ends in the corner, where the back wall's first pole already stands.
        for (const x of face.facing === 'x' ? poles.slice(0, -1) : poles) solid.push(tinted(new THREE.CylinderGeometry(0.012, 0.015, 0.44, 5, 1, true), at(Math.min(length - 0.02, Math.max(0.02, x)), height + 0.22, 0), '#a9784f'));
        break;
      }
      case 'pendants': {
        // Goose-neck lamps on the wall's top edge, one between two windows on the back wall.
        const gaps = face.facing === 'z' && f === 0 && windows.length > 1
          ? windows.slice(1).map((x, i) => (x + windows[i]) / 2 - face.from)
          : Array.from({ length: Math.max(1, Math.floor(length / 1.7)) }, (_, i, a = Math.max(1, Math.floor(length / 1.7))) => ((i + 0.5) * length) / a);
        const neck = new THREE.CatmullRomCurve3([[0, 0, 0], [0, 0.2, 0.01], [0, 0.31, 0.1], [0, 0.29, 0.24], [0, 0.17, 0.28]].map(p => new THREE.Vector3(...p as [number, number, number])));
        gaps.forEach((x, i) => {
          const color = tones[(i + f * 2) % tones.length];
          solid.push(tinted(new THREE.TubeGeometry(neck, 8, 0.011, 4, false), at(x, height, 0), '#5b6472'));
          solid.push(tinted(new THREE.CylinderGeometry(0.03, 0.035, 0.02, 6), at(x, height + 0.02, 0), '#5b6472'));
          const shade = at(x, height + 0.13, 0.28);
          solid.push(tinted(new THREE.CylinderGeometry(0.03, 0.115, 0.1, 14, 1, true), shade, color));
          solid.push(tinted(new THREE.CylinderGeometry(0.02, 0.03, 0.03, 6), shade.clone().multiply(new THREE.Matrix4().makeTranslation(0, 0.06, 0)), '#5b6472'));
          glow.push(tinted(new THREE.SphereGeometry(0.052, 8, 4), shade.clone().multiply(new THREE.Matrix4().makeTranslation(0, -0.045, 0)), '#ffe9bd'));
          haloAt(shade.clone().multiply(new THREE.Matrix4().makeTranslation(0, -0.05, 0.03)), 0.36, 0.36, '#d9a866');
          // The pool of light on the wall below, behind the window frames.
          haloAt(at(x, height - 0.42, 0.0045), 0.95, 1.1, '#94703c');
        });
        break;
      }
    }
  }
  return { solid: merged(solid), glow: merged(glow), halo: merged(halo) };
}

// ---- Rain and snow outside -----------------------------------------------------------------------------------

/** Points per window; one draw call for all windows, no triangles. */
export const FALL_PER_PANE = { rain: 34, snow: 30 } as const;
export const PANE = { width: 0.58, height: 0.38, y: 0.9 } as const;

/**
 * Points in front of the panes. `position` is where each one starts; `aFall` = its speed, sway phase and size.
 * The vertex shader moves them (one clock for all), so nothing is written per frame.
 */
function fallGeometry(kind: 'rain' | 'snow', windows: readonly number[], z: number): THREE.BufferGeometry {
  const rnd = seeded(kind === 'rain' ? 61 : 62);
  const per = FALL_PER_PANE[kind];
  const n = windows.length * per;
  const position = new Float32Array(n * 3);
  const fall = new Float32Array(n * 3);
  const paneX = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const x = windows[Math.floor(i / per)];
    paneX[i] = x;
    position.set([x + (rnd() - 0.5) * PANE.width, PANE.y + (rnd() - 0.5) * PANE.height, z], i * 3);
    fall.set([kind === 'rain' ? 0.7 + rnd() * 0.4 : 0.05 + rnd() * 0.05, rnd() * Math.PI * 2, kind === 'rain' ? 0.04 + rnd() * 0.02 : 0.013 + rnd() * 0.013], i * 3);
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.BufferAttribute(position, 3));
  g.setAttribute('aFall', new THREE.BufferAttribute(fall, 3));
  g.setAttribute('aPane', new THREE.BufferAttribute(paneX, 1));
  g.computeBoundingSphere();
  return g;
}

const FALL_VERTEX = /* glsl */ `
attribute vec3 aFall;
attribute float aPane;
uniform float uTime;
uniform float uScale;
uniform float uSway;
varying float vEdge;
void main() {
  vec3 p = position;
  float low = ${(PANE.y - PANE.height / 2).toFixed(4)};
  p.y = low + mod( position.y - low - uTime * aFall.x, ${PANE.height.toFixed(4)} );
  p.x += uSway * sin( uTime * 0.9 + aFall.y );
  // Fades out at the edges of its own window, so nothing is drawn on the frame.
  vec2 inside = vec2( ${(PANE.width / 2).toFixed(4)} - abs( p.x - aPane ), ${(PANE.height / 2).toFixed(4)} - abs( p.y - ${PANE.y.toFixed(4)} ) );
  vEdge = smoothstep( 0.006, 0.03, min( inside.x, inside.y ) );
  vec4 mv = modelViewMatrix * vec4( p, 1.0 );
  gl_Position = projectionMatrix * mv;
  gl_PointSize = max( 1.5, aFall.z * uScale * projectionMatrix[1][1] / -mv.z );
}`;

const FALL_FRAGMENT = /* glsl */ `
uniform vec3 uColor;
uniform float uStreak;
varying float vEdge;
void main() {
  vec2 q = gl_PointCoord - 0.5;
  q.x *= uStreak;
  float a = ( 1.0 - smoothstep( 0.3, 0.5, length( q ) ) ) * vEdge;
  if ( a < 0.02 ) discard;
  gl_FragColor = vec4( uColor, a * 0.9 );
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}`;

function fallMaterial(kind: 'rain' | 'snow'): THREE.ShaderMaterial {
  return new THREE.ShaderMaterial({
    name: 'ao-decor-fall',
    uniforms: {
      uTime: { value: 0 }, uScale: { value: 450 }, uSway: { value: kind === 'snow' ? 0.018 : 0 },
      uStreak: { value: kind === 'rain' ? 9 : 1 }, uColor: { value: new THREE.Color(kind === 'rain' ? '#eaf4fb' : '#ffffff') },
    },
    vertexShader: FALL_VERTEX, fragmentShader: FALL_FRAGMENT, transparent: true, depthWrite: false,
  });
}

export interface FallBatch {
  readonly object: THREE.Points;
  /** Lets `dt` seconds pass (0: everything hangs still) on a canvas `height` pixels high. */
  step(dt: number, height: number): void;
  dispose(): void;
}

/** Rain or snow for all windows, ready for the scene. */
export function fallBatch(kind: 'rain' | 'snow', windows: readonly number[], z: number): FallBatch {
  const geometry = fallGeometry(kind, windows, z);
  const material = fallMaterial(kind);
  const object = new THREE.Points(geometry, material);
  object.name = 'decor-fall';
  object.matrixAutoUpdate = false;
  return {
    object,
    step(dt, height) {
      material.uniforms.uTime.value += dt;
      material.uniforms.uScale.value = height / 2;
    },
    dispose() {
      geometry.dispose();
      material.dispose();
    },
  };
}
