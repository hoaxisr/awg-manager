// Состояние туннеля компонента — единственное место, где оно превращается в текст и цвет
// (как `tunnelState.ts` у туннелей ядра). Берут список, карточка и «Обзор».
import type { ModuleTunnel } from '$lib/api/moduleTunnels';
import type { StatusDotVariant } from '$lib/components/ui';
import { locale, m } from '$lib/i18n';
import { CHECK_CAUSE } from './checkCause';
import { formatDuration, formatMs } from './format';
import { serverNow } from './serverClock';
import { UPDATES_HREF } from './settingsLink';

export interface ModuleTunnelStatus {
	text: string;
	tone: StatusDotVariant;
	sub?: string;
	action?: { label: string; href: string };
}

/** `moduleName` — заголовок компонента на языке панели. */
export function moduleTunnelStatus(t: ModuleTunnel, moduleName: string): ModuleTunnelStatus {
	const note = typeof t.note === 'string' ? t.note : t.note?.[locale.current];
	switch (t.state) {
		case 'running':
			return { text: m.tunnel_state_up(), tone: 'success' };
		case 'connecting':
			return { text: m.tunnel_state_connecting(), tone: 'warning', sub: note };
		case 'reconnecting':
			return { text: m.tunnels_module_reconnecting(), tone: 'warning', sub: note };
		case 'error':
			return {
				text: m.tunnel_state_error(),
				tone: 'error',
				sub: note,
				action: t.href ? { label: m.tunnels_module_open(), href: t.href } : undefined,
			};
		case 'stopped':
			return { text: m.tunnel_state_off(), tone: 'muted' };
		case 'unknown':
			return t.moduleState === 'running'
				? { text: m.tunnels_module_no_data(), tone: 'muted', sub: m.tunnels_module_no_list() }
				: {
						text: m.tunnels_module_no_data(),
						tone: 'muted',
						sub: m.tunnels_module_down({ name: moduleName }),
						action: { label: m.nav_item_updates(), href: UPDATES_HREF },
					};
	}
}

const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** Ячейка «Проверка связи»; пусто — сказать нечего. */
export function moduleCheckCell({ check }: ModuleTunnel): { text: string; tone: 'success' | 'warning' | 'danger' } | undefined {
	const { state, last, failingSince, fails, settings } = check;
	if (state === 'ok') return last?.latencyMs === undefined ? undefined : { text: formatMs(last.latencyMs), tone: 'success' };
	if (state !== 'down' && state !== 'failing') return undefined;
	// «Связь есть, но не та» называется своими словами — теми же, что в журнале проверок.
	const other = last?.cause && last.cause !== 'no_link' ? capital(CHECK_CAUSE[last.cause]()) : undefined;
	if (state === 'failing') {
		return { text: `${other ?? capital(m.tunnel_check_silent())} · ${m.tunnels_module_check_count({ fails, total: settings.failThreshold })}`, tone: 'warning' };
	}
	const since = failingSince === undefined ? '' : ` · ${formatDuration(Math.max(0, serverNow() / 1000 - failingSince))}`;
	return { text: `${other ?? m.tunnel_state_no_link()}${since}`, tone: 'danger' };
}
