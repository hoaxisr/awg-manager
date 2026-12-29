// Значки группы: свой, иначе — узнанные по адресам её списков.
import { COMMON_ICON, isIcon } from '$lib/components/ui/entityIcons';
import type { Group } from './groupTypes';

/** Столько значков помещается в строке. */
const SHOWN = 3;

/** `…/geosite-youtube.srs` → `youtube`. */
export function nameOfUrl(url: string): string {
	const file = url.split(/[?#]/)[0].split('/').pop() ?? '';
	return file.replace(/\.[^.]*$/, '').replace(/^(geosite|geoip)-/i, '').toLowerCase();
}

export function iconsOf(group: Group): string[] {
	if (group.icon && isIcon(group.icon.toLowerCase())) return [group.icon.toLowerCase()];
	const found = [...new Set((group.lists ?? []).map((l) => nameOfUrl(l.url)).filter(isIcon))];
	if (found.length) return found.slice(0, SHOWN);
	const only = [group.interface].flat()[0];
	return [only === 'block' ? 'ban' : only === 'hosts' ? 'home' : COMMON_ICON];
}
