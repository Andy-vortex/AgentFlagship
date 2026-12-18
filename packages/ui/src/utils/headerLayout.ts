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
//   divider and the three gap-4 gaps ≈ 49px, header padding 48px (px-6)
//   avatars (4 × 20, overlapped) and their gap ≈ 74px
//   a readable title (about five characters at the 14px title size) ≈ 70px
// Labels: 253 + 71 + 49 + 48 + 74 + 70 ≈ 565, rounded up to 580 for font metrics.
// Icons with avatars: 124 + 42 + 49 + 48 + 74 + 70 ≈ 407, rounded up to 420.
// Below that the avatars go too (the subtitle already says how many members there are) and the
// spacing tightens, so the four tabs and 「过程」 still fit in full down to about 220px.

export const HEADER_LABELS_MIN_WIDTH = 580;
export const HEADER_AVATARS_MIN_WIDTH = 420;

export interface HeaderLayout {
  /** Text labels next to the view tab and 「过程」 icons. Without them each button keeps its aria-label and title. */
  labels: boolean;
  /** The member avatars in front of the title. */
  avatars: boolean;
  /** Tighter padding and gaps for the narrowest columns. */
  tight: boolean;
}

/** `width` is the header's measured width in CSS pixels; null before the first measurement. */
export function headerLayout(width: number | null): HeaderLayout {
  if (width === null || !Number.isFinite(width)) return { labels: true, avatars: true, tight: false };
  if (width >= HEADER_LABELS_MIN_WIDTH) return { labels: true, avatars: true, tight: false };
  if (width >= HEADER_AVATARS_MIN_WIDTH) return { labels: false, avatars: true, tight: false };
  return { labels: false, avatars: false, tight: true };
}
