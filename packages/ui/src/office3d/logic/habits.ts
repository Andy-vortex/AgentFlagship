// The little habit of a member (block U8, design ext-world-complete.md 3.4): what they like to do while resting.
// It only weighs the choices of logic/routine.ts and puts one small thing on their desk; it never reaches a prompt,
// the planning or the choice of who does what. Kept as a short text in the world profile (`habit`, at most 20
// characters): one of the eight names, or the user's own words, which count as the habit they mention. Without a text,
// or with words that name none, the member's id decides, so everybody has one and it never changes by itself.
// Pure; test/office3d/routine.test.ts.
import { idleHash } from './idle.ts';

export type HabitId = 'coffee' | 'plants' | 'chatty' | 'tidy' | 'owl' | 'stretch' | 'music' | 'pets';

export interface Habit { id: HabitId; label: string; about: string; words: RegExp }

export const HABITS: readonly Habit[] = [
  { id: 'coffee', label: '咖啡控', about: '歇着时多半去接咖啡或泡茶，工位上总有一只杯子', words: /咖啡|茶|喝/ },
  { id: 'plants', label: '绿植控', about: '路过就给绿植浇点水，工位上养一小盆', words: /绿植|植物|花|草|浇/ },
  { id: 'chatty', label: '串门王', about: '更爱去同事工位旁站一会儿', words: /串门|聊|八卦|社交/ },
  { id: 'tidy', label: '整洁派', about: '常回工位收拾桌面', words: /整洁|整理|收拾|干净/ },
  { id: 'owl', label: '夜猫子', about: '天黑后工位的小灯一直亮着', words: /夜|熬|晚睡/ },
  { id: 'stretch', label: '伸展派', about: '坐满半小时就伸个懒腰，有健身角时常去', words: /伸展|懒腰|运动|健身|跑步|瑜伽/ },
  { id: 'music', label: '音乐迷', about: '有音乐角时常去听一会儿', words: /音乐|歌|唱|耳机/ },
  { id: 'pets', label: '宠物控', about: '有宠物角时常去蹲着看看', words: /宠物|猫|狗|小动物/ },
];

const BY_ID = new Map(HABITS.map(h => [h.id, h]));

export function habitInfo(id: HabitId): Habit {
  return BY_ID.get(id)!;
}

/** The habit a text names; null when it names none. */
export function habitInText(text: string | null | undefined): HabitId | null {
  const t = (text ?? '').trim();
  if (!t) return null;
  return (HABITS.find(h => h.label === t) ?? HABITS.find(h => h.words.test(t)))?.id ?? null;
}

/** The member's habit: what their text names, otherwise one fixed by the id. */
export function habitOf(memberId: string, text?: string | null): HabitId {
  return habitInText(text) ?? HABITS[idleHash(memberId, 'habit') % HABITS.length].id;
}
