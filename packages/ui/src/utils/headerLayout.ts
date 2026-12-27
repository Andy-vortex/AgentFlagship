// How much of the conversation header fits, decided by the header's own width, not the window's.
// The header sits in the chat column, and the column shrinks when the workbench docks beside it
// (split view) or the process pane opens, while the window stays wide. Window breakpoints (lg:, md:)
// kept the labels on in a ~375px column, so the avatars ran under 「流程」 and 「过程」 was cut off.
//
// Widths below are what the parts need at the 12.5px body size (index.css, --ao-fs-body):
//   view tabs with labels    ≈ 253px  (4 × [8 + 14 icon + 4 + label] + 4; 「办公室」 is the widest)
//   view tabs, icons only    ≈ 124px  (4 × 30 + 4)
//   「过程」 with label        ≈ 71px   (icon 16 + 4 + label 25 + 16 padding + 10 for the busy dot)
//   「过程」, icon only        ≈ 42px
//   定时任务, icon only       ≈ 36px   (32 and the gap of 4 to 「过程」)
//   divider and the three gap-4 gaps ≈ 49px, header padding 48px (px-6)
//   avatars (4 × 20, overlapped) and their gap ≈ 74px
//   a readable title (about five characters at the 14px title size) ≈ 70px
// Labels: 253 + 71 + 36 + 49 + 48 + 74 + 70 ≈ 601, rounded up to 610 for font metrics.
// Icons with avatars: 124 + 42 + 36 + 49 + 48 + 74 + 70 ≈ 443, rounded up to 456.
// Below that the avatars go too (the subtitle already says how many members there are) and the
// spacing tightens, so the four tabs and 「过程」 still fit in full down to about 256px.

export const HEADER_LABELS_MIN_WIDTH = 610;
/** Extra width needed when >3 members add a +N badge beside the stacked avatars so the title never clips. */
export const HEADER_LABELS_MIN_WIDTH_CROWDED = 670;
export const HEADER_AVATARS_MIN_WIDTH = 456;
/** Maximum stacked avatars shown in the conversation header before folding the rest into `+N`. */
export const HEADER_MAX_AVATARS = 3;

export interface HeaderLayout {
  /** Text labels next to the view tab and 「过程」 icons. Without them each button keeps its aria-label and title. */
  labels: boolean;
  /** The member avatars in front of the title. */
  avatars: boolean;
  /** Tighter padding and gaps for the narrowest columns. */
  tight: boolean;
}

/** How many avatars to show in the conversation header and how many remain in the `+N` pill. */
export function headerAvatarSlice(memberCount: number): { shown: number; overflow: number } {
  const count = Math.max(0, Math.floor(memberCount));
  if (count <= HEADER_MAX_AVATARS) return { shown: count, overflow: 0 };
  return { shown: HEADER_MAX_AVATARS, overflow: count - HEADER_MAX_AVATARS };
}

/** `width` is the header's measured width in CSS pixels; null before the first measurement. */
export function headerLayout(width: number | null, memberCount = 0): HeaderLayout {
  if (width === null || !Number.isFinite(width)) return { labels: true, avatars: true, tight: false };
  const labelsMin = memberCount > HEADER_MAX_AVATARS ? HEADER_LABELS_MIN_WIDTH_CROWDED : HEADER_LABELS_MIN_WIDTH;
  if (width >= labelsMin) return { labels: true, avatars: true, tight: false };
  if (width >= HEADER_AVATARS_MIN_WIDTH) return { labels: false, avatars: true, tight: false };
  return { labels: false, avatars: false, tight: true };
}
