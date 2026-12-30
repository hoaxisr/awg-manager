// Значки группы: свой, иначе — узнанные по адресам её списков.
import { CATALOG, POPULAR, setOfUrl, type ReadySet } from '$lib/components/routing/sets/sets';
import { COMMON_ICON, isIcon } from '$lib/components/ui/entityIcons';
import { catalogUrl } from '$lib/components/ui/iconCatalog';
import type { Group } from './groupTypes';

/** Столько значков помещается в строке. */
const SHOWN = 3;

/** `…/geosite-youtube.srs` → `youtube`. */
export function nameOfUrl(url: string): string {
	const file = url.split(/[?#]/)[0].split('/').pop() ?? '';
	return file.replace(/\.[^.]*$/, '').replace(/^(geosite|geoip)-/i, '').toLowerCase();
}

const fileNames = (set: ReadySet) => [nameOfUrl(set.url), ...(set.also ?? [])];

/** Частый сервис по одному имени файла, чей бы ни был адрес: для значка и названия, не для данных. */
const alike = (name: string) => CATALOG.find((x) => POPULAR.includes(x.id) && fileNames(x).includes(name));

/** Готовый набор по адресу, а нет — похожий по имени файла. */
export const setLike = (url: string) => setOfUrl(url) ?? alike(nameOfUrl(url));

export const iconOfName = (name: string) => alike(name)?.icon ?? (isIcon(name) ? name : undefined);

/** Значок списка; `undefined` — такого не знаем. */
export const iconOfUrl = (url: string) => setOfUrl(url)?.icon ?? iconOfName(nameOfUrl(url));

export function iconsOf(group: Group): string[] {
	if (group.icon && (isIcon(group.icon) || catalogUrl(group.icon))) return [group.icon];
	const found = [...new Set((group.lists ?? []).flatMap((l) => iconOfUrl(l.url) ?? []))];
	if (found.length) return found.slice(0, SHOWN);
	const only = [group.interface].flat()[0];
	return [only === 'block' ? 'ban' : only === 'hosts' ? 'home' : COMMON_ICON];
}
