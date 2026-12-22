// What resting people have in their hands while they use something (block U8 and U10), and the one small thing a habit
// puts on a desk. Low-poly parts like scene/accessoryShapes.ts, made by code; test/office3d/routineProps.test.ts.
// The hand is at the origin, +y is up and +z is where the owner looks.
import * as THREE from 'three';
import type { HabitId } from '../logic/habits.ts';
import type { RoutineProp } from '../logic/routine.ts';
import { handParts, part, type Part } from './accessoryShapes.ts';

const box = (w: number, h: number, d: number) => new THREE.BoxGeometry(w, h, d);
const tube = (top: number, bottom: number, height: number, sides: number, open = false) => new THREE.CylinderGeometry(top, bottom, height, sides, 1, open);

export function propParts(prop: RoutineProp): Part[] {
  switch (prop) {
    case 'cup': return handParts('mug', '#f6efe2', '#e58a7b');
    case 'book': return handParts('book', '#7fa8d6', '#f2c14e');
    case 'can':
      return [
        part(tube(0.05, 0.058, 0.085, 10), '#7cc4a4', [0, -0.005, 0.03]),
        part(tube(0.044, 0.044, 0.004, 10), '#4f8f73', [0, 0.039, 0.03]),
        part(tube(0.011, 0.016, 0.12, 6), '#7cc4a4', [0, 0.02, 0.12], [0.95, 0, 0]),
        part(tube(0.028, 0.012, 0.02, 8), '#f2c14e', [0, 0.057, 0.174], [0.95, 0, 0]),
        part(new THREE.TorusGeometry(0.036, 0.007, 4, 8, Math.PI), '#4f8f73', [0, 0.036, 0.03], [0, Math.PI / 2, 0]),
      ];
    case 'dumbbell':
      return [
        part(tube(0.011, 0.011, 0.13, 6), '#c9ced6', [0, 0, 0], [Math.PI / 2, 0, 0]),
        ...[-1, 1].flatMap(s => [
          part(tube(0.036, 0.036, 0.024, 8), '#e58a7b', [0, 0, s * 0.055], [Math.PI / 2, 0, 0]),
          part(tube(0.026, 0.026, 0.016, 8), '#f6efe2', [0, 0, s * 0.074], [Math.PI / 2, 0, 0]),
        ]),
      ];
    case 'pad':
      return [
        part(box(0.12, 0.022, 0.062), '#f6f3ee', [0.02, 0.01, 0.02]),
        ...[-1, 1].map(s => part(new THREE.SphereGeometry(0.03, 7, 4), '#f6f3ee', [0.02 + s * 0.058, 0.002, 0.012], [0, 0, 0], [1, 0.8, 1.3])),
        part(box(0.03, 0.008, 0.01), '#5b6472', [-0.018, 0.024, 0.022]),
        part(box(0.01, 0.008, 0.03), '#5b6472', [-0.018, 0.024, 0.022]),
        part(tube(0.007, 0.007, 0.008, 6), '#e58a7b', [0.052, 0.024, 0.014]),
        part(tube(0.007, 0.007, 0.008, 6), '#6fae6a', [0.066, 0.024, 0.028]),
      ];
  }
}

/**
 * The small thing on the desk of somebody with this habit; null for habits that show elsewhere. Seen by the dozen in
 * the usual view, so each is a few triangles. `glow` is the part of the night owl's lamp that shines.
 */
export function tokenParts(habit: HabitId): { body: Part[]; glow: Part[] } | null {
  switch (habit) {
    case 'coffee':
      return { glow: [], body: [
        part(tube(0.032, 0.027, 0.062, 7, true), '#e58a7b', [0, 0.031, 0]),
        part(new THREE.CircleGeometry(0.03, 7), '#6b4428', [0, 0.052, 0], [-Math.PI / 2, 0, 0]),
        part(new THREE.TorusGeometry(0.018, 0.006, 3, 4, Math.PI), '#e58a7b', [0.03, 0.032, 0], [0, 0, -Math.PI / 2]),
      ] };
    case 'plants':
      return { glow: [], body: [
        part(tube(0.03, 0.022, 0.04, 6), '#f3b27a', [0, 0.02, 0]),
        ...[[0, 0.09, 0, 0], [0.018, 0.075, 0.008, -0.5], [-0.018, 0.075, -0.004, 0.5]].map(([x, y, z, turn], i) =>
          part(new THREE.ConeGeometry(0.018, 0.085, 4, 1, true), i === 0 ? '#6fae6a' : '#8cc47c', [x, y, z], [0, 0, turn])),
      ] };
    case 'owl':
      return {
        body: [
          part(tube(0.03, 0.034, 0.012, 7), '#5b6472', [0, 0.006, 0]),
          part(tube(0.005, 0.005, 0.09, 3, true), '#5b6472', [0, 0.055, 0]),
        ],
        glow: [part(tube(0.018, 0.045, 0.05, 7, true), '#ffd98a', [0, 0.115, 0])],
      };
    default: return null;
  }
}
