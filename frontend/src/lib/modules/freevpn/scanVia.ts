import { m } from '$lib/i18n';
import type { ScanRoute } from './api';

/** Имя выбранного для поиска подключения; имя из ядра на экран не идёт. */
export function scanViaLabel(iface: string | undefined, routes: ScanRoute[]): string {
	if (!iface) return m.m_freevpn_via_main();
	const route = routes.find((r) => r.name === iface);
	if (!route) return m.m_freevpn_via_gone();
	return route.up ? route.label : m.m_freevpn_via_down({ name: route.label });
}
