// 「布置办公室」: a few optional built-in pieces, each switched on or off and moved between fixed spots,
// and when the lamps are on.
import type { Office3DLightingMode } from '@agent-office/shared';
import { X } from 'lucide-react';
import { OPTIONAL_PIECES } from '../logic/furniture.ts';
import type { Arrangement } from '../hooks/useArrangement';
import { useEscape } from './useEscape';

const LIGHTING: Array<{ id: Office3DLightingMode; label: string }> = [
  { id: 'auto', label: '跟着时间' },
  { id: 'on', label: '一直开' },
  { id: 'off', label: '一直关' },
];

export function ArrangePanel({ arrangement, onClose }: { arrangement: Arrangement; onClose: () => void }) {
  const { pieces, config, setPiece, setLighting, saveFailed } = arrangement;
  useEscape(onClose);
  return (
    <div
      className="o3d-panel"
      role="dialog"
      aria-label="布置办公室"
      data-testid="office3d-arrange"
    >
      <div className="o3d-row">
        <span className="o3d-panel__title o3d-row__label">布置办公室</span>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭布置" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      <div className="o3d-panel__note">摆上或收起几件小物件，点“换位置”在几个固定位置之间挪动。</div>
      {OPTIONAL_PIECES.map(piece => {
        const state = pieces.get(piece.id) ?? { on: false, spot: 0 };
        const inputId = `o3d-piece-${piece.id}`;
        return (
          <div className="o3d-row" key={piece.id}>
            <input
              id={inputId}
              type="checkbox"
              className="o3d-check"
              checked={state.on}
              onChange={e => setPiece(piece.id, { ...state, on: e.target.checked })}
            />
            <label htmlFor={inputId} className="o3d-row__label">{piece.label}</label>
            <button
              type="button"
              className="o3d-btn"
              disabled={!state.on || piece.spots.length < 2}
              aria-label={`给${piece.label}换位置`}
              onClick={() => setPiece(piece.id, { on: true, spot: (state.spot + 1) % piece.spots.length })}
            >
              换位置
            </button>
          </div>
        );
      })}
      <div className="o3d-panel__title">灯</div>
      <div className="o3d-row" role="radiogroup" aria-label="灯什么时候亮">
        {LIGHTING.map(l => (
          <button
            key={l.id}
            type="button"
            role="radio"
            aria-checked={config.lightingMode === l.id}
            className="o3d-btn"
            onClick={() => setLighting(l.id)}
          >
            {l.label}
          </button>
        ))}
      </div>
      {saveFailed && <div className="o3d-panel__note">没存上，连上内核后再改一次就会保存。</div>}
    </div>
  );
}
