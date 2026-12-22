// The looks that belong to a time of the year (block SW-E): clothes, hats, things to hold and things for the desk
// that logic/appearance.ts adds to its registry. When each is on sale is the catalog's word (`availability`); what
// somebody bought is worn all year. Drawn in scene/seasonShapes.ts. Pure data.

export type SeasonHeadShape = 'tiger-hat' | 'antlers' | 'straw-hat';
export type SeasonFaceShape = 'glasses-star';
export type SeasonWearableShape = SeasonHeadShape | SeasonFaceShape;
export type SeasonHandShape = 'red-envelope' | 'candied-haws' | 'mooncake' | 'candy-cane' | 'popsicle' | 'watermelon' | 'dango' | 'pumpkin-bucket';
export type SeasonOrnamentShape = 'ingot' | 'jade-rabbit' | 'snowman' | 'goldfish-bowl' | 'ghost';

type Row<S> = readonly [key: string, label: string, shape: S, color: string, accent: string];

/** Colours of tops and bottoms only seasonal items have: a default look is never picked from these. */
export const SEASON_TOPS: ReadonlyArray<readonly [variant: string, label: string, hex: string]> = [
  ['new-year', '新春红上衣', '#c62f36'], ['pine', '松绿上衣', '#2f7d54'],
];
export const SEASON_BOTTOMS: ReadonlyArray<readonly [variant: string, label: string, hex: string]> = [
  ['coral', '珊瑚色短裤', '#e08a7c'],
];

export const SEASON_HEADWEAR: readonly Row<SeasonHeadShape>[] = [
  ['tiger-hat.gold', '虎头帽', 'tiger-hat', '#f4a63a', '#d5383a'],
  ['antlers.brown', '鹿角发箍', 'antlers', '#94613c', '#d8403f'],
  ['straw-hat.natural', '草帽', 'straw-hat', '#ecc97c', '#3f8fd1'],
];
export const SEASON_FACEWEAR: readonly Row<SeasonFaceShape>[] = [
  ['glasses.star', '星星墨镜', 'glasses-star', '#f5b928', '#3e5fae'],
];
export const SEASON_HANDHELD: readonly Row<SeasonHandShape>[] = [
  ['red-envelope.fortune', '红包', 'red-envelope', '#d8322f', '#f4c14b'],
  ['candied-haws.red', '糖葫芦', 'candied-haws', '#d42f2f', '#d9b27c'],
  ['mooncake.lotus', '莲蓉月饼', 'mooncake', '#d9964a', '#f6c65b'],
  ['candy-cane.red', '拐杖糖', 'candy-cane', '#fbf7f2', '#d8383c'],
  ['popsicle.orange', '橙子冰棍', 'popsicle', '#ff9d5c', '#fff0dc'],
  ['watermelon.red', '西瓜', 'watermelon', '#ee5253', '#3f9b58'],
  ['dango.tricolour', '三色团子', 'dango', '#f7a8bd', '#9ccb84'],
  ['pumpkin-bucket.orange', '南瓜糖桶', 'pumpkin-bucket', '#ef8a30', '#3c2a24'],
];
export const SEASON_ORNAMENTS: ReadonlyArray<readonly [key: string, label: string, shape: SeasonOrnamentShape, color: string]> = [
  ['ingot.gold', '金元宝', 'ingot', '#f0b93a'],
  ['jade-rabbit.white', '玉兔摆件', 'jade-rabbit', '#f8f5ef'],
  ['snowman.white', '小雪人', 'snowman', '#f7fafd'],
  ['goldfish-bowl.glass', '小金鱼缸', 'goldfish-bowl', '#a9dbe8'],
  ['ghost.white', '小幽灵', 'ghost', '#f6f3fb'],
];
