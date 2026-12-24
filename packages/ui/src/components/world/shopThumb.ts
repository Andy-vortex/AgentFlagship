// The picture of one very item in the shop. SW-E draws them (components/world/ItemThumb.tsx: the item as the room shows
// it); until both blocks meet, every item shows `fallback`, the icon of its kind. Joining them changes the one line
// below to: export { ItemThumb as ShopThumb } from './ItemThumb';
export const ShopThumb = (props: { item: import('@agent-office/shared/world').WorldCatalogItem; className?: string; fallback: import('react').ReactNode }) => props.fallback as import('react').ReactElement;
