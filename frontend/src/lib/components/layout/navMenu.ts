import { resolveSettingsLink } from '$lib/utils/settingsLink';
import { m } from '$lib/i18n';
import type { NdwIconName } from '$lib/components/ui/NdwIcon.svelte';

export interface NavItem {
	id: string;
	label: (args?: Record<string, never>, options?: { locale: 'ru' | 'en' }) => string;
	href: string;
}

export interface NavSection {
	id: string;
	label: (args?: Record<string, never>, options?: { locale: 'ru' | 'en' }) => string;
	icon: NdwIconName;
	items: NavItem[];
}

export const NAV_SECTIONS: NavSection[] = [
	{
		id: 'status',
		label: m.nav_section_status,
		icon: 'stat',
		items: [
			{ id: 'overview', label: m.nav_item_overview, href: '/' },
			{ id: 'traffic', label: m.nav_item_traffic, href: '/traffic' },
			{ id: 'connections', label: m.nav_item_connections, href: '/diagnostics?tab=connections' },
			{ id: 'pingcheck', label: m.nav_item_pingcheck, href: '/diagnostics?tab=monitoring' },
		],
	},
	{
		id: 'internet',
		label: m.nav_section_internet,
		icon: 'globe',
		items: [
			{ id: 'tunnels', label: m.nav_item_tunnels, href: '/tunnels' },
			{ id: 'subscriptions', label: m.nav_item_subscriptions, href: '/subscriptions' },
			{ id: 'freevpn', label: m.nav_item_freevpn, href: '/free-vpn' },
		],
	},
	{
		id: 'rules',
		label: m.nav_section_rules,
		icon: 'shield',
		items: [
			{ id: 'firc', label: m.nav_item_firc, href: '/routing?tab=firc' },
			{ id: 'singbox', label: m.nav_item_singbox, href: '/routing?tab=singbox' },
			{ id: 'autolist', label: m.nav_item_autolist, href: '/routing?tab=autolist' },
			{ id: 'geodata', label: m.nav_item_geodata, href: '/routing?tab=geodata' },
		],
	},
	{
		id: 'home',
		label: m.nav_section_home,
		icon: 'lan',
		items: [
			{ id: 'clientvpn', label: m.nav_item_clientvpn, href: '/routing?tab=clientvpn' },
			{ id: 'deviceproxy', label: m.nav_item_deviceproxy, href: '/routing?tab=fakeip&chip=inbounds' },
			{ id: 'policy', label: m.nav_item_policy, href: '/routing?tab=policy' },
			{ id: 'dns', label: m.nav_item_dns, href: '/diagnostics?tab=dns' },
		],
	},
	{
		id: 'servers',
		label: m.nav_section_servers,
		icon: 'router',
		items: [
			{ id: 'srv-wireguard', label: m.nav_item_srv_wireguard, href: '/servers?type=wireguard' },
			{ id: 'srv-vless', label: m.nav_item_srv_vless, href: '/servers?type=vless' },
			{ id: 'srv-telegram', label: m.nav_item_srv_telegram, href: '/servers?type=telegram' },
			{ id: 'srv-external', label: m.nav_item_srv_external, href: '/diagnostics?tab=keendns' },
		],
	},
	{
		id: 'tools',
		label: m.nav_section_tools,
		icon: 'cli',
		items: [
			{ id: 'logs', label: m.nav_item_logs, href: '/diagnostics?tab=logs' },
			{ id: 'report', label: m.nav_item_report, href: '/diagnostics?tab=checks' },
			{ id: 'terminal', label: m.nav_item_terminal, href: '/terminal' },
			{ id: 'files', label: m.nav_item_files, href: '/diagnostics?tab=system&view=files' },
			{ id: 'services', label: m.nav_item_services, href: '/diagnostics?tab=system&view=services' },
			{ id: 'processes', label: m.nav_item_processes, href: '/diagnostics?tab=system&view=processes' },
			{ id: 'ports', label: m.nav_item_ports, href: '/diagnostics?tab=system&view=ports' },
			{ id: 'packages', label: m.nav_item_packages, href: '/diagnostics?tab=system&view=packages' },
		],
	},
	{
		id: 'manage',
		label: m.nav_section_manage,
		icon: 'settings',
		items: [
			{ id: 'settings', label: m.nav_item_settings, href: '/settings' },
			{ id: 'updates', label: m.nav_item_updates, href: '/settings?tab=updates' },
			{ id: 'components', label: m.nav_item_components, href: '/settings?tab=components' },
			{ id: 'access', label: m.nav_item_access, href: '/settings?tab=access' },
			{ id: 'backup', label: m.nav_item_backup, href: '/settings?tab=system#settings-backup' },
		],
	},
];

export const navItems = NAV_SECTIONS.flatMap((s) => s.items);
export const byId = new Map(navItems.map((i) => [i.id, i]));
export const serverTypes: Record<string, string> = {
	managed: 'wireguard',
	system: 'wireguard',
	xray: 'vless',
	tgwebproxy: 'telegram',
	dispatcher: 'dispatcher',
};

export function activeNavItemId(url: URL, current?: string): string | null {
	const { pathname, searchParams: p } = url;
	if (pathname === '/servers/managed-asc') return 'srv-wireguard';
	if (pathname === '/servers') {
		const requested = p.get('type');
		const type = requested && Object.values(serverTypes).includes(requested) ? requested : current;
		if (type === 'dispatcher') return 'srv-external';
		return type && byId.has('srv-' + type) ? 'srv-' + type : null;
	}
	if (pathname === '/settings') {
		const tab = resolveSettingsLink(url)?.tab ?? p.get('tab');
		if (tab === 'system' && url.hash === '#settings-backup') return 'backup';
		return ['updates', 'access', 'components'].includes(tab ?? '') ? tab : 'settings';
	}
	if (pathname === '/routing') {
		const tab = p.get('tab') || current || 'firc';
		if (tab === 'fakeip') return p.get('chip') === 'inbounds' ? 'deviceproxy' : 'singbox';
		return ['firc', 'singbox', 'geodata', 'clientvpn', 'policy', 'autolist'].includes(tab) ? tab : null;
	}
	if (pathname === '/diagnostics') {
		const tab = p.get('tab') || 'logs';
		if (tab === 'system') {
			const view = p.get('view') || 'files';
			return ['packages', 'files', 'services', 'processes', 'ports', 'terminal'].includes(view) ? view : null;
		}
		if (tab === 'about') return 'report';
		if (tab === 'logs') return 'logs';
	}
	return (
		navItems.find((item) => {
			const dest = new URL(item.href, url);
			return dest.pathname === pathname && [...dest.searchParams].every(([k, v]) => p.get(k) === v);
		})?.id ?? null
	);
}
const aliases: Record<string, string> = {
	freevpn: m.nav_alias_freevpn({}, { locale: 'ru' }) + ' ' + m.nav_alias_freevpn({}, { locale: 'en' }),
	tunnels: 'awg wg amnezia wireguard',
	subscriptions:
		m.nav_alias_subscriptions({}, { locale: 'ru' }) + ' ' + m.nav_alias_subscriptions({}, { locale: 'en' }),
	firc: 'firc awgm route',
	singbox: 'tproxy fakeip singbox',
	deviceproxy: m.nav_alias_deviceproxy({}, { locale: 'ru' }) + ' ' + m.nav_alias_deviceproxy({}, { locale: 'en' }),
	pingcheck: m.nav_alias_pingcheck({}, { locale: 'ru' }) + ' ' + m.nav_alias_pingcheck({}, { locale: 'en' }),
	backup: m.nav_alias_backup({}, { locale: 'ru' }) + ' ' + m.nav_alias_backup({}, { locale: 'en' }),
	terminal: m.nav_alias_terminal({}, { locale: 'ru' }) + ' ' + m.nav_alias_terminal({}, { locale: 'en' }),
	logs: m.nav_alias_logs({}, { locale: 'ru' }) + ' ' + m.nav_alias_logs({}, { locale: 'en' }),
	report: m.nav_alias_report({}, { locale: 'ru' }) + ' ' + m.nav_alias_report({}, { locale: 'en' }),
	updates: m.nav_alias_updates({}, { locale: 'ru' }) + ' ' + m.nav_alias_updates({}, { locale: 'en' }),
	'srv-telegram': m.nav_alias_srv_telegram({}, { locale: 'ru' }) + ' ' + m.nav_alias_srv_telegram({}, { locale: 'en' }),
	'srv-vless': 'xray',
	'srv-wireguard': 'wg awg',
	packages: m.nav_alias_packages({}, { locale: 'ru' }) + ' ' + m.nav_alias_packages({}, { locale: 'en' }),
	'srv-external': 'keendns',
};
const norm = (s: string) =>
	s
		.toLowerCase()
		.replace(/[-\s/]+/g, '')
		.normalize('NFD')
		.replaceAll('\u0308', '')
		.normalize('NFC');
export function filterSections(groups: NavSection[], query: string) {
	const q = norm(query);
	if (!q) return groups.filter((g) => g.items.length);
	const translations = (entry: NavSection | NavItem) => [
		entry.label({}, { locale: 'ru' }),
		entry.label({}, { locale: 'en' }),
	];
	return groups
		.map((g) => ({
			...g,
			items: g.items.filter((i) =>
				[...translations(g), ...translations(i), i.id, aliases[i.id] ?? ''].some((x) => norm(x).includes(q)),
			),
		}))
		.filter((g) => g.items.length);
}
