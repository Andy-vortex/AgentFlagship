// How often the 3D office draws a picture. Something moves from one place to another: every frame of the screen. Otherwise,
// as long as the office can be seen and anything in it lives (logic/alive.ts: somebody there, pets, rain), at a low rate
// that never stops: a task takes minutes, and an office that stands still meanwhile looks dead. Nothing alive, reduced
// motion or a hidden view: nothing is drawn. Pure; test/office3d/framePace.test.ts, and test/office3d/aliveOffice.test.ts
// for the whole office.

/** After a change, or a touch of the user, the loops run at AWAKE_FPS for this long. On the simplest picture they rest then. */
export const AWAKE_MS = 15_000;
export const AWAKE_FPS = 20;
/** Waves and looks round of people who wait come again and again: they are drawn at this rate, not at the screen's. */
export const GENTLE_FPS = 30;
/**
 * An office nobody touches, for as long as it is open. The quickest thing in it is typing, up to 3.7 dips a second
 * (scene/personMotion.ts): with 15 pictures a second each has four and is still a dip, with 12 it only trembles. It is
 * every fourth frame of a 60 Hz screen, so the pictures come evenly.
 */
export const QUIET_FPS = 15;
/** A little early is fine: two frames of a 60 Hz screen are not always quite 1/30 s. */
const EARLY_MS = 2;
/** Frames in a row the average time of a frame is taken over. */
const SAMPLES = 45;

/**
 * `full`, `gentle`, `awake`, `quiet`: from every frame of the screen down to QUIET_FPS; `rest`: no pictures. At `full` a
 * picture is asked for in every frame, and React Three Fiber draws it in the next one, so half of them come.
 */
export type PaceMode = 'full' | 'gentle' | 'awake' | 'quiet' | 'rest';
const FPS: Readonly<Record<PaceMode, number>> = { full: Infinity, gentle: GENTLE_FPS, awake: AWAKE_FPS, quiet: QUIET_FPS, rest: 0 };

export interface PaceState {
  /** Something moves right now, and all of it gently (scene/sceneContext.ts). */
  busy: boolean;
  gentle: boolean;
  /** Something in the room never quite stands still (logic/alive.ts). */
  alive: boolean;
  /** The lowest step of the picture quality: this machine is slow, so the loops rest after AWAKE_MS. */
  simplest: boolean;
  reducedMotion: boolean;
}

export interface PaceStep {
  mode: PaceMode;
  /** The loops (breathing, typing, rain) go on. */
  animate: boolean;
  draw: boolean;
  /** Average time of the last frames drawn at the full rate, whenever there are enough of them: logic/quality.ts nextQuality. */
  averageMs: number | null;
}

export class FramePace {
  private awakeUntil = 0;
  private drawnAt = -Infinity;
  /** The frame before, if it was one at the full rate. */
  private last: number | null = null;
  private samples: number[] = [];

  /** Something changed, or the user touched the picture. */
  wake(now: number): void {
    this.awakeUntil = now + AWAKE_MS;
  }

  /** The view can be seen (again): the time it could not is no frame. */
  begin(): void {
    this.last = null;
  }

  /** One frame of the screen, at `now` milliseconds. */
  next(now: number, s: PaceState): PaceStep {
    const awake = now < this.awakeUntil;
    const animate = !s.reducedMotion && (awake || (s.alive && !s.simplest));
    const mode: PaceMode = s.busy ? (s.gentle ? 'gentle' : 'full') : !animate ? 'rest' : awake ? 'awake' : 'quiet';
    // Only frames that were to come as fast as they can say how fast the machine is: at every other rate they are late on purpose.
    let averageMs: number | null = null;
    if (mode === 'full') {
      if (this.last !== null) this.samples.push(now - this.last);
      this.last = now;
      if (this.samples.length >= SAMPLES) {
        averageMs = this.samples.reduce((a, b) => a + b, 0) / this.samples.length;
        this.samples = [];
      }
    } else this.last = null;
    const draw = mode === 'full' || (mode !== 'rest' && now - this.drawnAt >= 1000 / FPS[mode] - EARLY_MS);
    if (draw) this.drawnAt = now;
    return { mode, animate, draw, averageMs };
  }
}
