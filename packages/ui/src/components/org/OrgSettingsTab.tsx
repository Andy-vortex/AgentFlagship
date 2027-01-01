import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { create } from 'zustand';
import { AlertCircle, AlertTriangle, CheckCircle2, Info, Plus, RefreshCw, ShieldCheck, UserRound } from 'lucide-react';
import type { OrgAcknowledge, OrgDiagnostic, OrgPreset, OrgSnapshot } from '@agent-office/shared';
import { describeFailure, kernelHttpError, type UiError } from '../../api/errors.ts';
import { useOrgSync } from '../../org/hooks';
import { useOrgStore, type OrgSaveOutcome } from '../../org/store.ts';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useMemberNames } from '../../world/hooks';
import { PositionMark } from './BadgeMark';
import { FormFailure } from '../FormFailure';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { REREAD, importedText } from './doubtText.ts';
import { EnforceDialog } from './EnforceDialog';
import { ENFORCE_REFUSED, needsRepair, switchText } from './enforceText.ts';
import { OrgChart } from './OrgChart';
import { OrgTransfer } from './OrgTransfer';
import { useSkillName } from './skillNames.ts';
import { PositionEditor } from './PositionEditor';
import { PresetConfirm } from './PresetConfirm';
import {
  addPosition, assignPosition, canAddPosition, draftAfterSave, draftOf, draftShapes, holdersOf, isDirty, isLost, limitsChanged, needsYes, newPositionId, overLatest, payClashes,
  placeOf, problemsOf, requestOf, restrictionCount, settled, type DraftProblem, type OrgDraft,
} from './orgDraft.ts';
import { CLASH_WORDS, NOTHING_ACCEPTED, PAY_TEXT, payMoved, payMovedText, payUnconfirmed, storedRow, withPay } from './orgPay.ts';
import { ORG_TEXT, RULE_NAME, findingText, orgText } from './orgText.ts';
import { PaySection } from './PaySection';
import { SwitchProblem } from './SwitchProblem';
import { SwitchedOff } from './SwitchedOff';
import { UnreadableOrg } from './UnreadableOrg';
import { WriteDoubt } from './WriteDoubt';

/** The draft that was last sent, and whether to ask about switching the limits on once it is saved: its answer may come late. */
interface Sent { draft: OrgDraft; ask: boolean }

type Notice = { tone: 'ok' | 'bad'; text: string; hint?: string; detail?: UiError } | null;

/**
 * The unsaved draft outlives the settings window: closing it by accident loses nothing. So does what is said of a save that
 * was on its way then (`notice`, and `asking`: whether to switch the limits on now). Never stored.
 */
interface Kept { draft: OrgDraft | null; selectedId: string | null; sent: Sent | null; notice: Notice; asking: boolean }
const useDraftStore = create<Kept>(() => ({ draft: null, selectedId: null, sent: null, notice: null, asking: false }));
const setNotice = (notice: Notice) => useDraftStore.setState({ notice });
const setAsking = (asking: boolean) => useDraftStore.setState({ asking });
const setDraft = (draft: OrgDraft | null) => useDraftStore.setState({ draft });

const LIMITS_OFF = '职位限制已经关掉。';
const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** Only where there is a page to say it on: the one of damaged data says itself how the limits are. */
const saidOff = () => { if (useOrgStore.getState().org) setNotice({ tone: 'ok', text: LIMITS_OFF }); };

/** 设置 → 团队 → 组织架构：职位、职责、权限、谁担任什么，以及要不要让限制生效。 */
export const OrgSettingsTab: React.FC = () => <><SwitchProblem onOff={saidOff} /><SwitchedOff /><DoubtAlone /><OrgTab /></>;

/** While there is no page with its save bar to tell it. */
const DoubtAlone: React.FC = () => (useOrgStore((s) => s.org !== null) ? null : <WriteDoubt kept={useDraftStore.getState().draft !== null} className="mb-5" />);

const OrgTab: React.FC = () => {
  useOrgSync();
  const status = useOrgStore((s) => s.status);
  const org = useOrgStore((s) => s.org);
  const error = useOrgStore((s) => s.error);
  const load = useOrgStore((s) => s.load);
  const unreadable = useOrgStore((s) => s.unreadable);

  if (status === 'unavailable') return <Unavailable />;
  if (unreadable && error) return <UnreadableOrg limits={unreadable} what={error.serverMessage} />;
  if (org) return <OrgPage org={org} />;
  if (status === 'error' && error) {
    const copy = describeFailure('loadOrg', error);
    return (
      <div role="alert" data-testid="org-error" className="rounded-lg border border-ao-hairline p-3 space-y-2">
        <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
          <AlertCircle className="w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />{copy.headline}
        </p>
        <p className="text-ao-body text-ao-secondary">{copy.hint}</p>
        <button type="button" onClick={() => void load()} className={button}>重新加载</button>
      </div>
    );
  }
  return (
    <p role="status" className="flex items-center gap-2 text-ao-body text-ao-muted">
      <RefreshCw className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />正在载入组织架构…
    </p>
  );
};

const Unavailable: React.FC = () => (
  <div data-testid="org-unavailable" className="space-y-4">
    <div className="rounded-xl border border-ao-hairline bg-ao-canvas p-4">
      <p className="flex items-center gap-2 text-ao-title font-medium text-ao-primary">
        <Info className="w-4 h-4 text-ao-muted shrink-0" aria-hidden="true" />{ORG_TEXT.unavailableTitle}
      </p>
      <p className="mt-1 text-ao-body text-ao-secondary">{ORG_TEXT.unavailableBody}</p>
      <p className="mt-3 text-ao-body text-ao-secondary">{ORG_TEXT.unavailableLater}</p>
      <ul className="mt-1 list-disc pl-5 space-y-0.5 text-ao-body text-ao-secondary">
        {ORG_TEXT.unavailableList.map((line) => <li key={line}>{line}</li>)}
      </ul>
    </div>
    <AlwaysTrue />
  </div>
);

/** What no setting on this page changes. */
const AlwaysTrue: React.FC = () => (
  <div className="rounded-xl border border-ao-hairline p-3 space-y-2 text-ao-body text-ao-secondary" data-testid="org-always-true">
    <p className="flex items-start gap-2"><ShieldCheck className="mt-0.5 w-3.5 h-3.5 text-ao-accent shrink-0" aria-hidden="true" />{ORG_TEXT.onlyYou}{ORG_TEXT.yourSwitches}</p>
    <p className="flex items-start gap-2"><UserRound className="mt-0.5 w-3.5 h-3.5 text-ao-accent shrink-0" aria-hidden="true" />{ORG_TEXT.oneLeader}</p>
  </div>
);

/** Saved by somebody else meanwhile. Salary multipliers that differ are told one by one and stay as they are saved now unless ticked. */
const Elsewhere: React.FC<{ draft: OrgDraft; org: OrgSnapshot; nameOf: (agentId: string) => string; onLatest: () => void; onMine: (next: OrgDraft) => void }> = ({ draft, org, nameOf, onLatest, onMine }) => {
  const [ticks, setTicks] = useState({ draft, accepted: NOTHING_ACCEPTED });
  const [notTaken, setNotTaken] = useState('');
  // A tick is for the numbers it was made beside.
  const accepted = ticks.draft === draft ? ticks.accepted : NOTHING_ACCEPTED;
  const pay = payClashes(draft, org);
  const latestGuard = `org-take-latest ${org.revision}`;
  const mineGuard = `org-keep-mine ${org.revision}`;
  const latestCooling = useGuardCooling(latestGuard);
  const mineCooling = useGuardCooling(mineGuard);
  const showing = JSON.stringify([org.revision, [...accepted].sort()]);
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>([showing], onChanged);
  return (
    <div role="alert" data-testid="org-elsewhere" data-focus-place {...oneClickPerBurst} className="rounded-lg border border-amber-500/60 bg-amber-500/10 p-3 space-y-2">
      <p className="text-ao-body text-ao-primary">组织架构刚在别处被改过，和你正在改的不是同一版。</p>
      {pay.length > 0 && (
        <PaySection
          pay={pay} changes={[]} accepted={accepted} busy={false} nameOf={nameOf} words={CLASH_WORDS} name="org-elsewhere-pay"
          onTick={(row, on) => setTicks({ draft, accepted: withPay(accepted, row, on) })}
        />
      )}
      <div className="flex flex-wrap gap-2">
        <button
          type="button"
          data-testid="org-take-latest"
          aria-disabled={latestCooling || undefined}
          {...agreesTo(
            latestGuard,
            (waited) => {
              if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                setNotTaken(whyNot('just-changed', '没有放弃改动', '冲突说明', '看最新的，放弃我的改动'));
                return false;
              }
              setNotTaken('');
              onLatest();
              return true;
            },
            (why) => setNotTaken(whyNot(why, '没有放弃改动', '冲突说明', '看最新的，放弃我的改动')),
          )}
          className={`${button}${latestCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
        >
          <GuardLabel label="看最新的，放弃我的改动" cooling={latestCooling} />
        </button>
        <button
          type="button"
          data-testid="org-keep-mine"
          aria-disabled={mineCooling || undefined}
          {...agreesTo(
            mineGuard,
            (waited) => {
              if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                setNotTaken(whyNot('just-changed', '没有覆盖', '冲突说明', '用我的改动盖掉它', 'overwrite'));
                return false;
              }
              setNotTaken('');
              onMine(overLatest(draft, org, accepted));
              return true;
            },
            (why) => setNotTaken(whyNot(why, '没有覆盖', '冲突说明', '用我的改动盖掉它', 'overwrite')),
          )}
          className={`${button}${mineCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
        >
          <GuardLabel label="用我的改动盖掉它" cooling={mineCooling} />
        </button>
      </div>
      {notTaken && <p role="alert" data-testid="org-elsewhere-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
    </div>
  );
};

const OrgPage: React.FC<{ org: OrgSnapshot }> = ({ org }) => {
  const save = useOrgStore((s) => s.save);
  const switchOff = useOrgStore((s) => s.switchOff);
  const settleSwitch = useOrgStore((s) => s.settleSwitch);
  const unsure = useOrgStore((s) => s.switchProblem?.now === 'unknown');
  const doubt = useOrgStore((s) => s.doubt);
  const writing = useOrgStore((s) => s.writing);
  const busy = writing !== null;
  /** Whether the last save or import is stored is not known: first it is read again. */
  const unread = doubt?.now === 'unknown';
  const presets = useOrgStore((s) => s.presets);
  const loadPresets = useOrgStore((s) => s.loadPresets);
  const enforceable = useOrgStore((s) => s.enforceable);
  const agents = useOfficeStore((s) => s.agents);
  const memberName = useMemberNames();
  const held = useDraftStore((s) => s.draft);
  const selectedId = useDraftStore((s) => s.selectedId);
  const notice = useDraftStore((s) => s.notice);
  const asking = useDraftStore((s) => s.asking);
  /** null: closed; else what the dialog is about to do. */
  const [turning, setTurning] = useState<'on' | 'off' | null>(null);
  const [turnProblem, setTurnProblem] = useState<string | null>(null);
  /** Findings a refusal came with; newer than the ones on the page. */
  const [findings, setFindings] = useState<OrgDiagnostic[] | null>(null);
  /** A save the kernel refused while the limits hold, with its findings: open for as long as the draft is the one it refused. */
  const [confirming, setConfirming] = useState<{ draft: OrgDraft; findings: OrgDiagnostic[]; problem: string | null } | null>(null);
  /** The template waiting for a yes: every one does, whatever it takes away. */
  const [template, setTemplate] = useState<OrgPreset | null>(null);
  /** The input the service refused, for as long as the draft is the one it refused. */
  const [refused, setRefused] = useState<{ draft: OrgDraft; problem: DraftProblem } | null>(null);

  useEffect(() => { void loadPresets(); }, [loadPresets]);
  // Leaving ends what was said, but not before it was: a write that is on its way still has something to say.
  useEffect(() => () => { if (!useOrgStore.getState().writing) useDraftStore.setState({ notice: null, asking: false }); }, []);
  // Without an answer, but stored: found by reading, now or later, perhaps while this page was closed.
  useLayoutEffect(() => {
    const { doubt: open, dismissDoubt } = useOrgStore.getState();
    if (!doubt || doubt !== open || doubt.now !== 'stored') return;
    dismissDoubt();
    const { sent, draft: now } = useDraftStore.getState();
    if (doubt.kind === 'import') {
      const changed = doubt.org!.revision !== doubt.revision;
      setAsking(false);
      return setNotice({ tone: 'ok', text: `${importedText(changed, doubt.org!.enforced)}${changed ? REREAD : ''}` });
    }
    if (sent) setDraft(draftAfterSave({ ok: true, org: doubt.org! }, sent.draft, now));
    setNotice({ tone: 'ok', text: `已保存。${REREAD}` });
    setAsking(sent?.ask ?? false);
  }, [doubt]);

  // An untouched page follows the saved data; a touched one keeps the user's edits (see `elsewhere`).
  const draft = held ?? draftOf(org);
  const shapes = draftShapes(draft, org);
  const dirty = held !== null && isDirty(held, org);
  const elsewhere = dirty && draft.revision !== org.revision;
  /** Why saving is off, said beside the button. */
  const blocked = elsewhere ? (payClashes(draft, org).length ? PAY_TEXT.clashRows : PAY_TEXT.clash) : null;
  const problems = problemsOf(draft);
  const shown = refused?.draft === draft ? [...problems, refused.problem] : problems;
  const selected = draft.positions.find((p) => p.id === selectedId) ?? draft.positions[0];
  const skillName = useSkillName();
  // The import preview names the skills of a position too.
  const nameOf = (id: string) => (id.startsWith('skill:') ? skillName(id) : memberName(id).name);
  const select = (id: string) => useDraftStore.setState({ selectedId: id });
  const clear = () => { setNotice(null); if (!unread) useOrgStore.getState().dismissDoubt(); };
  const edit = (next: OrgDraft) => { clear(); setAsking(false); setTemplate(null); setDraft(settled(next)); };
  const presetButton = useRef<HTMLButtonElement | null>(null);
  const takePreset = (p: OrgPreset, next: OrgDraft) => { edit(next); setNotice({ tone: 'ok', text: `已换成「${p.name}」模板，还没有保存。` }); presetButton.current?.focus(); };

  const send = (enforced: boolean, acknowledge?: OrgAcknowledge[]): Promise<OrgSaveOutcome> => {
    useDraftStore.setState({ sent: { draft, ask: !enforced && enforceable && limitsChanged(draft, org) } });
    return save(requestOf(draft, enforced, acknowledge), enforced !== org.enforced);
  };
  const refusal = (o: Exclude<OrgSaveOutcome, { ok: true }>): { text: string; hint?: string; detail?: UiError } => {
    if (o.reason === 'conflict') return { text: '没有保存：组织架构刚在别处被改过。', hint: '你的改动还在，请在页面上方选一个办法。' };
    if (o.reason === 'notReady') return { text: '没有生效：体检发现了新的问题，请看过再确认。' };
    if (o.reason === 'payNotConfirmed') return { text: PAY_TEXT.notConfirmed, hint: payUnconfirmed(o.differences) };
    if (o.reason === 'busy') return { text: '没有保存：上一次改动还没有结束。' };
    if (o.reason === 'unavailable') return { text: '没有保存：本地服务现在没有组织架构功能。' };
    const copy = describeFailure('saveOrg', o.error);
    return { text: `${copy.headline.replace(/。$/, '')}。`, hint: copy.hint, detail: copy };
  };

  /** Refused although every finding was accepted: the kernel applies no positions, so the page may be wrong about the state. */
  const notYet = () => { void useOrgStore.getState().load(); return ENFORCE_REFUSED.notYet; };

  /** `acknowledge`: the findings ticked one by one in the dialog; the first try never has any. */
  const onSave = async (acknowledge?: OrgAcknowledge[]) => {
    if (busy || unread) return;
    if (problems.length) {
      select(problems[0].positionId);
      setNotice({ tone: 'bad', text: '没有保存：有几处要先改好，已标出。' });
      return;
    }
    const ask = !org.enforced && enforceable && limitsChanged(draft, org);
    const outcome = await send(org.enforced, acknowledge);
    setDraft(draftAfterSave(outcome, draft, useDraftStore.getState().draft));
    if (!outcome.ok && outcome.reason === 'notReady') {
      const { diagnostics } = outcome;
      if (!enforceable || !needsYes(diagnostics, acknowledge)) {
        setConfirming(null);
        return setNotice({ tone: 'bad', text: notYet() });
      }
      // Closed while the second try was on its way: it stays closed.
      setConfirming((open) => (acknowledge && !open ? null : { draft, findings: diagnostics, problem: acknowledge ? ENFORCE_REFUSED.saveAgain : null }));
      return setNotice({ tone: 'bad', text: ENFORCE_REFUSED.save, hint: ENFORCE_REFUSED.saveHint });
    }
    setConfirming(null);
    // What is known of it is told by WriteDoubt, or by the effect above.
    if (outcome.ok ? outcome.reread : outcome.reason === 'failed' && outcome.unanswered) return outcome.ok ? undefined : setNotice(null);
    if (!outcome.ok) {
      const said = refusal(outcome);
      const place = outcome.reason === 'failed' && outcome.path ? placeOf(draft, outcome.path) : null;
      if (outcome.reason === 'failed' && place) {
        select(place.positionId);
        setRefused({ draft, problem: { ...place, text: outcome.error.serverMessage ?? '不符合要求' } });
        said.hint = '已标出，改好再保存。';
        said.detail = undefined;
      }
      return setNotice({ tone: 'bad', ...said });
    }
    setNotice({ tone: 'ok', text: '已保存。' });
    setAsking(ask);
  };

  /** Why the limits are not known to be as asked; null when they are, by a yes to this or not. */
  const stillOpen = (): string | null => {
    const open = useOrgStore.getState().switchProblem;
    return open && open.now !== open.wanted ? switchText(open) : null;
  };
  /** An organization with a position that is gone cannot be saved, so its limits have a way off of their own. */
  const turnOffUnsaved = async (): Promise<string | null> => {
    await switchOff();
    return stillOpen();
  };
  /** The question stays to be pressed again, but for a switch that takes no writing: its way out is above the page (SwitchProblem). */
  const isStuck = (problem: string) => (needsRepair(useOrgStore.getState().switchProblem) ? setTurning(null) : setTurnProblem(problem));
  const onTurn = async (acknowledge: OrgAcknowledge[]) => {
    const on = turning === 'on';
    if (!on && org.members.some((m) => isLost(org, m.positionId))) {
      const problem = await turnOffUnsaved();
      if (problem) return isStuck(problem);
    } else {
      const outcome = await send(on, acknowledge);
      if (!outcome.ok && outcome.reason === 'notReady') {
        setFindings(outcome.diagnostics);
        return setTurnProblem(needsYes(outcome.diagnostics, acknowledge) ? refusal(outcome).text : notYet());
      }
      await settleSwitch(on ? 'on' : 'off', outcome.ok ? null : outcome.reason === 'failed' ? outcome.error : kernelHttpError(409, { error: refusal(outcome).text }, ''));
      const problem = stillOpen();
      if (problem) return isStuck(problem);
    }
    setTurning(null);
    setDraft(null);
    setAsking(false);
    // Said only of what this did: otherwise SwitchProblem tells how they came to be so.
    setNotice(useOrgStore.getState().switchProblem ? null : { tone: 'ok', text: on ? '职位限制已经生效。' : LIMITS_OFF });
  };
  const openTurn = (to: 'on' | 'off') => { setTurnProblem(null); setFindings(null); setTurning(to); };

  const bad = !asking && notice?.tone === 'bad' ? notice : null;
  const words = orgText(org.enforced);
  const people = [...agents.filter((a) => a.installed).map((a) => a.id)];
  for (const m of draft.members) if ((m.positionId || m.departmentId || m.reportsTo) && !people.includes(m.agentId)) people.push(m.agentId);
  const moved = new Map(dirty ? payMoved(org, draft).map((row) => [row.id, payMovedText(row)]) : []);
  const inList = new Set(agents.filter((a) => a.installed).map((a) => a.id));

  return (
    <div data-testid="org-page" className="space-y-5">
      <section
        aria-label="职位限制" data-testid="org-enforcement" data-enforced={unsure ? 'unknown' : org.enforced}
        className={`rounded-xl border p-3 flex items-start gap-3 ${org.enforced && !unsure ? 'border-emerald-500/50 bg-emerald-500/10' : 'border-ao-hairline bg-ao-canvas'}`}
      >
        <div className="min-w-0 flex-1">
          <p className="text-ao-title font-medium text-ao-primary">{unsure ? ORG_TEXT.limitsUnknown : org.enforced ? ORG_TEXT.active : ORG_TEXT.inactive}</p>
          <p className="mt-0.5 text-ao-body text-ao-secondary">{unsure ? `${ORG_TEXT.limitsUnknownBody}上次读到的是${org.enforced ? '已生效' : '未生效'}。` : words.body}</p>
          {!enforceable && !org.enforced && !unsure && <p className="mt-0.5 text-ao-body text-ao-secondary">{ORG_TEXT.notEnforceable}</p>}
          {dirty && (enforceable || org.enforced) && <p className="mt-0.5 text-ao-caption text-ao-muted">先保存改动，再来开关。</p>}
        </div>
        <button
          type="button" data-testid="org-enforce-toggle" disabled={dirty || busy || unread || (!enforceable && !org.enforced)} onClick={() => openTurn(org.enforced ? 'off' : 'on')}
          className={`${button} shrink-0`}
        >
          {org.enforced ? '关掉限制…' : '让限制生效…'}
        </button>
      </section>

      {elsewhere && (
        <Elsewhere
          key={org.revision} draft={draft} org={org} nameOf={nameOf}
          onLatest={() => { setDraft(null); clear(); }} onMine={(next) => { setDraft(next); clear(); setTemplate(null); }}
        />
      )}

      {presets && (
        <section aria-label="公司架构模板">
          <h3 className="text-ao-body font-medium text-ao-primary">从模板开始</h3>
          <p className="text-ao-caption text-ao-muted">会换掉现在的职位和规则；保存之前都可以放弃。</p>
          <div className="mt-2 grid grid-cols-1 sm:grid-cols-3 gap-2">
            {presets.map((p) => (
              <button
                key={p.key} type="button" data-testid={`org-preset-${p.key}`}
                onClick={(e) => { presetButton.current = e.currentTarget; setTemplate(p); }}
                className="p-2.5 rounded-xl border border-ao-hairline bg-ao-canvas text-left cursor-pointer transition-colors hover:border-ao-strong"
              >
                <span className="block text-ao-body font-medium text-ao-primary">{p.name}</span>
                <span className="block mt-0.5 text-ao-caption text-ao-secondary">{p.summary}</span>
              </button>
            ))}
          </div>
          {template && (
            // Ticks are for the comparison they were made in: another template, or a draft that is another by now, starts with none.
            <PresetConfirm
              key={template.key} draft={draft} base={held ?? org.revision} preset={template} enforced={org.enforced} nameOf={nameOf}
              onTake={(next) => takePreset(template, next)} onClose={() => { setTemplate(null); presetButton.current?.focus(); }}
            />
          )}
        </section>
      )}

      <section aria-label="职位" className="grid grid-cols-1 sm:grid-cols-[168px_minmax(0,1fr)] gap-4 items-start">
        <div className="space-y-1">
          <h3 className="mb-1 text-ao-body font-medium text-ao-primary">职位</h3>
          <ul className="space-y-0.5">
            {draft.positions.map((p) => {
              const active = p.id === selected.id;
              const count = holdersOf(draft, p.id).length;
              const limits = restrictionCount(p.grants);
              return (
                <li key={p.id}>
                  <button
                    type="button" aria-current={active ? 'true' : undefined} data-testid={`org-position-${p.id}`} onClick={() => select(p.id)}
                    className={`w-full px-2 py-1.5 rounded-md border text-left cursor-pointer transition-colors ${active ? 'bg-ao-elevated border-ao-hairline' : 'border-transparent hover:bg-ao-hover'}`}
                  >
                    <span className="flex items-center gap-2">
                      <PositionMark position={{ badge: p.badge, badgeShape: shapes.get(p.id)! }} />
                      <span className={`min-w-0 flex-1 truncate text-ao-body ${active ? 'font-medium text-ao-primary' : 'text-ao-secondary'}`}>{p.name.trim() || '未命名'}</span>
                      {shown.some((x) => x.positionId === p.id) && <AlertCircle className="w-3 h-3 text-red-600 dark:text-red-400 shrink-0" aria-label="有要改的地方" />}
                    </span>
                    <span className="block pl-[22px] text-ao-caption text-ao-muted">{count ? `${count} 人` : p.id === 'pos.chairman' ? '默认就是你' : '没人担任'}{limits ? ` · ${limits} 项限制` : ''}</span>
                  </button>
                </li>
              );
            })}
          </ul>
          <button
            type="button" data-testid="org-position-add" disabled={!canAddPosition(draft)}
            onClick={() => { const id = newPositionId(); edit(addPosition(draft, id)); select(id); }}
            className="w-full h-7 px-2 rounded-md flex items-center gap-1.5 text-ao-body text-ao-secondary ao-btn-quiet cursor-pointer disabled:cursor-not-allowed"
          >
            <Plus className="w-3 h-3" aria-hidden="true" />新建职位
          </button>
        </div>
        <PositionEditor key={selected.id} draft={draft} position={selected} badgeShape={shapes.get(selected.id)!} savedPct={storedRow(org.positions, draft, selected.id)?.payMultiplierPct ?? null} stored={org} problems={shown} enforced={org.enforced} nameOf={nameOf} onChange={edit} />
      </section>

      <section aria-label="谁担任什么职位" className="pt-4 border-t border-ao-hairline">
        <h3 className="text-ao-body font-medium text-ao-primary">谁担任什么职位</h3>
        <p data-testid="org-no-position-note" className="text-ao-body text-ao-secondary">{words.withoutPosition}</p>
        <ul className="mt-2 grid grid-cols-1 sm:grid-cols-2 gap-x-5 gap-y-1.5">
          {people.map((id) => {
            const name = memberName(id);
            const heldId = draft.members.find((m) => m.agentId === id)?.positionId ?? null;
            const lost = isLost(draft, heldId);
            const notes = [lost && `org-member-lost-${id}`, moved.has(id) && `org-member-pay-${id}`].filter(Boolean).join(' ');
            return (
              <li key={id} className="flex flex-wrap items-center gap-x-2">
                <span className="min-w-0 flex-1 truncate text-ao-body text-ao-secondary">
                  {name.name}{name.tool && <span className="text-ao-muted"> · {name.tool}</span>}{!inList.has(id) && <span className="text-ao-muted">（不在名单）</span>}
                </span>
                <select
                  aria-label={`${name.name} 的职位`} data-testid={`org-member-${id}`} aria-describedby={notes || undefined} value={heldId ?? ''}
                  onChange={(e) => edit(assignPosition(draft, id, e.target.value || null))}
                  className={`${lost ? 'w-44' : 'w-32'} h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary`}
                >
                  {lost && <option value={heldId ?? ''}>{ORG_TEXT.positionLost}</option>}
                  <option value="">没有职位</option>
                  {draft.positions.map((p) => <option key={p.id} value={p.id}>{p.name.trim() || '未命名'}</option>)}
                </select>
                {lost && (
                  <p id={`org-member-lost-${id}`} data-testid={`org-member-lost-${id}`} className="w-full mt-0.5 flex items-start gap-1.5 text-ao-caption text-ao-primary">
                    <AlertTriangle className="mt-0.5 w-3 h-3 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />{ORG_TEXT.positionLostNote}
                  </p>
                )}
                {moved.has(id) && (
                  <p id={`org-member-pay-${id}`} data-testid={`org-member-pay-${id}`} className="w-full mt-0.5 flex items-center gap-1.5 text-ao-caption text-ao-primary">
                    <Info className="w-3 h-3 text-ao-muted shrink-0" aria-hidden="true" />保存后{moved.get(id)}
                  </p>
                )}
              </li>
            );
          })}
        </ul>
      </section>

      <OrgChart enforced={org.enforced} draft={draft} shapes={shapes} people={people} agents={agents} nameOf={nameOf} onChange={edit} />

      <section aria-label="全公司规则" className="pt-4 border-t border-ao-hairline">
        <h3 className="text-ao-body font-medium text-ao-primary">全公司规则</h3>
        {([['subtreeDispatch', RULE_NAME.subtreeDispatch, '按架构图里的连线往下算'], ['reviewerOutranks', RULE_NAME.reviewerOutranks, '不满足就停在“受阻，未合入”']] as const).map(([key, label, note]) => (
          <label key={key} className="flex items-start gap-2 py-1.5 cursor-pointer">
            <input
              type="checkbox" data-testid={`org-rule-${key}`} checked={draft.rules[key]} onChange={(e) => edit({ ...draft, rules: { ...draft.rules, [key]: e.target.checked } })}
              className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0"
            />
            <span className="min-w-0 flex-1 text-ao-body text-ao-primary">{label}<span className="block text-ao-caption text-ao-muted">{note}</span></span>
            {!org.enforced && <span className="shrink-0 px-1.5 rounded border border-ao-hairline text-ao-caption text-ao-muted">{ORG_TEXT.inactiveTag}</span>}
          </label>
        ))}
      </section>

      <section aria-label="架构体检" data-testid="org-diagnostics" className="pt-4 border-t border-ao-hairline">
        <h3 className="text-ao-body font-medium text-ao-primary">架构体检</h3>
        <p className="text-ao-caption text-ao-muted">{dirty ? '下面是上次保存时的结果，保存后会重新检查。' : '假如让限制生效，会不会有活没人能做。'}</p>
        {org.diagnostics.length === 0 ? (
          <p className="mt-2 flex items-center gap-1.5 text-ao-body text-ao-secondary">
            <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 dark:text-emerald-400 shrink-0" aria-hidden="true" />没有发现问题。
          </p>
        ) : (
          <ul className="mt-2 space-y-1.5">
            {org.diagnostics.map((d, i) => (
              <li key={`${d.code}-${i}`} data-severity={d.severity} className="flex items-start gap-1.5 text-ao-body text-ao-secondary">
                {d.severity === 'error'
                  ? <AlertTriangle className="mt-0.5 w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-label="严重" />
                  : <Info className="mt-0.5 w-3.5 h-3.5 text-ao-muted shrink-0" aria-label="提醒" />}
                {findingText(d, nameOf)}
              </li>
            ))}
          </ul>
        )}
      </section>

      <OrgTransfer
        enforced={org.enforced} dirty={dirty} nameOf={nameOf}
        onImporting={() => setDraft(null)}
        onImported={(changed, on) => { setAsking(false); setTemplate(null); setNotice({ tone: 'ok', text: importedText(changed, on) }); }}
      />

      <AlwaysTrue />
      <p className="text-ao-caption text-ao-muted"><span className="font-medium">{ORG_TEXT.cannotTitle}：</span>{words.cannotBody}</p>

      {(dirty || notice || asking || doubt) && (
        <div className="sticky -bottom-4 -mx-5 -mb-4 px-5 py-3 border-t border-ao-hairline bg-ao-surface flex flex-wrap items-center gap-2" data-testid="org-save-bar">
          <WriteDoubt kept={dirty} className="w-full" />
          {bad && !blocked && <FormFailure testId="org-save-error" headline={bad.text} hint={bad.hint} detail={bad.detail} className="w-full" />}
          <p id="org-save-why" role={bad && blocked ? 'alert' : 'status'} className={`min-w-0 flex-1 text-ao-body ${bad && blocked ? 'text-red-600 dark:text-red-400' : 'text-ao-secondary'}`}>
            {asking ? '已保存，但限制还没有生效。要现在让它生效吗？' : blocked ? `${bad?.text ?? ''}${blocked}` : notice && !bad ? `${notice.text}${notice.hint ?? ''}` : dirty && !unread ? '有改动还没有保存。' : ''}
          </p>
          {asking ? (
            <>
              <button type="button" onClick={() => { setAsking(false); setNotice(null); }} className={button}>先不用</button>
              <button type="button" data-testid="org-ask-enforce" onClick={() => openTurn('on')} className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer">看体检并生效…</button>
            </>
          ) : dirty && (
            <>
              <button type="button" data-testid="org-discard" disabled={busy} onClick={() => { setDraft(null); clear(); }} className={button}>放弃改动</button>
              <button type="button" data-testid="org-save" disabled={elsewhere || unread} aria-disabled={busy} aria-describedby={blocked ? 'org-save-why' : undefined} onClick={() => void onSave()} className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed">
                {writing === 'reading' ? '正在重新读取…' : busy ? '正在保存…' : '保存'}
              </button>
            </>
          )}
        </div>
      )}

      <EnforceDialog
        open={turning !== null} mode={turning ?? 'on'} diagnostics={findings ?? org.diagnostics} busy={busy} problem={turnProblem}
        unplaced={people.filter((id) => inList.has(id) && !org.members.some((m) => m.agentId === id && m.positionId)).map(nameOf)} nameOf={nameOf}
        onClose={() => setTurning(null)} onConfirm={(codes) => void onTurn(codes)}
      />
      <EnforceDialog
        open={confirming?.draft === draft} mode="save" diagnostics={confirming?.findings ?? []} busy={busy} problem={confirming?.problem ?? null} nameOf={nameOf}
        onClose={() => setConfirming(null)} onConfirm={(codes) => void onSave(codes)}
      />
    </div>
  );
};
