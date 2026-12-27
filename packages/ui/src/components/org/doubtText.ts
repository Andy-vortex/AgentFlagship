// What the page says of a save or an import that got no answer (OrgDoubt in org/store.ts). It says stored or not stored only of
// what was read afterwards; test/org-unanswered.test.ts.
import { describeFailure, type UiError } from '../../api/errors.ts';
import type { OrgDoubt } from '../../org/store.ts';
import { ORG_TEXT } from './orgText.ts';

const WORDS: Readonly<Record<OrgDoubt['kind'], Readonly<Record<Exclude<OrgDoubt['now'], 'stored'>, string>>>> = {
  save: {
    not: '没有保存：刚刚重新读过，存着的还是原来的。',
    moved: '你的这一版现在不在里面：刚刚重新读过，组织架构已经在别处被改过。',
    unknown: '不知道有没有存上：没有收到答复，重新读也没有读到。',
  },
  import: {
    not: '没有导入：刚刚重新读过，存着的还是原来的。',
    moved: '文件里的内容现在不在里面：刚刚重新读过，组织架构已经在别处被改过。',
    unknown: '不知道有没有导入：没有收到答复，也没能核对现在存着的是什么。',
  },
};

/** Said after the words of a save or an import that worked. */
export const REREAD = '刚才没有收到答复，重新读过，确实存上了。';
export const READ_AGAIN = '重新读取';

/** `kept`: whether the page still has unsaved changes. */
export function doubtText({ kind, now, error, again }: OrgDoubt & { now: Exclude<OrgDoubt['now'], 'stored'> }, kept: boolean): { headline: string; hint: string; detail: UiError } {
  const detail = describeFailure(kind === 'save' ? 'saveOrg' : 'importOrg', error);
  const why = `原因：${(detail.cause ?? '').replace(/。$/, '')}。`;
  const mine = kind === 'save' && kept ? '你的改动还在。' : '';
  const next = now === 'unknown' ? `${again ? '又读了一次，还是没有读到。' : ''}先点“${READ_AGAIN}”，看清楚了再决定；程序不会自己再发一次。`
    : kind === 'import' ? '要导入的话，请再核对一遍再导入。'
      : !kept ? '' : now === 'moved' ? '请在页面上方选一个办法。' : '可以再按一次保存。';
  return { headline: WORDS[kind][now], hint: `${why}${mine}${next}`, detail };
}

export const importedText = (changed: boolean, enforced: boolean): string => (!changed ? ORG_TEXT.importedNothing : enforced ? ORG_TEXT.importedStillOn : ORG_TEXT.imported);
