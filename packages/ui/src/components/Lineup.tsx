import React from 'react';
import type { LineupEntry, ModelTier } from '@agent-office/shared';
import { useMemberNames } from '../world/hooks';
import { memberNameText } from '../world/model.ts';

const TIERS: Record<ModelTier, string> = { free: '免费档', cheap: '便宜档', standard: '标准档', flagship: '旗舰档' };

/**
 * 「gpt-5-mini（便宜档）」; a tool that uses its own default does not say which model that is. Where the thinking level
 * chose the model, the one the user set for the member is named too.
 */
export const modelText = (e: LineupEntry): string => {
  if (e.ownDefault) return '它自己的默认模型（用哪个由这个工具决定）';
  const instead = e.insteadOf ? `，按这次的思考档，不用 ${e.insteadOf}` : '';
  return `${e.modelId}（${e.tier ? TIERS[e.tier] : '不知道是哪一档'}${instead}）`;
};

/** One place of a list, in words. `name`: the member as the rest of the screen calls it. */
export const entryText = (e: LineupEntry, name: string): string =>
  `${name} · ${modelText(e)}${e.onlyAlone ? '，只在没有别的成员时' : ''}${e.waits ? '。现在不能用，任务会等它' : ''}`;

export const NO_BACKUP = '没有后备：在忙就等它，不可用时会停下来问你。';
export const NOBODY = '现在没有能做这个任务的成员和模型。';

/** Lists are the same when the same members would come with the same models in the same order. */
const placeOf = (e: LineupEntry) => [e.agentId, e.targetKind, e.providerId, e.modelId, e.insteadOf, e.tier, !!e.ownDefault, !!e.onlyAlone, !!e.waits];
export const sameLineup = (a: LineupEntry[] = [], b: LineupEntry[] = []): boolean =>
  JSON.stringify(a.map(placeOf)) === JSON.stringify(b.map(placeOf));

/** A member's name on the screen; one the screen does not know keeps the name the kernel gave. */
export function useEntryText(): (e: LineupEntry) => string {
  const nameOf = useMemberNames();
  return (e) => {
    const name = nameOf(e.agentId);
    return entryText(e, name.tool ? memberNameText(name) : e.agentName || e.agentId);
  };
}

/**
 * Who does a task with which model, and who takes over: exactly what a yes allows (lineup.rs). The kernel starts nobody
 * else; when nobody of it can work, it asks again.
 */
export const Lineup: React.FC<{ entries: LineupEntry[]; className?: string }> = ({ entries, className = '' }) => {
  const text = useEntryText();
  const [first, ...rest] = entries;
  return (
    <div data-testid="lineup" className={`text-ao-body text-ao-secondary [overflow-wrap:anywhere] ${className}`}>
      {first ? <p>执行：{text(first)}</p> : <p>{NOBODY}</p>}
      {rest.length ? (
        <details>
          <summary className="w-fit cursor-pointer text-ao-primary">后备 {rest.length} 个，前一个在忙或不可用时依次接手；都不可用时会停下来问你</summary>
          <ol className="list-decimal pl-5">{rest.map((e, i) => <li key={i}>{text(e)}</li>)}</ol>
        </details>
      ) : first && <p>{NO_BACKUP}</p>}
    </div>
  );
};
