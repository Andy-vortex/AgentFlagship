// A small picture of one piece of decor for the shop and the 装修 page (block U3b): a piece of the real floor, wall or
// view, painted by the painters of the room (scene/decorPaint.ts); for lamps their bulbs and shades in the dark.
// The name always stands beside it, so it says nothing to screen readers.
import { useEffect, useRef } from 'react';
import { floorShades, type DecorEntry, type LightDecor } from '../logic/decor.ts';
import { skyAt } from '../logic/lighting.ts';
import { FLOOR_PX, PANE_PX, WALL_PX, paintFloor, paintView, paintWall, type Paint } from '../scene/decorPaint.ts';

/** Pixels of the square picture (shown at half that or less). */
const PX = 80;

function paintLamps(c: Paint, d: LightDecor): void {
  c.fillStyle = '#2b2f45';
  c.fillRect(0, 0, 80, 80);
  const glow = (x: number, y: number, r: number, color: string, alpha: number) => {
    const g = c.createRadialGradient(x, y, 0, x, y, r);
    g.addColorStop(0, color);
    g.addColorStop(1, 'rgba(0,0,0,0)');
    c.globalAlpha = alpha;
    c.fillStyle = g;
    c.fillRect(x - r, y - r, 2 * r, 2 * r);
    c.globalAlpha = 1;
  };
  const dot = (x: number, y: number, rx: number, ry: number, color: string) => {
    c.fillStyle = color;
    c.beginPath();
    c.ellipse(x, y, rx, ry, 0, 0, 2 * Math.PI);
    c.fill();
  };
  const cord = (points: ReadonlyArray<readonly [number, number]>, color = '#8b90a8', width = 2) => {
    c.strokeStyle = color;
    c.lineWidth = width;
    c.lineCap = 'round';
    c.lineJoin = 'round';
    c.beginPath();
    points.forEach(([x, y], i) => (i ? c.lineTo(x, y) : c.moveTo(x, y)));
    c.stroke();
  };
  if (d.fixture === 'neon') {
    d.tones.forEach((t, i) => {
      const y = 22 + i * 18;
      glow(40, y, 34, t, 0.45);
      cord([[12, y], [68, y]], t, 5);
      cord([[16, y - 0.5], [64, y - 0.5]], '#ffffff', 1.5);
    });
    return;
  }
  if (d.fixture === 'none') {
    glow(40, 44, 46, d.lamp, 0.95);
    cord([[40, 0], [40, 22]]);
    dot(40, 40, 15, 15, d.lamp);
    dot(40, 40, 9, 9, '#ffffff');
    c.fillStyle = '#d9dce8';
    c.fillRect(33, 20, 14, 8);
    return;
  }
  // Three on their cords, each in its own colour.
  if (d.fixture === 'stars') cord([[0, 14], [16, 24], [40, 30], [64, 24], [80, 14]]);
  [[16, 34], [40, 46], [64, 34]].forEach(([x, y], i) => {
    const t = d.tones[i % d.tones.length];
    glow(x, y, 26, d.lamp, 0.6);
    if (d.fixture === 'stars') {
      cord([[x, y - 10], [x, y - 4]]);
      c.fillStyle = t;
      c.beginPath();
      for (let k = 0; k < 10; k++) {
        const r = k % 2 ? 4.5 : 10.5;
        const a = -Math.PI / 2 + (k * Math.PI) / 5;
        c.lineTo(x + r * Math.cos(a), y + 4 + r * Math.sin(a));
      }
      c.closePath();
      c.fill();
    } else if (d.fixture === 'lanterns') {
      cord([[x, 0], [x, y - 8]]);
      dot(x, y + 4, 11, 13, t);
      dot(x, y + 4, 4, 13, 'rgba(255,255,255,0.35)');
      c.fillStyle = '#5a4a48';
      c.fillRect(x - 4, y - 11, 8, 3);
      c.fillRect(x - 4, y + 16, 8, 3);
    } else {
      cord([[x, 0], [x, y - 8]]);
      dot(x, y + 7, 5, 5, '#fff4d6');
      c.fillStyle = t;
      c.beginPath();
      c.moveTo(x - 5, y - 8);
      c.lineTo(x + 5, y - 8);
      c.lineTo(x + 12, y + 7);
      c.lineTo(x - 12, y + 7);
      c.closePath();
      c.fill();
    }
  });
}

/** Paints `d` on an 80 x 80 canvas. */
export function paintThumb(c: Paint, d: DecorEntry): void {
  c.save();
  if (d.slot === 'floor') {
    // Two fifths of the repeating picture: the boards and tiles are still told apart.
    const k = PX / (FLOOR_PX * 0.4);
    c.scale(k, k);
    paintFloor(c, FLOOR_PX, d, floorShades(d, 'light'));
  } else if (d.slot === 'wall') {
    const k = PX / (WALL_PX.height * 0.46);
    c.scale(k, k);
    c.translate(-WALL_PX.width * 0.12, -WALL_PX.height * 0.16);
    paintWall(c, WALL_PX.width, WALL_PX.height, d);
  } else if (d.slot === 'window') {
    const k = PX / PANE_PX.height;
    c.scale(k, k);
    c.translate(-(PANE_PX.width - PANE_PX.height) / 2, 0);
    paintView(c, PANE_PX.width, PANE_PX.height, 1, d.scene, skyAt(12 * 60));
    if (d.falling) {
      c.fillStyle = d.falling === 'rain' ? '#e8f1fa' : '#ffffff';
      for (let i = 0; i < 26; i++) {
        const [x, y] = [(i * 53) % PANE_PX.width, (i * 31) % PANE_PX.height];
        if (d.falling === 'rain') c.fillRect(x, y, 1.4, 9);
        else {
          c.beginPath();
          c.arc(x, y, 1.8, 0, 2 * Math.PI);
          c.fill();
        }
      }
    }
  } else paintLamps(c, d);
  c.restore();
}

export function DecorThumb({ decor, className }: { decor: DecorEntry; className: string }) {
  const ref = useRef<HTMLCanvasElement | null>(null);
  useEffect(() => {
    const ctx = ref.current?.getContext('2d');
    if (!ctx) return;
    ctx.clearRect(0, 0, PX, PX);
    paintThumb(ctx, decor);
  }, [decor]);
  return <canvas ref={ref} width={PX} height={PX} className={className} aria-hidden="true" />;
}
