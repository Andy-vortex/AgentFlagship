// What the page says of a save or an import that got no answer (OrgDoubt in org/store.ts). It says stored or not stored only of
// what was read afterwards; test/org-unanswered.test.ts.
import { describeFailure, type UiError } from '../../api/errors.ts';
import type { OrgDoubt } from '../../org/store.ts';
import { ORG_TEXT } from './orgText.ts';

type Said = Exclude<OrgDoubt['now'], 'stored' | 'moved'> | 'all' | 'some' | 'none' | 'untold';
const MOVED = '刚刚重新读过，组织架构已经在别处被改过。';
const WORDS: Readonly<Record<OrgDoubt['kind'], Readonly<Record<Said, string>>>> = {
  save: {
    not: '没有保存：刚刚重新读过，存着的还是原来的。',
    all: '你这次的改动在里面，别的地方又被别处改了：刚刚重新读过。',
    some: `你这次的改动只有一部分在里面：${MOVED}`,
    none: `你的这一版现在不在里面：${MOVED}`,
    untold: `现在存着的和你的这一版不一样：${MOVED}`,
    unknown: '不知道有没有存上：没有收到答复，重新读也没有读到。',
  },
  import: {
    not: '没有导入：刚刚重新读过，存着的还是原来的。',
    all: '文件要改的都在里面，别的地方又被别处改了：刚刚重新读过。',
    some: `文件要改的只有一部分在里面：${MOVED}`,
    none: `文件里的内容现在不在里面：${MOVED}`,
    untold: `现在存着的和文件里的不一样：${MOVED}`,
    unknown: '不知道有没有导入：没有收到答复，也没能核对现在存着的是什么。',
  },
};

/** Said after the words of a save or an import that worked. */
export const REREAD = '刚才没有收到答复，重新读过，确实存上了。';
export const READ_AGAIN = '重新读取';

/** `kept`: whether the page still has unsaved changes. */
export function doubtText({ kind, now, part, error, again }: OrgDoubt & { now: Exclude<OrgDoubt['now'], 'stored'> }, kept: boolean): { headline: string; hint: string; detail: UiError } {
  const detail = describeFailure(kind === 'save' ? 'saveOrg' : 'importOrg', error);
  const why = `原因：${(detail.cause ?? '').replace(/。$/, '')}。`;
  const isIn = now === 'moved' && part === 'all';
  const mine = kind === 'save' && kept && !isIn ? '你的改动还在。' : '';
  const next = now === 'unknown' ? `${again ? '又读了一次，还是没有读到。' : ''}先点“${READ_AGAIN}”，看清楚了再决定；程序不会自己再发一次。`
    : kind === 'import' ? (isIn ? '不用再导入一次；要让别处的改动也变回文件里的样子，才需要重新选一次文件。' : '要导入的话，请再核对一遍再导入。')
      : !kept ? '' : isIn ? '在页面上方选「看最新的，放弃我的改动」就行，这次存上的不会丢。' : now === 'moved' ? '请在页面上方选一个办法。' : '可以再按一次保存。';
  return { headline: WORDS[kind][now === 'moved' ? part ?? 'untold' : now], hint: `${why}${mine}${next}`, detail };
}

export const importedText = (changed: boolean, enforced: boolean): string => (!changed ? ORG_TEXT.importedNothing : enforced ? ORG_TEXT.importedStillOn : ORG_TEXT.imported);
