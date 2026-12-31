import { m } from '$lib/i18n';
import type { ScanRoute } from './api';

/** Имя выбранного для поиска подключения; имя из ядра на экран не идёт. */
export function scanViaLabel(iface: string | undefined, routes: ScanRoute[]): string {
	if (!iface) return m.m_freevpn_via_main();
	const route = routes.find((r) => r.name === iface);
	// Без единого WAN список не прочитан: о пропаже судить нечем.
	if (!route) return routes.some((r) => r.kind === 'wan') ? m.m_freevpn_via_gone() : m.m_freevpn_via_unread();
	return route.up ? route.label : m.m_freevpn_via_down({ name: route.label });
}

/** Выбор подключения: основное и все прочие. Выбранное, которого в списке нет, остаётся видимым. */
export function viaOptions(routes: ScanRoute[], chosen: string): { value: string; label: string }[] {
	const names = new Set(['', ...routes.map((r) => r.name), chosen]);
	return [...names].map((name) => ({ value: name, label: scanViaLabel(name, routes) }));
}
