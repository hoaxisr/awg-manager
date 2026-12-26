// Модель бокового меню: разделы и пункты ядра плюс пункты компонентов из их манифестов
// (panel.md B19). Название пункта — и заголовок его страницы (PageHeader).
import type { ModuleRow } from '$lib/api/coreModules';
import { m, type Locale } from '$lib/i18n';
import { isNdwIcon, type NdwIconName } from '$lib/components/ui/NdwIcon.svelte';

export interface NavItem {
	id: string;
	label: () => string;
	href: string;
	/** Место в разделе; у пунктов компонентов — из манифеста. */
	order: number;
	/** Пункт компонента: подсвечен и на вложенных адресах. */
	nested?: boolean;
}

export interface NavSection {
	id: string;
	label: () => string;
	icon: NdwIconName;
	items: NavItem[];
}

/** id разделов — `ShellSection` манифеста (awgm-proto). */
export const NAV_SECTIONS: NavSection[] = [
	{
		id: 'status',
		label: m.nav_section_status,
		icon: 'stat',
		items: [{ id: 'overview', label: m.nav_item_overview, href: '/', order: 100 }],
	},
	{
		id: 'internet',
		label: m.nav_section_internet,
		icon: 'globe',
		items: [{ id: 'tunnels', label: m.nav_item_tunnels, href: '/tunnels', order: 100 }],
	},
	{ id: 'servers', label: m.nav_section_servers, icon: 'router', items: [] },
	{ id: 'home', label: m.nav_section_home, icon: 'lan', items: [] },
	{
		id: 'rules',
		label: m.nav_section_rules,
		icon: 'shield',
		items: [{ id: 'external-access', label: m.nav_item_external_access, href: '/external-access', order: 100 }],
	},
	{
		id: 'system',
		label: m.nav_section_manage,
		icon: 'settings',
		items: [{ id: 'updates', label: m.nav_item_updates, href: '/updates', order: 100 }],
	},
];

/**
 * Меню: `core` и пункты компонентов, кроме `outdated`, по `order`; при равенстве — сначала
 * пункт ядра, дальше по имени компонента. Новый раздел манифеста — после разделов ядра.
 * Пустые разделы не возвращаются.
 */
export function buildMenu(core: NavSection[], rows: ModuleRow[], locale: Locale): NavSection[] {
	const sections = core.map((s) => ({ ...s, items: [...s.items] }));
	const added = rows
		.filter((r) => r.state !== 'outdated')
		.sort((a, b) => (a.name < b.name ? -1 : 1))
		.flatMap((r) => r.menu)
		.sort((a, b) => a.order - b.order);
	for (const { section, id, href, label, order } of added) {
		const sectionId = typeof section === 'string' ? section : section.id;
		let target = sections.find((s) => s.id === sectionId);
		if (!target) {
			if (typeof section === 'string') continue;
			const icon = isNdwIcon(section.icon) ? section.icon : 'menu_burger';
			target = { id: section.id, label: () => section.label[locale], icon, items: [] };
			sections.push(target);
		}
		target.items.push({ id, href, order, label: () => label[locale], nested: true });
	}
	for (const s of sections) s.items.sort((a, b) => a.order - b.order);
	return sections.filter((s) => s.items.length > 0);
}

/** Пункт меню для текущего адреса; из совпавших — с самым длинным путём. */
export function activeNavItem(menu: NavSection[], url: URL): NavItem | null {
	let best: NavItem | null = null;
	let length = 0;
	for (const item of menu.flatMap((s) => s.items)) {
		const path = new URL(item.href, url).pathname;
		const hit = url.pathname === path || (item.nested && url.pathname.startsWith(`${path}/`));
		if (hit && path.length > length) [best, length] = [item, path.length];
	}
	return best;
}

/** Заголовок страницы — название её пункта меню; вне меню — пусто. */
export function navTitle(menu: NavSection[], url: URL): string {
	return activeNavItem(menu, url)?.label() ?? '';
}

// До задачи 19: подписи вкладок страниц 2.x, пунктов меню у них больше нет.
const LEGACY_TABS: Record<string, () => string> = {
	connections: m.nav_item_connections,
	pingcheck: m.nav_item_pingcheck,
	report: m.nav_item_report,
	logs: m.nav_item_logs,
	dns: m.nav_item_dns,
	system: m.nav_item_system,
	autolist: m.nav_item_autolist,
	firc: m.nav_item_firc,
	singbox: m.nav_item_singbox,
	clientvpn: m.nav_item_clientvpn,
	policy: m.nav_item_policy,
	geodata: m.nav_item_geodata,
	backup: m.nav_item_backup,
};

export function navLabel(id: string): string {
	return LEGACY_TABS[id]?.() ?? '';
}
