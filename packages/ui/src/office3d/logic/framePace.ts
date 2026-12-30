// How often the 3D office draws a picture. Something moves from one place to another: every frame of the screen. Otherwise,
// as long as the office can be seen and anything in it lives (logic/alive.ts: somebody there, pets, rain), at a low rate
// that never stops: a task takes minutes, and an office that stands still meanwhile looks dead. Nothing alive, reduced
// motion or a hidden view: nothing is drawn.
//
// Being alive may only cost so much, whatever the machine and the office: QUIET_SHARE of the time, MAX_CALLS_PER_SECOND.
// A dearer picture comes less often, then in a lower quality (logic/quality.ts), and when even that is too much the office
// rests a while after the last change.
//
// And back up, when the machine was only busy for a while. At rest it draws TRIES pictures now and then in which nothing
// moves, and lives on when they are cheap; cheap at the best rate for as long, the quality goes up a step. It waits
// PATIENCE_MS for either, and twice as long after each time that it had to go down again, up to MOST_PATIENCE_MS.
//
// Pure; test/office3d/framePace.test.ts, and test/office3d/aliveOffice.test.ts for the whole office.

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
/** Slower than this it had better rest: below two pictures for each of the 3.7 dips, typing turns into chance movements. */
export const LEAST_FPS = 7.5;
/** What an office left alone may take of the time, picture by picture from its start until the graphics side is done with it. */
export const QUIET_SHARE = 0.15;
/** Only this much below the limit is a quicker rate taken up again, so that it does not go to and fro. */
const CALM = 0.6;
/** The most draw calls a second of an office left alone; `idle` in scripts/office3d-budget.json holds it to that. */
export const MAX_CALLS_PER_SECOND = 1300;
/** So long it waits before it tries more than it does now: 30 seconds, and in the end ten minutes. */
export const PATIENCE_MS = 30_000;
export const MOST_PATIENCE_MS = 600_000;
/** Pictures of one try at rest: too few to be seen or to cost anything. */
export const TRIES = 5;
/** The low rates a machine may be at; after the last one it rests. */
const RATES = [QUIET_FPS, 10, LEAST_FPS];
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
  /** The quality can still be lowered for the sake of the low rate. */
  canLower: boolean;
  /** The step of the picture quality, 0 is the best, and whether this device began with a better one. */
  level: number;
  canRaise: boolean;
  reducedMotion: boolean;
}

export interface PaceStep {
  mode: PaceMode;
  /** The loops (breathing, typing, rain) go on. */
  animate: boolean;
  draw: boolean;
  /** Average time of the last frames drawn at the full rate, whenever there are enough of them: logic/quality.ts nextQuality. */
  averageMs: number | null;
  /** Even at LEAST_FPS a picture takes too long: a lower quality, please (logic/quality.ts cheaperQuality). */
  tooDear: boolean;
  /** Cheap for long enough: a better quality, please (logic/quality.ts dearerQuality). */
  cheap: boolean;
}

export class FramePace {
  private awakeUntil = 0;
  private drawnAt = -Infinity;
  /** The frame before, if it was one at the full rate. */
  private last: number | null = null;
  private samples: number[] = [];
  /** Which of RATES this machine can afford; RATES.length: none. */
  private rate: number;
  private costs: number[] = [];
  private simplest = false;
  private calls = 0;
  private tooDear = false;
  private readonly software: boolean;
  private patience = PATIENCE_MS;
  /** Something dearer was taken up; if it has to be given up again, that was too soon. */
  private raised = false;
  private level: number | null = null;
  /** At QUIET_FPS and well below the limit, and since when. */
  private calm = false;
  private calmSince: number | null = null;
  /** At rest: since when, and how many pictures of a try are left to draw (null: no try). */
  private restSince: number | null = null;
  private trying: number | null = null;
  private proved = false;

  /** `software`: a renderer that says it has no graphics card begins where nothing is afforded, until its pictures prove cheap. */
  constructor(software = false) {
    this.software = software;
    this.rate = software ? RATES.length : 0;
  }

  /** What the last picture took: its draw calls. */
  drew(calls: number): void {
    this.calls = calls;
  }

  /** How long a picture took, one that was not at the full rate. As with the frames, an average of SAMPLES decides. */
  took(ms: number): void {
    this.costs.push(ms);
    if (this.costs.length < (this.trying === null ? SAMPLES : TRIES)) return;
    const average = this.costs.reduce((a, b) => a + b, 0) / this.costs.length;
    this.costs = [];
    const share = (fps: number) => (average * fps) / 1000;
    if (this.trying !== null) {
      this.trying = null;
      this.proved = share(this.simplest ? QUIET_FPS : LEAST_FPS) <= QUIET_SHARE * CALM;
      return;
    }
    this.calm = this.rate === 0 && share(QUIET_FPS) <= QUIET_SHARE * CALM;
    if (this.rate > 0 && share(RATES[this.rate - 1]) <= QUIET_SHARE * CALM) this.rate--;
    else if (this.rate < RATES.length && share(RATES[this.rate]) > QUIET_SHARE) {
      if (this.rate === RATES.length - 1) this.tooDear = true;
      else this.rate++;
    }
  }

  /** What was taken up turned out too dear: longer until the next time. */
  private fell(): void {
    if (this.raised) this.patience = Math.min(MOST_PATIENCE_MS, this.patience * 2);
    this.raised = false;
  }

  /** At rest because of the price: now and then a few pictures as they are, to see whether it is still so. True: one is due. */
  private tryAgain(now: number, s: PaceState): boolean {
    if (this.software || !s.alive || s.reducedMotion || !(s.simplest ? s.canRaise : this.rate === RATES.length)) return false;
    this.restSince ??= now;
    if (this.trying === null) {
      if (now - this.restSince < this.patience) return false;
      this.restSince = now;
      this.trying = 2 * TRIES;
      this.costs = [];
    }
    if (now - this.drawnAt < 1000 / LEAST_FPS) return false;
    // Not told what they took: dear.
    if (this.trying === 0) {
      this.trying = null;
      return false;
    }
    this.trying--;
    return true;
  }

  /** Something changed, or the user touched the picture. */
  wake(now: number): void {
    this.awakeUntil = now + AWAKE_MS;
  }

  /** The view can be seen (again): the time it could not is no frame. */
  begin(): void {
    this.last = null;
    this.calmSince = null;
    this.restSince = null;
  }

  /** One frame of the screen, at `now` milliseconds. */
  next(now: number, s: PaceState): PaceStep {
    const awake = now < this.awakeUntil;
    this.simplest = s.simplest;
    if (s.level !== this.level) {
      if (this.level !== null && s.level > this.level) this.fell();
      this.level = s.level;
      this.costs = [];
      this.calm = false;
    }
    const tooDear = this.tooDear && s.canLower;
    if (this.tooDear && !s.canLower) {
      this.rate = RATES.length;
      this.fell();
    }
    this.tooDear = false;
    let cheap = false;
    if (this.proved) {
      this.proved = false;
      this.raised = true;
      if (s.simplest) {
        this.rate = 0;
        cheap = true;
      } else this.rate = RATES.length - 1;
    }
    // As few pictures as it takes for their draw calls to stay under the most a second.
    const apart = Math.max(this.rate < RATES.length ? 1000 / RATES[this.rate] - EARLY_MS : Infinity, (this.calls * 1000) / MAX_CALLS_PER_SECOND);
    const afforded = apart <= 1000 / LEAST_FPS;
    const animate = !s.reducedMotion && (awake || (s.alive && !s.simplest && afforded));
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
    if (mode !== 'rest') {
      this.restSince = null;
      this.trying = null;
    }
    if (!this.calm || !s.canRaise) this.calmSince = null;
    else if (mode === 'quiet') {
      this.calmSince ??= now;
      if (now - this.calmSince >= this.patience) {
        cheap = true;
        this.raised = true;
        this.calmSince = null;
      }
    }
    const draw = (mode === 'rest' && this.tryAgain(now, s)) || mode === 'full' || (mode !== 'rest' && now - this.drawnAt >= (mode === 'quiet' ? apart : 1000 / FPS[mode] - EARLY_MS));
    if (draw) this.drawnAt = now;
    return { mode, animate, draw, averageMs, tooDear, cheap };
  }
}
