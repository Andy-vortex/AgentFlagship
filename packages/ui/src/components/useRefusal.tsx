import React, { useRef, useState } from 'react';
import { describeFailure, unansweredHeadline, type ActionId, type UiError } from '../api/errors.ts';
import { FormFailure } from './FormFailure';

/**
 * For buttons that change something at once, without a form: 删除, 导入 and the like. When the kernel does not do it, the
 * page says so beside the button that was pressed, and the focus stays on it. One at a time per `key`.
 */
export function useRefusal() {
  const [refused, setRefused] = useState<{ key: string; error: UiError } | null>(null);
  const underWay = useRef(new Set<string>());

  /** Whether it was done. `shownAs`: the key that `refusal` is asked with, when it is not `key`. */
  const attempt = async (key: string, action: ActionId, work: () => Promise<unknown>, shownAs = key): Promise<boolean> => {
    if (underWay.current.has(key)) return false;
    underWay.current.add(key);
    setRefused(null);
    try {
      await work();
      return true;
    } catch (err) {
      setRefused({ key: shownAs, error: describeFailure(action, err) });
      return false;
    } finally {
      underWay.current.delete(key);
    }
  };

  /** `kept`: what is still as it was, for a refusal that leaves it so. */
  const refusal = (key: string, kept: string, className?: string): React.ReactNode => {
    if (refused?.key !== key) return null;
    const { error } = refused;
    // Without an answer nobody knows whether it was done: neither 「失败」 nor 「还在」 would be true.
    const words = error.unsure
      ? { headline: unansweredHeadline(error), hint: '可能已经做完了。刷新页面看一眼，再决定要不要再来一次。' }
      : { headline: error.headline, hint: error.raw.startsWith('HTTP 404') ? error.hint : `${kept}${error.hint}` };
    return <FormFailure testId="refusal" {...words} detail={error} className={className} />;
  };

  return { attempt, refusal, isBusy: (key: string) => underWay.current.has(key), clear: () => setRefused(null) };
}
