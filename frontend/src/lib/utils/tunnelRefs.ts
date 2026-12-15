import { m } from '$lib/i18n';

/**
 * Translates the machine-readable router reference paths returned by the
 * backend (`ErrTunnelReferenced.RouterOther`, formatted in
 * internal/singbox/router/config.go and internal/server/server_warpscout.go)
 * into human-readable text for TunnelReferencedModal. Unknown formats fall
 * back to the raw path so the user still sees something if the backend format
 * changes.
 */
export interface RouterReference {
	/** Human-readable description, or the raw location for unknown formats. */
	text: string;
	/** false when the location did not match a known format (render raw). */
	known: boolean;
	/** Слот-владелец ссылки: туда ведёт ссылка из модалки (#1036). */
	plane: 'tproxy' | 'fakeip' | 'direct';
	/** Прямая ссылка для не-sing-box зависимостей (каскад, DNS/Static/Client, KeenDNS). */
	href?: string;
}

const PATTERNS: Array<{ re: RegExp; label: (captured: string) => string }> = [
	{ re: /^outbounds\[\d+="(.*)"\]\.outbounds\[\d+\]$/, label: (n) => m.tunnel_refs_group_member({ name: n }) },
	{ re: /^outbounds\[\d+="(.*)"\]\.default$/, label: (n) => m.tunnel_refs_group_default({ name: n }) },
	{ re: /^dns\.servers\[\d+="(.*)"\]\.detour$/, label: (n) => m.tunnel_refs_dns_server({ name: n }) },
	{ re: /^route\.rule_set\[\d+="(.*)"\]\.download_detour$/, label: (n) => m.tunnel_refs_rule_set_download({ name: n }) },
	// Приходит только от fakeip-слота: router-слот отдаёт свои правила
	// отдельным списком индексов (RouterRules). Номер 0-based, как в таблице.
	{ re: /^route\.rules\[(\d+)\]$/, label: (n) => m.tunnel_refs_rule({ number: n }) }
];

const DIRECT_PREFIXES: Array<{ prefix: string; href: string; label: (name: string) => string }> = [
	{ prefix: 'cascade:', href: '/', label: (name) => m.tunnel_refs_cascade({ name }) },
	{ prefix: 'dns_route:', href: '/routing?tab=dns', label: (name) => m.tunnel_refs_dns_route({ name }) },
	{ prefix: 'static_route:', href: '/routing?tab=ip', label: (name) => m.tunnel_refs_static_route({ name }) },
	{ prefix: 'client_route:', href: '/routing?tab=clientvpn', label: (name) => m.tunnel_refs_client_route({ name }) },
	{ prefix: 'keendns_cloud:', href: '/diagnostics?tab=keendns', label: (name) => m.tunnel_refs_keendns_cloud({ name }) }
];

const FAKEIP_PREFIX = '[fakeip] ';

// Без префикса плоскости ссылка из router-слота неотличима от fakeip-ной, и
// пользователь ищет её не на той вкладке (#1036).
export function describeRouterReference(loc: string): RouterReference {
	for (const { prefix, href, label } of DIRECT_PREFIXES) {
		if (loc.startsWith(prefix)) {
			return { text: label(loc.slice(prefix.length)), known: true, plane: 'direct', href };
		}
	}
	const plane = loc.startsWith(FAKEIP_PREFIX) ? 'fakeip' : 'tproxy';
	const { text, known } = describeLocation(plane === 'fakeip' ? loc.slice(FAKEIP_PREFIX.length) : loc);
	if (!known) {
		return { text, known, plane };
	}
	return { text: `${plane === 'fakeip' ? 'FakeIP' : 'TProxy'} → ${text}`, known, plane };
}

function describeLocation(loc: string): { text: string; known: boolean } {
	if (loc === 'route.final') {
		return { text: m.tunnel_refs_final(), known: true };
	}
	for (const { re, label } of PATTERNS) {
		const hit = loc.match(re);
		if (hit) {
			return { text: label(hit[1]), known: true };
		}
	}
	return { text: loc, known: false };
}
