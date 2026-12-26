// The little habit on a member's card (block U8): what they like to do while resting, and how to change it: one of the
// eight, the member's own default, or the user's words (at most 20 characters, the rules of the other profile texts).
// It only changes what is seen in the 3D office. Only for members with a stored profile in a ready world.
import { useId, useState } from 'react';
import type { UiError } from '../../api/errors.ts';
import { FormFailure } from '../../components/FormFailure';
import { describeWorldFailure } from '../../world/api.ts';
import { TEXT_LIMITS, textProblem } from '../../world/model.ts';
import { useWorldStore } from '../../world/store.ts';
import { HABITS, habitInText, habitInfo, habitOf } from '../logic/habits.ts';

export function HabitEditor({ memberId }: { memberId: string }) {
  const profile = useWorldStore(s => (s.status === 'ready' ? s.members[memberId] : undefined));
  const update = useWorldStore(s => s.updateMemberProfile);
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState<{ bad: boolean; text: string; why?: UiError } | null>(null);
  const field = useId();
  if (!profile?.known) return null;

  const stored = profile.habit ?? '';
  const habit = habitInfo(habitOf(memberId, stored));
  const own = stored !== '' && !HABITS.some(h => h.label === stored);
  const text = draft ?? (own ? stored : '');
  const problem = textProblem(text, 'habit');

  const save = async (value: string) => {
    if (saving) return;
    setSaving(true);
    setNote(null);
    const result = await update(memberId, { habit: value });
    setSaving(false);
    if (!result.ok) {
      const why = describeWorldFailure('updateMemberProfile', result.error);
      setNote({ bad: true, text: why.headline, why });
      return;
    }
    setDraft(null);
    setNote({ bad: false, text: '已保存，只影响在办公室里歇着时的样子。' });
  };

  return (
    <section className="o3d-habit" aria-label="小习惯">
      <div className="o3d-habit__line">
        <span>小习惯：<strong data-testid="habit-now">{own ? stored : habit.label}</strong></span>
        <button type="button" className="o3d-btn" data-testid="habit-edit" aria-expanded={open} onClick={() => { setOpen(!open); setNote(null); }}>
          {open ? '收起' : '改习惯'}
        </button>
      </div>
      <p className="o3d-habit__about">{own && habitInText(stored) === null
        ? `没认出是哪一种，先照「${habit.label}」活动：${habit.about}。`
        : own ? `照「${habit.label}」活动：${habit.about}。` : `${habit.about}。`}</p>
      {open && (
        <>
          <div className="o3d-habit__choices" role="group" aria-label="选一种">
            {HABITS.map(h => (
              <button key={h.id} type="button" className="o3d-btn" aria-pressed={stored === h.label} title={h.about} disabled={saving} onClick={() => void save(h.label)}>{h.label}</button>
            ))}
            <button type="button" className="o3d-btn" aria-pressed={stored === ''} disabled={saving} title={`这位成员本来就是「${habitInfo(habitOf(memberId)).label}」`} onClick={() => void save('')}>默认</button>
          </div>
          <form className="o3d-habit__own" onSubmit={e => { e.preventDefault(); if (!problem && text.trim()) void save(text); }}>
            <label htmlFor={field}>或者自己写（最多 {TEXT_LIMITS.habit.max} 个字，提到哪一种就照哪一种）</label>
            <div className="o3d-habit__line">
              <input id={field} data-testid="habit-text" value={text} maxLength={60} placeholder="例如：一到下午就想喝茶" aria-invalid={!!problem} onChange={e => { setDraft(e.target.value); setNote(null); }} />
              <button type="submit" className="o3d-btn" disabled={saving || !!problem || !text.trim() || text.trim() === stored}>保存</button>
            </div>
          </form>
        </>
      )}
      {open && problem
        ? <p className="o3d-habit__note" data-bad="" role="alert" data-testid="habit-note">{problem}</p>
        : note?.bad
          ? <FormFailure testId="habit-note" headline={note.text} hint={note.why?.hint} detail={note.why} />
          : note && <p className="o3d-habit__note" role="status" data-testid="habit-note">{note.text}</p>}
    </section>
  );
}
