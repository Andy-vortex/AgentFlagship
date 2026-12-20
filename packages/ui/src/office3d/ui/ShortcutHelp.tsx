// 「?」: every shortcut of the 3D office, from the same table that binds them (logic/shortcuts.ts).
// A modal dialog: focus moves in when it opens, Tab stays inside, Esc, the close buttons or a click
// outside close it, and the view puts focus back where it was.
import { useEffect, useId, useRef } from 'react';
import { X } from 'lucide-react';
import { SHORTCUTS, SHORTCUT_GROUPS, zoneAreaLabel } from '../logic/shortcuts.ts';
import type { ZoneId } from '../logic/officePlan.ts';
import { dialogStack, outsideKeyPlan } from '../../components/dialogLogic.ts';

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Esc closes; Tab and Shift + Tab go round the dialog's own buttons and never leave it. */
function trapKeys(e: KeyboardEvent, box: HTMLElement, close: () => void): void {
  if (e.key === 'Escape') {
    // Only this dialog closes: not the card underneath, not the workspace window.
    e.preventDefault();
    e.stopPropagation();
    close();
    return;
  }
  if (e.key !== 'Tab') return;
  const items = Array.from(box.querySelectorAll<HTMLElement>(FOCUSABLE));
  if (items.length === 0) {
    e.preventDefault();
    box.focus({ preventScroll: true });
    return;
  }
  const first = items[0];
  const last = items[items.length - 1];
  const at = document.activeElement;
  const outside = !at || at === box || !box.contains(at);
  if (e.shiftKey && (at === first || outside)) {
    e.preventDefault();
    last.focus({ preventScroll: true });
  } else if (!e.shiftKey && (at === last || outside)) {
    e.preventDefault();
    first.focus({ preventScroll: true });
  }
}

interface ShortcutHelpProps {
  onClose: () => void;
  /** Zones this office does not have yet; their keys are marked in the list. */
  lockedZones: ReadonlySet<ZoneId>;
}

export function ShortcutHelp({ onClose, lockedZones }: ShortcutHelpProps) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  }, [onClose]);

  // Focus moves into the dialog (its title is read first); keys and the click outside are plain DOM
  // listeners on the dialog and its backdrop.
  useEffect(() => {
    const box = ref.current;
    const backdrop = box?.parentElement;
    if (!box || !backdrop) return;
    box.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => trapKeys(e, box, () => close.current());
    const onDown = (e: PointerEvent) => {
      if (e.target === backdrop) close.current();
    };
    // On the page's one stack of modal layers (components/dialogLogic.ts), like the shared Dialog: while it is
    // open the app's own Esc (closing the workspace) and the shop or wardrobe beside it leave Esc alone, and a
    // key pressed with focus outside it (the page body) is still its own, as long as nothing opened on top.
    const stackId = 'o3d-shortcut-help';
    dialogStack.open(stackId);
    const onOutsideKey = (e: KeyboardEvent) => {
      if (!dialogStack.isTop(stackId)) return;
      const plan = outsideKeyPlan(e.key, e.target instanceof Node && box.contains(e.target), e.isComposing);
      if (!plan) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (plan === 'close') close.current();
      else box.focus({ preventScroll: true });
    };
    window.addEventListener('keydown', onOutsideKey, true);
    box.addEventListener('keydown', onKey);
    backdrop.addEventListener('pointerdown', onDown);
    return () => {
      dialogStack.close(stackId);
      window.removeEventListener('keydown', onOutsideKey, true);
      box.removeEventListener('keydown', onKey);
      backdrop.removeEventListener('pointerdown', onDown);
    };
  }, []);

  return (
    <div className="o3d-help-backdrop">
      <div
        ref={ref}
        className="o3d-help"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        data-handles-escape=""
        data-testid="office3d-shortcuts"
      >
        <div className="o3d-row">
          <h2 id={titleId} className="o3d-panel__title o3d-row__label" style={{ margin: 0 }}>3D 办公室的快捷键</h2>
          <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭快捷键说明" onClick={onClose}>
            <X size={14} aria-hidden="true" />
          </button>
        </div>
        <p className="o3d-panel__note" style={{ margin: 0 }}>
          先点一下办公室画面或工具栏，按键才起作用；在输入框里打字、或焦点在名片和面板里时，按键照常输入，不会动镜头。
          鼠标：拖动转视角，右键或按住 Shift 拖动平移，滚轮缩放。
        </p>
        <p className="o3d-panel__note" style={{ margin: 0 }} data-testid="office3d-shortcuts-esc">
          Esc 每次只关最上面的一层：先关开在上面的窗口（快捷指令、钱包、账本、资料、这份说明），再关名片、商店、换装或布置面板，
          什么都没开时才收起整个工作台。焦点在输入框里也一样：比如商店开着时，第一下 Esc 关商店，第二下才收起工作台。
        </p>
        {SHORTCUT_GROUPS.map(group => (
          <section key={group.id} aria-label={group.title}>
            <div className="o3d-panel__title">{group.title}</div>
            <dl className="o3d-help__list">
              {SHORTCUTS.filter(s => s.group === group.id).map(s => {
                const locked = s.action?.kind === 'zone' && lockedZones.has(s.action.zone)
                  ? `（${zoneAreaLabel(s.action.zone)}还没解锁）` : '';
                return (
                  <div className="o3d-help__row" key={s.id} data-shortcut={s.id}>
                    <dt><kbd className="o3d-kbd">{s.label}</kbd></dt>
                    <dd>{s.description}{locked}</dd>
                  </div>
                );
              })}
            </dl>
          </section>
        ))}
        <div className="o3d-row" style={{ justifyContent: 'flex-end' }}>
          <button type="button" className="o3d-btn" data-testid="office3d-shortcuts-done" onClick={onClose}>知道了</button>
        </div>
      </div>
    </div>
  );
}
