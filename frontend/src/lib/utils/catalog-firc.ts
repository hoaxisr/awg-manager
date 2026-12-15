import type { CatalogPreset } from '$lib/types';
import { QURE_ICONS } from '$lib/firc-ui/modules/groups/qure-icons';
import { isDnsApplicablePreset, resolvePresetDnsEntries } from './catalog-preset';

/** Тело POST /groups демона firc для группы из пресета каталога. */
export interface FircNewGroup {
	name: string;
	enable: true;
	interface: string;
	icon?: string;
	rules: { type: 'namespace' | 'subnet' | 'subnet6'; rule: string; enable: true }[];
	lists: { url: string }[];
}

function srsUrls(p: CatalogPreset): string[] {
	return (p.engines.singbox?.ruleSets ?? []).map((r) => r.url);
}

/** Пресет годится для firc: есть SRS-наборы или DNS-данные. */
export function isFircApplicablePreset(p: CatalogPreset, catalog: CatalogPreset[]): boolean {
	return srsUrls(p).length > 0 || isDnsApplicablePreset(p, catalog);
}

/**
 * Группа firc из пресета: SRS-наборы — списки группы; без них — DNS-данные
 * пресета (домены — namespace, как fqdn NDMS; подписка — список).
 */
export function presetToFircGroup(p: CatalogPreset, catalog: CatalogPreset[], iface: string): FircNewGroup {
	// Пресет-блокировка (action reject у sing-box) в firc — группа block: имена
	// отвечаются локально, через туннель ничего не идёт.
	const blocks = p.engines.singbox?.action === 'reject';
	const group: FircNewGroup = { name: p.name, enable: true, interface: blocks ? 'block' : iface, rules: [], lists: [] };
	const icon = QURE_ICONS.find((n) => n.toLowerCase() === p.iconSlug.toLowerCase());
	if (icon) group.icon = icon;

	const srs = srsUrls(p);
	if (srs.length > 0) {
		group.lists = srs.map((url) => ({ url }));
		return group;
	}
	const sub = p.engines.dns?.subscriptionUrl;
	if (sub) group.lists = [{ url: sub }];
	const { domainLines, cidrLines } = resolvePresetDnsEntries(p, catalog);
	group.rules = [
		...domainLines.map((rule) => ({ type: 'namespace' as const, rule, enable: true as const })),
		// geoip:… splitPresetDnsEntries кладёт к подсетям; у firc таких правил нет.
		...cidrLines.filter((rule) => !rule.startsWith('geoip:')).map((rule) => ({ type: rule.includes(':') ? ('subnet6' as const) : ('subnet' as const), rule, enable: true as const })),
	];
	return group;
}
