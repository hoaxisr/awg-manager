// Строки таблицы туннелей ядра: что в ячейках, порядок и поиск. Состояние — только из
// `tunnelStatus`; им же пользуется «Обзор».
import type { Tunnel } from '$lib/api/tunnels';
import type { AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
import { m } from '$lib/i18n';
import { backendLabel } from '$lib/utils/backendAvailability';
import { classifyAwgVersionFromAsc } from '$lib/utils/classifyAwgVersion';
import { formatBytes, formatRelativeTime } from '$lib/utils/format';
import { serverNow } from '$lib/utils/serverClock';
import { applyDirection, compareNullableNumber, compareString } from '$lib/utils/tunnelTableSort';
import { tunnelStatus } from '$lib/utils/tunnelState';
import { matchQuery } from '../tunnelPageSelectors';
import type { Trouble } from '../phobos/texts';
import type { RowTone, TunnelRowViewFull } from '../table/types';

export type RowBusy = 'toggle' | 'action';

export interface AwgRowView {
	busy: Record<string, RowBusy>;
	endpointVisible: Record<string, boolean>;
	/** Название компонента по его имени; нет строки — само имя. */
	moduleTitle(name: string): string;
	/** Компонент не ведёт туннель, хотя ядро пишет «Подключается». */
	trouble?(t: Tunnel): Trouble | null;
}

export interface AwgRowHandlers {
	setEnabled(t: Tunnel, on: boolean): void;
	toggleEndpoint(id: string): void;
}

const AWG_VERSION: Record<string, string> = {
	'awg3.1': 'AmneziaWG 3.1',
	awg3: 'AmneziaWG 3.0',
	'awg2.0': 'AmneziaWG 2.0',
	'awg1.5': 'AmneziaWG 1.5',
	'awg1.0': 'AmneziaWG 1.0',
	wg: 'WireGuard',
};

/** «AmneziaWG 2.0», «WireGuard» — по параметрам записи. */
export function awgKind(t: Tunnel): string {
	return AWG_VERSION[classifyAwgVersionFromAsc(t.interface.awg)] ?? 'AmneziaWG';
}

/** Пометки («не применено», исключение из политик) и причина ошибки — рядом с состоянием. */
export function stateDetail(t: Tunnel): string | undefined {
	// Пробел после точки неразрывный: при переносе она не повисает в конце строки.
	return [tunnelStatus(t).note?.(), t.reason].filter(Boolean).join(' ·\u00a0') || undefined;
}

/** Ядро отвечает на проверку только поднятому включённому туннелю, прочим откажет всегда. */
export function canCheck(t: Tunnel): boolean {
	return t.enabled && (t.state === 'running' || t.state === 'starting' || t.state === 'error');
}

export const rateText = (rx: number, tx: number): string => `↓ ${formatBytes(rx, 1)} ↑ ${formatBytes(tx, 1)}`;

/** Последняя связь по штампу рукопожатия (секунды Unix); не было — прочерк. */
export const handshakeText = (at: number | undefined): string =>
	at ? formatRelativeTime(new Date(at * 1000), serverNow()) : '—';

/** Приём и отдача с подъёма интерфейса; у неподнятого без счётчиков — нечего показывать. */
export function trafficText(t: Tunnel): string | undefined {
	if (!t.rx && !t.tx && t.state !== 'running') return undefined;
	return rateText(t.rx, t.tx);
}

export function splitEndpoint(endpoint: string): { host: string; port: string } {
	const match = endpoint.match(/^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/);
	return match ? { host: match[1] || match[2], port: match[3] } : { host: endpoint, port: '' };
}

export const TONE: Record<string, RowTone> = { success: 'success', warning: 'warning', error: 'danger' };

export function awgRows(list: Tunnel[], h: AwgRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => {
		const broken = view.trouble?.(t);
		const st = broken ?? tunnelStatus(t);
		const busy = view.busy[t.id];
		return {
			key: t.id,
			name: t.name,
			href: `/tunnels/${t.id}`,
			toggle: {
				checked: t.enabled,
				busy: busy === 'toggle',
				disabled: busy !== undefined,
				onchange: () => h.setEnabled(t, !t.enabled),
			},
			type: awgKind(t),
			typeSub: [backendLabel(t.backend), t.createdBy && m.tunnels_created_by({ name: view.moduleTitle(t.createdBy) })]
				.filter(Boolean)
				.join(' ·\u00a0'),
			// nativewg ядро маршрут по умолчанию запрещает — пометка там была бы постоянной.
			notDefaultRoute: t.backend === 'kernel' && !t.defaultRoute,
			server: t.peer.endpoint
				? { ...splitEndpoint(t.peer.endpoint), hidden: !view.endpointVisible[t.id], ontoggle: () => h.toggleEndpoint(t.id) }
				: undefined,
			state: {
				label: st.text(),
				tone: TONE[st.tone] ?? 'muted',
				sub: stateDetail(t),
				action: broken ? { label: m.m_phobos_link_broken(), href: `/tunnels/${t.id}?tab=obfuscation` } : undefined,
			},
			cells: { handshake: handshakeText(t.handshake) },
			traffic: trafficText(t),
		};
	});
}

export function sortFilterTunnels(list: Tunnel[], query: string, sortBy: AwgTunnelSortKey | null, asc: boolean): Tunnel[] {
	const filtered = list.filter((t) => matchQuery([t.name, t.peer.endpoint, t.link?.kernel, t.link?.ndms], query));
	if (!sortBy) return filtered;
	return [...filtered].sort((a, b) => {
		switch (sortBy) {
			case 'name':
				return applyDirection(compareString(a.name, b.name), asc);
			case 'status':
				return applyDirection(compareString(tunnelStatus(a).text(), tunnelStatus(b).text()), asc);
			case 'endpoint':
				return applyDirection(compareString(a.peer.endpoint, b.peer.endpoint), asc);
			case 'traffic':
				return applyDirection(compareNullableNumber(a.rx + a.tx, b.rx + b.tx, false), asc);
			case 'handshake':
				return applyDirection(compareNullableNumber(a.handshake, b.handshake), asc);
		}
	});
}
