// Web Audio synthesizer for 3D office cues. Lazily creates an AudioContext only when a sound
// actually needs to play while enabled and audible.
import { CUES, cueLength, isBackground, typingBurst, typingGap, typingPause, type CueName, type CueSpec } from './cues.ts';
import {
  DEFAULT_SOUND_SETTINGS,
  getSoundSettings,
  normalizeSoundSettings,
  subscribeSoundSettings,
  type SoundSettings,
} from './settings.ts';

export interface AudioParamLike {
  value: number;
  setValueAtTime(value: number, startTime: number): unknown;
  exponentialRampToValueAtTime(value: number, endTime: number): unknown;
  setTargetAtTime(target: number, startTime: number, timeConstant: number): unknown;
}

export interface AudioNodeLike {
  connect(destination: AudioNodeLike): unknown;
  disconnect(): void;
}

export interface GainNodeLike extends AudioNodeLike {
  gain: AudioParamLike;
}

export interface BiquadFilterNodeLike extends AudioNodeLike {
  type: BiquadFilterType;
  frequency: AudioParamLike;
  Q: AudioParamLike;
}

export interface OscillatorNodeLike extends AudioNodeLike {
  type: OscillatorType;
  frequency: AudioParamLike;
  start(when?: number): void;
  stop(when?: number): void;
  addEventListener(type: 'ended', listener: () => void, options?: { once?: boolean }): void;
}

export interface AudioBufferLike {
  getChannelData(channel: number): Float32Array;
}

export interface AudioBufferSourceNodeLike extends AudioNodeLike {
  buffer: AudioBufferLike | null;
  start(when?: number): void;
  stop(when?: number): void;
  addEventListener(type: 'ended', listener: () => void, options?: { once?: boolean }): void;
}

export interface AudioLike {
  readonly currentTime: number;
  readonly sampleRate: number;
  readonly state: AudioContextState;
  readonly destination: AudioNodeLike;
  createOscillator(): OscillatorNodeLike;
  createGain(): GainNodeLike;
  createBiquadFilter(): BiquadFilterNodeLike;
  createBuffer(numberOfChannels: number, length: number, sampleRate: number): AudioBufferLike;
  createBufferSource(): AudioBufferSourceNodeLike;
  resume(): Promise<void>;
  suspend(): Promise<void>;
  close(): Promise<void>;
}

export interface SoundEngineDeps {
  createContext: () => AudioLike | null;
  now: () => number;
  random: () => number;
  setTimer: (fn: () => void, ms: number) => number;
  clearTimer: (id: number) => void;
}

export interface SoundConditions {
  viewVisible: boolean;
  pageVisible: boolean;
  focused: boolean;
  reducedMotion: boolean;
  typing: number;
}

export interface SoundEngine {
  play(cue: CueName): boolean;
  preview(cue: CueName): Promise<boolean>;
  setConditions(partial: Partial<SoundConditions>): void;
  setSettings(next: SoundSettings): void;
  dispose(): void;
}

const MAX_CONCURRENT = 3;
const MASTER_GAIN_SCALE = 0.5;
const MASTER_LOWPASS_HZ = 6000;
const MASTER_LOWPASS_Q = 0.7;
const NOISE_SECONDS = 0.25;
const ENVELOPE_FLOOR = 0.0001;
const STOP_TAIL_S = 0.02;
const VOLUME_RAMP_TC = 0.05;

function pickRange(value: number | [number, number], random: () => number): number {
  if (!Array.isArray(value)) return value;
  const r = Math.min(1, Math.max(0, random()));
  return value[0] + r * (value[1] - value[0]);
}

function safeDisconnect(node: AudioNodeLike): void {
  try {
    node.disconnect();
  } catch {
    // ignore
  }
}

export function createSoundEngine(deps: SoundEngineDeps): SoundEngine {
  let settings: SoundSettings = { ...DEFAULT_SOUND_SETTINGS };
  let conditions: SoundConditions = {
    viewVisible: false,
    pageVisible: true,
    focused: true,
    reducedMotion: false,
    typing: 0,
  };

  let ctx: AudioLike | null = null;
  let masterGain: GainNodeLike | null = null;
  let masterLowpass: BiquadFilterNodeLike | null = null;
  let noiseBuffer: AudioBufferLike | null = null;

  const lastPlayedAt = new Map<CueName, number>();
  let activeUntil: number[] = [];

  let typingTimer: number | null = null;
  let typingRemaining = 0;

  function isAudible(): boolean {
    return (
      settings.on &&
      settings.volume > 0 &&
      conditions.viewVisible &&
      conditions.pageVisible &&
      conditions.focused
    );
  }

  function targetMasterGain(): number {
    return (settings.volume / 100) * MASTER_GAIN_SCALE;
  }

  function ensureContext(): AudioLike | null {
    if (ctx) return ctx;
    const created = deps.createContext();
    if (!created) return null;
    ctx = created;
    masterGain = ctx.createGain();
    masterGain.gain.setValueAtTime(targetMasterGain(), ctx.currentTime);
    masterLowpass = ctx.createBiquadFilter();
    masterLowpass.type = 'lowpass';
    masterLowpass.frequency.setValueAtTime(MASTER_LOWPASS_HZ, ctx.currentTime);
    masterLowpass.Q.setValueAtTime(MASTER_LOWPASS_Q, ctx.currentTime);
    masterGain.connect(masterLowpass);
    masterLowpass.connect(ctx.destination);
    return ctx;
  }

  function closeContext(): void {
    if (!ctx) return;
    const old = ctx;
    ctx = null;
    masterGain = null;
    masterLowpass = null;
    noiseBuffer = null;
    void old.close().catch(() => {});
  }

  function getNoiseBuffer(audio: AudioLike): AudioBufferLike {
    if (noiseBuffer) return noiseBuffer;
    const length = Math.max(1, Math.round(NOISE_SECONDS * audio.sampleRate));
    const buffer = audio.createBuffer(1, length, audio.sampleRate);
    const channel = buffer.getChannelData(0);
    for (let i = 0; i < channel.length; i += 1) {
      channel[i] = deps.random() * 2 - 1;
    }
    noiseBuffer = buffer;
    return buffer;
  }

  function scheduleCue(audio: AudioLike, spec: CueSpec): void {
    if (!masterGain) return;
    const t0 = audio.currentTime;
    let sink: AudioNodeLike = masterGain;
    let cueLowpass: BiquadFilterNodeLike | null = null;
    if (spec.lowpassHz !== undefined) {
      cueLowpass = audio.createBiquadFilter();
      cueLowpass.type = 'lowpass';
      cueLowpass.frequency.setValueAtTime(spec.lowpassHz, t0);
      cueLowpass.connect(masterGain);
      sink = cueLowpass;
    }

    let pendingNotes = spec.notes.length;
    const noteEnded = (nodes: AudioNodeLike[]) => {
      for (const node of nodes) safeDisconnect(node);
      pendingNotes -= 1;
      if (pendingNotes <= 0 && cueLowpass) {
        safeDisconnect(cueLowpass);
      }
    };

    for (const note of spec.notes) {
      const start = t0 + note.at;
      const peak = pickRange(note.peak, deps.random);
      const end = start + note.attack + note.decay;
      const stopAt = end + STOP_TAIL_S;

      const gain = audio.createGain();
      gain.gain.setValueAtTime(ENVELOPE_FLOOR, start);
      gain.gain.exponentialRampToValueAtTime(peak, start + note.attack);
      gain.gain.exponentialRampToValueAtTime(ENVELOPE_FLOOR, end);
      gain.connect(sink);

      if (note.wave === 'noise') {
        const source = audio.createBufferSource();
        source.buffer = getNoiseBuffer(audio);
        const nodes: AudioNodeLike[] = [source, gain];
        if (note.bandHz !== undefined) {
          const band = audio.createBiquadFilter();
          band.type = 'bandpass';
          band.frequency.setValueAtTime(pickRange(note.bandHz, deps.random), start);
          if (note.q !== undefined) band.Q.setValueAtTime(note.q, start);
          source.connect(band);
          band.connect(gain);
          nodes.push(band);
        } else {
          source.connect(gain);
        }
        source.addEventListener('ended', () => noteEnded(nodes), { once: true });
        source.start(start);
        source.stop(stopAt);
      } else {
        const osc = audio.createOscillator();
        osc.type = note.wave;
        if (note.hz !== undefined) {
          osc.frequency.setValueAtTime(note.hz, start);
        }
        if (note.hzTo !== undefined && note.glide !== undefined) {
          osc.frequency.exponentialRampToValueAtTime(note.hzTo, start + note.glide);
        }
        osc.connect(gain);
        const nodes: AudioNodeLike[] = [osc, gain];
        osc.addEventListener('ended', () => noteEnded(nodes), { once: true });
        osc.start(start);
        osc.stop(stopAt);
      }
    }
  }

  function stopTyping(): void {
    if (typingTimer !== null) {
      deps.clearTimer(typingTimer);
      typingTimer = null;
    }
    typingRemaining = 0;
  }

  function canType(): boolean {
    return conditions.typing > 0 && isAudible() && !conditions.reducedMotion;
  }

  function onTypingTick(): void {
    typingTimer = null;
    if (!canType()) return;
    play('typing');
    typingRemaining -= 1;
    let delay: number;
    if (typingRemaining <= 0) {
      typingRemaining = typingBurst(deps.random);
      delay = typingPause(deps.random);
    } else {
      delay = typingGap(conditions.typing, deps.random);
    }
    typingTimer = deps.setTimer(onTypingTick, delay);
  }

  function syncTyping(): void {
    if (!canType()) {
      stopTyping();
      return;
    }
    if (typingTimer === null) {
      typingRemaining = typingBurst(deps.random);
      typingTimer = deps.setTimer(onTypingTick, typingGap(conditions.typing, deps.random));
    }
  }

  function play(cue: CueName): boolean {
    if (!isAudible()) return false;
    const spec = CUES[cue];
    const now = deps.now();
    const prev = lastPlayedAt.get(cue);
    if (prev !== undefined && now - prev < spec.minGapMs) return false;

    if (!isBackground(cue)) {
      activeUntil = activeUntil.filter((until) => until > now);
      if (activeUntil.length >= MAX_CONCURRENT) return false;
    }

    const audio = ensureContext();
    if (!audio) return false;
    if (audio.state !== 'running') {
      void audio.resume().catch(() => {});
      return false;
    }

    lastPlayedAt.set(cue, now);
    if (!isBackground(cue)) {
      activeUntil.push(now + cueLength(spec) * 1000);
    }
    scheduleCue(audio, spec);
    return true;
  }

  async function preview(cue: CueName): Promise<boolean> {
    if (!settings.on || settings.volume <= 0) return false;
    const audio = ensureContext();
    if (!audio) return false;
    if (audio.state !== 'running') {
      try {
        await audio.resume();
      } catch {
        return false;
      }
    }
    if (ctx !== audio || !settings.on || settings.volume <= 0 || audio.state !== 'running') {
      return false;
    }
    scheduleCue(audio, CUES[cue]);
    return true;
  }

  function setConditions(partial: Partial<SoundConditions>): void {
    const wasAudible = isAudible();
    const prevTyping = conditions.typing;
    conditions = { ...conditions, ...partial };
    const nowAudible = isAudible();

    if (wasAudible && !nowAudible) {
      stopTyping();
      if (ctx) void ctx.suspend().catch(() => {});
      return;
    }
    if (!wasAudible && nowAudible) {
      if (ctx) void ctx.resume().catch(() => {});
      syncTyping();
      return;
    }
    if (prevTyping !== conditions.typing) {
      stopTyping();
    }
    syncTyping();
  }

  function setSettings(next: SoundSettings): void {
    const prevOn = settings.on;
    const prevVolume = settings.volume;
    const wasAudible = isAudible();
    settings = normalizeSoundSettings(next);

    if (!settings.on) {
      stopTyping();
      closeContext();
      return;
    }
    if (ctx && masterGain && settings.volume !== prevVolume) {
      masterGain.gain.setTargetAtTime(targetMasterGain(), ctx.currentTime, VOLUME_RAMP_TC);
    }

    const nowAudible = isAudible();
    if (wasAudible && !nowAudible) {
      stopTyping();
      if (ctx) void ctx.suspend().catch(() => {});
    } else if (!wasAudible && nowAudible) {
      if (ctx && prevOn) void ctx.resume().catch(() => {});
      syncTyping();
    } else {
      syncTyping();
    }
  }

  function dispose(): void {
    stopTyping();
    closeContext();
  }

  return { play, preview, setConditions, setSettings, dispose };
}

type AudioCtor = new () => AudioLike;

function createBrowserAudioContext(): AudioLike | null {
  if (typeof window === 'undefined') return null;
  const w = window as unknown as { AudioContext?: AudioCtor; webkitAudioContext?: AudioCtor };
  const Ctor = w.AudioContext ?? w.webkitAudioContext;
  if (!Ctor) return null;
  try {
    return new Ctor();
  } catch {
    return null;
  }
}

let singleton: SoundEngine | null = null;

export function soundEngine(): SoundEngine {
  if (!singleton) {
    const engine = createSoundEngine({
      createContext: createBrowserAudioContext,
      now: () => Date.now(),
      random: () => Math.random(),
      setTimer: (fn, ms) => window.setTimeout(fn, ms),
      clearTimer: (id) => window.clearTimeout(id),
    });
    engine.setSettings(getSoundSettings());
    subscribeSoundSettings(() => {
      engine.setSettings(getSoundSettings());
    });
    singleton = engine;
  }
  return singleton;
}
