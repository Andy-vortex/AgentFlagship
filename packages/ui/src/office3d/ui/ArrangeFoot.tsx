// The foot of 「布置办公室」 (block ARR), always in sight however far the list is scrolled: what was refused and why, what
// nobody knows for want of an answer, and what was found or done last (logic/arrangeSaid.ts).
import { CircleHelp, TriangleAlert } from 'lucide-react';
import { describeWorldFailure } from '../../world/api.ts';
import type { LayoutRefusal } from '../../world/layoutQueue.ts';
import { useWorldStore } from '../../world/store.ts';
import type { Arrangement } from '../hooks/useArrangement';
import { unknownText } from '../logic/arrangeSaid.ts';
import { refusalLines } from '../logic/layoutShown.ts';

export function refusalReason(error: LayoutRefusal['error']): string {
  const why = describeWorldFailure('arrangeOffice', error);
  return `${why.headline.replace(/^[^：]*：/, '')}。${why.hint}`;
}

export function ArrangeFoot({ arrangement, text, busy }: { arrangement: Arrangement; text: string; busy: boolean }) {
  const save = useWorldStore(s => s.layoutSave);
  const catalog = useWorldStore(s => s.catalog);
  const stored = useWorldStore(s => s.layout);
  const reading = useWorldStore(s => (s.syncing ? 'reading' : s.error ? 'failed' : 'read'));
  const { notStored, saveFailed, retrying, retrySave } = arrangement;
  const nameOf = (id: string) => catalog?.items.find(i => i.id === id)?.name ?? id;
  const refused = refusalLines(save.refused, nameOf, r => refusalReason(r.error), {
    reading, stands: ownedId => !!stored?.placements.some(p => p.ownedId === ownedId),
  });
  const unknown = unknownText(save, stored, nameOf);
  return (
    <div className="o3d-arrange-foot">
      {refused.length > 0 && (
        <div className="o3d-arrange-foot__part" role="alert" data-testid="office3d-arrange-refused">
          <TriangleAlert size={14} aria-hidden="true" />
          <div className="o3d-arrange-foot__words">{refused.map(line => <p key={line}>{line}</p>)}</div>
          <button type="button" className="o3d-btn" onClick={() => useWorldStore.getState().dismissLayoutRefusals()}>知道了</button>
        </div>
      )}
      {notStored.length > 0 && (
        // A change accepted here and then refused when saved (another tab filled the stored list): never silent.
        <div className="o3d-arrange-foot__part" role="alert" data-testid="office3d-arrange-not-stored">
          <TriangleAlert size={14} aria-hidden="true" />
          <p className="o3d-arrange-foot__words">{notStored.map(n => `「${n.what}」没存上：${n.reason}`).join('；')}</p>
        </div>
      )}
      {(unknown || saveFailed) && (
        <div className="o3d-arrange-foot__part" role="status" data-testid="office3d-arrange-unsaved">
          <CircleHelp size={14} aria-hidden="true" />
          <div className="o3d-arrange-foot__words">
            {unknown && <p>{unknown}</p>}
            {saveFailed && <p>还有改动没存上，只留在这一页，刷新就会丢。{retrying ? '过一会儿会自动再试。' : '自动重试也没成功。'}</p>}
          </div>
          <button type="button" className="o3d-btn" onClick={retrySave}>再试一次</button>
        </div>
      )}
      {/* Busy while the answer is awaited: read out once, with how it ended. */}
      <p className="o3d-arrange-said" role="status" aria-busy={busy || undefined} data-testid="office3d-arrange-note">{text}</p>
    </div>
  );
}
