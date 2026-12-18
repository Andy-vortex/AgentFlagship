// 动效令牌：与 index.css 中的 --ao-ease / --ao-dur-* 同值。只有一条缓动曲线，不回弹、不过冲。
export const AO_EASE: [number, number, number, number] = [0.2, 0, 0, 1];

export const MOTION_FAST = { duration: 0.12, ease: AO_EASE };
export const MOTION_BASE = { duration: 0.18, ease: AO_EASE };
export const MOTION_SLOW = { duration: 0.24, ease: AO_EASE };
