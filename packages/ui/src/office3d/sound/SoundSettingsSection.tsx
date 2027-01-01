// Settings -> World Office -> Office sound controls.
import React, { useId } from 'react';
import { soundEngine } from './engine.ts';
import { setSoundSettings, useSoundSettings } from './settings.ts';

const SOUND_DESCRIPTION =
  '默认关着。打开后，领工资会“叮”一声，买到东西“啵”一声，买下扩建有一小段号角；有人在工位上做事时有很轻的打字声。只在 3D 办公室看得见时响，页面藏起来或切到别的窗口时自动静音；系统开了“减少动态效果”时不放打字声。声音都是现场合成的，不带音频文件。';

export const SoundSettingsSection: React.FC = () => {
  const settings = useSoundSettings();
  const volumeId = useId();
  const descId = useId();

  return (
    <section className="pt-4 mt-4 border-t border-ao-hairline space-y-3" aria-label="办公室声音">
      <h3 className="text-ao-body font-medium text-ao-primary">办公室声音</h3>

      <label className="flex items-center gap-2 text-ao-body text-ao-secondary cursor-pointer select-none">
        <input
          type="checkbox"
          data-testid="world-sound-toggle"
          checked={settings.on}
          aria-describedby={descId}
          onChange={(e) => setSoundSettings({ ...settings, on: e.target.checked })}
          className="w-3 h-3 rounded accent-[var(--ao-accent)] cursor-pointer"
        />
        <span>打开办公室声音</span>
      </label>

      <div className="flex items-center gap-3">
        <label htmlFor={volumeId} className="text-ao-body text-ao-secondary shrink-0">
          音量
        </label>
        <input
          id={volumeId}
          type="range"
          min={0}
          max={100}
          step={10}
          value={settings.volume}
          disabled={!settings.on}
          data-testid="world-sound-volume"
          aria-valuetext={`${settings.volume}%`}
          onChange={(e) => setSoundSettings({ ...settings, volume: Number(e.target.value) })}
          className="w-36 accent-[var(--ao-accent)] cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
        />
        <span className="text-ao-body text-ao-secondary tabular-nums w-10">{settings.volume}%</span>
        <button
          type="button"
          data-testid="world-sound-preview"
          disabled={!settings.on}
          onClick={() => void soundEngine().preview('purchase')}
          className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
        >
          试听
        </button>
      </div>

      <p id={descId} className="text-ao-caption text-ao-muted">
        {SOUND_DESCRIPTION}
      </p>
    </section>
  );
};
