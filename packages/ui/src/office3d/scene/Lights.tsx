import { useEffect, useLayoutEffect, useRef } from 'react';
import { useThree } from '@react-three/fiber';
import type * as THREE from 'three';
import { lightingPreset, mixHex, type LightingTheme, type LightState } from '../logic/lighting.ts';
import type { RoomPlan } from '../logic/layout.ts';
import { countLights } from './lightCount.ts';
import { letGoOfPrograms } from './materials.ts';

/**
 * The sun comes from the front, a little from the right (seen from the default camera), so both walls
 * get some direct light and shadows fall short, back and to the left, where the camera sees them.
 */
const SUN_AZIMUTH = 0.55;
const SUN_DISTANCE = 9;
/**
 * A soft light from the open front of the room, without shadows, standing in for the light a real room
 * gets back from its floor and the missing walls. It lifts the left wall, which the sun only grazes.
 */
const BOUNCE_DIR: [number, number, number] = [8, 3, 5];
const BOUNCE_SHARE = 0.32;
/** Lamp strength in candela at full level, with physical falloff (decay 2) over the room. */
const LAMP_CANDELA = [3.2, 2.6, 1.8] as const;

/** Sun, sky fill and the warm pendant lamps, placed for the current room. */
export function Lights({ light, shadowMapSize, plan, theme = 'light', lampColor }: {
  light: LightState; shadowMapSize: number; plan: RoomPlan; theme?: LightingTheme;
  /** Colour of the lamps when light decor is up (block U3); the theme's own otherwise. */
  lampColor?: string;
}) {
  const preset = lightingPreset(theme);
  const sun = useRef<THREE.DirectionalLight>(null);
  const invalidate = useThree(s => s.invalidate);
  const gl = useThree(s => s.gl);
  const scene = useThree(s => s.scene);
  const camera = useThree(s => s.camera);
  const el = light.sun.elevation;
  const position: [number, number, number] = [
    SUN_DISTANCE * Math.sin(SUN_AZIMUTH) * Math.cos(el),
    SUN_DISTANCE * Math.sin(el),
    SUN_DISTANCE * Math.cos(SUN_AZIMUTH) * Math.cos(el),
  ];
  // The shadow camera covers the room and a little around it.
  const reach = Math.max(plan.halfW, plan.halfD) + 1.2;
  // Set on the light from its first frame (not only in the effect below): a sun created without castShadow
  // made the first frame compile every material once more without shadows, programs nothing used after.
  const casts = shadowMapSize > 0 && light.sun.intensity > 0.05;
  const mapSize = shadowMapSize > 0 ? shadowMapSize : 512;

  useEffect(() => {
    const s = sun.current;
    if (!s) return;
    s.castShadow = casts;
    // three makes the map once and keeps it. One of another size is drawn into a corner and read as a whole: no shadows.
    // (mapSize itself says nothing here: the props below have set it already.)
    if (s.shadow.map && s.shadow.map.width !== mapSize) {
      s.shadow.map.dispose();
      s.shadow.map = null;
    }
    s.shadow.camera.updateProjectionMatrix();
    invalidate();
  }, [mapSize, casts, reach, invalidate]);

  // Before the next frame is drawn, whenever the number of lights or of shadows is another one.
  useLayoutEffect(() => {
    letGoOfPrograms();
    countLights(gl, scene, camera);
  }, [gl, scene, camera, casts, plan.lamps.length]);

  return (
    <>
      <hemisphereLight args={[light.fill.sky, light.fill.ground, light.fill.intensity]} />
      <directionalLight position={BOUNCE_DIR} intensity={light.fill.intensity * BOUNCE_SHARE} color={mixHex(light.fill.sky, light.fill.ground, 0.5)} />
      <directionalLight
        ref={sun}
        position={position}
        intensity={light.sun.intensity}
        color={light.sun.color}
        castShadow={casts}
        shadow-mapSize-width={mapSize}
        shadow-mapSize-height={mapSize}
        shadow-bias={-0.0004}
        shadow-normalBias={0.02}
        shadow-radius={4}
        shadow-camera-left={-reach}
        shadow-camera-right={reach}
        shadow-camera-top={reach}
        shadow-camera-bottom={-reach}
        shadow-camera-near={0.5}
        shadow-camera-far={22}
      />
      {plan.lamps.map((l, i) => (
        <pointLight key={i} position={[l.x, l.y, l.z]} color={lampColor ?? preset.lampColor} intensity={(LAMP_CANDELA[i] ?? 1.8) * preset.lampScale * light.lamps} distance={5} decay={2} />
      ))}
    </>
  );
}
