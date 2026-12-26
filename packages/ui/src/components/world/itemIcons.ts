// The small picture beside an item in the shop: what kind of thing it is, by its id (block K6). Two items may share
// one; the name beside it says which. test/shop-tabs.test.ts checks that no item to hold, wear or put up falls through.
import {
  BriefcaseBusiness, ConciergeBell, Grid2x2, Presentation, Trees,
  Archive, ArrowUpDown, Armchair, Award, BedSingle, Bird, BookOpen, Box, Cat, ChefHat, Circle, Coffee, Crown, CupSoda, Dog, DoorOpen, Fan, Fish, Flower2, Gamepad2, Glasses, HardHat, Headphones, Heart,
  Laptop, LampDesk, LampFloor, Leaf, Library, Microwave, Monitor, Notebook, PackageOpen, PartyPopper, PawPrint, Rabbit, Radio, RectangleHorizontal, Refrigerator, Sandwich, Shirt, Signpost, Smile, Sofa,
  Speaker, Sprout, Star, Tablet, Table2, Trash2, Trophy, Tv, Wine, createLucideIcon, type LucideIcon,
  Dumbbell, Moon, Music, Printer,
  Candy, CandyCane, Cherry, Citrus, Coins, Cookie, Ghost, Gift, Lamp, Mail, Popsicle, Snowflake, Squircle, TreeDeciduous, TreePine, Umbrella, Waves,
} from 'lucide-react';
import type { WorldCatalogItem } from '@agent-office/shared/world';

/** Lucide has no trousers. */
export const Trousers: LucideIcon = createLucideIcon('trousers', [
  ['path', { d: 'M6.5 3h11L20 21h-5.5L12 10 9.5 21H4L6.5 3Z', key: 'legs' }], ['path', { d: 'M6 7h12', key: 'belt' }],
]);

/** First match wins: the more exact words stand first. */
const BY_ID: ReadonlyArray<readonly [RegExp, LucideIcon]> = [
  // Block SW-E: of a time of the year, and the cushions.
  [/^furniture\.pillow/, Squircle], [/^furniture\.(lantern-stand|pumpkins)/, Lamp], [/^furniture\.kumquat/, Citrus], [/^furniture\.moon-lamp/, Moon], [/^furniture\.christmas-tree/, TreePine],
  [/^furniture\.gifts/, Gift], [/^furniture\.beach-set/, Umbrella], [/^furniture\.pool/, Waves], [/^furniture\.cherry-tree/, TreeDeciduous],
  [/^apparel\.hand\.red-envelope/, Mail], [/^apparel\.hand\.(candied-haws|dango)/, Candy], [/^apparel\.hand\.mooncake/, Cookie], [/^apparel\.hand\.candy-cane/, CandyCane],
  [/^apparel\.hand\.popsicle/, Popsicle], [/^apparel\.hand\.watermelon/, Cherry], [/^apparel\.hand\.pumpkin-bucket/, Candy],
  [/^apparel\.desk\.ingot/, Coins], [/^apparel\.desk\.jade-rabbit/, Rabbit], [/^apparel\.desk\.snowman/, Snowflake], [/^apparel\.desk\.goldfish/, Fish], [/^apparel\.desk\.ghost/, Ghost],
  [/^furniture\..*(floor-lamp)/, LampFloor], [/^furniture\..*(table-lamp)/, LampDesk],
  [/^furniture\.(opening-plaque)/, Award], [/^furniture\.(golden-sign)/, Signpost], [/^furniture\.(statue)/, Star],
  [/^furniture\..*(plant-small|sprout)/, Sprout], [/^furniture\..*plant/, Leaf],
  [/^furniture\.(books)/, BookOpen], [/^furniture\.(bookcase-cabinet|tv-cabinet|drawer-table|bookcase-wide)/, Archive], [/^furniture\.bookcase/, Library],
  [/^furniture\..*rug/, Circle], [/^furniture\.doormat/, DoorOpen], [/^furniture\..*television/, Tv], [/^furniture\..*speaker/, Speaker], [/^furniture\.radio/, Radio],
  [/^furniture\..*sofa/, Sofa], [/^furniture\.(recliner)/, BedSingle], [/^furniture\..*(chair|stool|bench|ottoman)/, Armchair],
  [/^furniture\.(kitchen-bar|blender)/, Wine], [/^furniture\.coffee-machine/, Coffee], [/^furniture\..*table/, Table2],
  [/^furniture\..*fridge/, Refrigerator], [/^furniture\.microwave/, Microwave], [/^furniture\.toaster/, Sandwich], [/^furniture\.laptop/, Laptop],
  [/^furniture\.trashcan/, Trash2], [/^furniture\.teddy/, PawPrint], [/^furniture\.coat-rack/, Shirt], [/^furniture\.box-open/, PackageOpen], [/^furniture\.box/, Box],
  [/^apparel\.hand\.(mug|thermos)/, Coffee], [/^apparel\.hand\.bubble/, CupSoda], [/^apparel\.hand\.tablet/, Tablet], [/^apparel\.hand\.notebook/, Notebook],
  [/^apparel\.hand\.book/, BookOpen], [/^apparel\.hand\.fan/, Fan], [/^apparel\.hand\.balloon/, PartyPopper],
  [/^apparel\.desk\.trophy/, Trophy], [/^apparel\.desk\.duck/, Bird], [/^apparel\.desk\./, Sprout],
  [/^apparel\.head\.headphones/, Headphones], [/^apparel\.head\.crown/, Crown], [/^apparel\.head\.flower/, Flower2], [/^apparel\.head\.party/, PartyPopper],
  [/^apparel\.head\.cat/, Cat], [/^apparel\.head\.bunny/, Rabbit], [/^apparel\.head\.chef/, ChefHat], [/^apparel\.head\./, HardHat],
  [/^apparel\.face\.glasses-heart/, Heart], [/^apparel\.face\.(glasses|sunglasses|monocle)/, Glasses], [/^apparel\.face\.cat/, Cat], [/^apparel\.face\./, Smile],
  [/^apparel\.bottom\./, Trousers], [/^apparel\.top\./, Shirt],
  [/^gear\.chair\.gaming/, Gamepad2], [/^gear\.chair\./, Armchair], [/^gear\.monitor\.ultrawide/, RectangleHorizontal], [/^gear\.monitor\./, Monitor],
  [/^gear\.deskset\.standing/, ArrowUpDown], [/^gear\.deskset\.drawers/, Archive], [/^gear\.deskset\./, Table2],
  [/^pet\..*-cat/, Cat], [/^pet\.(shiba|corgi)/, Dog], [/^pet\.goldfish/, Fish], [/^pet\.parrot/, Bird],
  [/^facility\.print/, Printer], [/^facility\.pet/, PawPrint], [/^facility\.reading/, Library], [/^facility\.tea/, Coffee], [/^facility\.nap/, Moon],
  [/^facility\.music/, Music], [/^facility\.game/, Gamepad2], [/^facility\.gym/, Dumbbell], [/^facility\.rooftop/, Flower2], [/^facility\.front/, ConciergeBell],
  [/^room\.open-plan/, Grid2x2], [/^room\.lounge/, Sofa], [/^room\.meeting-room/, Presentation], [/^room\.rooftop/, Trees], [/^room\.lobby/, ConciergeBell], [/^room\.executive/, BriefcaseBusiness],
];

/** null: nothing here knows this item (a catalog newer than the interface); the shop shows its general picture. */
export function itemIcon(item: Pick<WorldCatalogItem, 'id'>): LucideIcon | null {
  return BY_ID.find(([pattern]) => pattern.test(item.id))?.[1] ?? null;
}
