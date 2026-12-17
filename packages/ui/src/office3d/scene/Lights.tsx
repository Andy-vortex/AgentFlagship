import { useEffect, useRef } from 'react';
import { useThree } from '@react-three/fiber';
import type * as THREE from 'three';
import type { LightState } from '../logic/lighting.ts';

const LAMP = '#ffc98a';

/** Sun, sky fill and the warm lamps of the lounge and the desk area. */
export function Lights({ light, shadowMapSize }: { light: LightState; shadowMapSize: number }) {
  const sun = useRef<THREE.DirectionalLight>(null);
  const invalidate = useThree(s => s.invalidate);
  const el = light.sun.elevation;
  const position: [number, number, number] = [-4.2 * Math.cos(el), 1 + 8 * Math.sin(el), 2.4 * Math.cos(el)];

  useEffect(() => {
    const s = sun.current;
    if (!s) return;
    s.castShadow = shadowMapSize > 0 && light.sun.intensity > 0.05;
    if (shadowMapSize > 0 && s.shadow.mapSize.x !== shadowMapSize) {
      s.shadow.mapSize.set(shadowMapSize, shadowMapSize);
      s.shadow.map?.dispose();
      s.shadow.map = null;
    }
    invalidate();
  }, [shadowMapSize, light.sun.intensity, invalidate]);

  return (
    <>
      <hemisphereLight args={[light.fill.sky, light.fill.ground, light.fill.intensity]} />
      <directionalLight
        ref={sun}
        position={position}
        intensity={light.sun.intensity}
        color={light.sun.color}
        shadow-bias={-0.0004}
        shadow-normalBias={0.02}
        shadow-radius={3}
        shadow-camera-left={-5}
        shadow-camera-right={5}
        shadow-camera-top={5}
        shadow-camera-bottom={-5}
        shadow-camera-near={0.5}
        shadow-camera-far={20}
      />
      <pointLight position={[-2.95, 0.85, 2.15]} color={LAMP} intensity={2.2 * light.lamps} distance={3.6} decay={1.4} />
      <pointLight position={[0.9, 1.9, -0.1]} color={LAMP} intensity={3.4 * light.lamps} distance={6.5} decay={1.2} />
      <pointLight position={[-2.2, 1.6, -1.6]} color={LAMP} intensity={1.6 * light.lamps} distance={4} decay={1.3} />
    </>
  );
}
