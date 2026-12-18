// Модель бокового меню: шесть разделов по рубрикам веб-интерфейса роутера.
// Адреса пунктов — текущие страницы и вкладки панели (новых маршрутов шаг 1 не вводит).
import { m } from '$lib/i18n';
import type { NdwIconName } from '$lib/components/ui/NdwIcon.svelte';

export interface NavItem {
	id: string;
	label: () => string;
	href: string;
	// Пункт показывается, только пока доступны подписки (см. subscriptionsAvailable).
	when?: 'subscriptions';
}

export interface NavSection {
	id: string;
	label: () => string;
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
			{ id: 'subscriptions', label: m.nav_item_subscriptions, href: '/subscriptions', when: 'subscriptions' },
			{ id: 'warpscout', label: m.nav_item_warpscout, href: '/diagnostics?tab=warpscout' },
		],
	},
	{
		id: 'servers',
		label: m.nav_section_servers,
		icon: 'router',
		items: [
			{ id: 'srv-wireguard', label: m.nav_item_srv_wireguard, href: '/servers' },
			{ id: 'srv-vless', label: m.nav_item_srv_vless, href: '/servers' },
			{ id: 'srv-telegram', label: m.nav_item_srv_telegram, href: '/servers' },
			{ id: 'srv-external', label: m.nav_item_srv_external, href: '/diagnostics?tab=keendns' },
		],
	},
	{
		id: 'home',
		label: m.nav_section_home,
		icon: 'lan',
		items: [
			{ id: 'deviceproxy', label: m.nav_item_deviceproxy, href: '/routing?tab=fakeip&chip=inbounds' },
			{ id: 'clientvpn', label: m.nav_item_clientvpn, href: '/routing?tab=clientvpn' },
			{ id: 'policy', label: m.nav_item_policy, href: '/routing?tab=policy' },
			{ id: 'dns', label: m.nav_item_dns, href: '/diagnostics?tab=dns' },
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
		id: 'manage',
		label: m.nav_section_manage,
		icon: 'settings',
		items: [
			{ id: 'settings', label: m.nav_item_settings, href: '/settings' },
			{ id: 'updates', label: m.nav_item_updates, href: '/settings?tab=updates' },
			{ id: 'packages', label: m.nav_item_packages, href: '/diagnostics?tab=system' },
			{ id: 'system', label: m.nav_item_system, href: '/diagnostics?tab=system' },
			{ id: 'logs', label: m.nav_item_logs, href: '/diagnostics?tab=logs' },
			{ id: 'report', label: m.nav_item_report, href: '/diagnostics?tab=checks' },
			{ id: 'backup', label: m.nav_item_backup, href: '/settings?tab=system' },
		],
	},
];

// Вкладки по умолчанию: Tabs убирает такую вкладку из адреса, и голый путь значит её.
// Сверять с defaultTab страниц. ponytail: «любимая вкладка» маршрутизации (favoriteTab)
// сюда не попадает — при ней голый /routing подсветит FIRC.
const DEFAULT_TABS: Record<string, string> = { '/routing': 'firc', '/diagnostics': 'logs' };

/**
 * Пункт меню для текущего адреса: путь совпадает, и каждый параметр пункта есть в адресе
 * с тем же значением (лишние параметры адреса не мешают). Из совпавших — с наибольшим
 * числом параметров; при равенстве — первый по порядку меню.
 */
export function activeNavItemId(url: URL): string | null {
	const fallback = DEFAULT_TABS[url.pathname];
	if (fallback && !url.searchParams.has('tab')) {
		url = new URL(url);
		url.searchParams.set('tab', fallback);
	}
	let best: { id: string; params: number } | null = null;
	for (const item of NAV_SECTIONS.flatMap((s) => s.items)) {
		const target = new URL(item.href, url);
		if (target.pathname !== url.pathname) continue;
		const params = [...target.searchParams];
		if (!params.every(([k, v]) => url.searchParams.get(k) === v)) continue;
		if (!best || params.length > best.params) best = { id: item.id, params: params.length };
	}
	return best?.id ?? null;
}
