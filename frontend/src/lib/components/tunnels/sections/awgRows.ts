import { m } from '$lib/i18n';
import { formatBitRate, formatDuration, secondsSince } from '$lib/utils/format';
import { backendLabel } from '$lib/utils/backendAvailability';
import { linkCheckEnabled, pingView, systemTunnelState, tunnelPing, tunnelState, type Connectivity } from '$lib/utils/tunnelState';
import type { AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
import type { TunnelListItem, SystemTunnel, ExternalTunnel } from '$lib/types';
import { externalActive, externalStatusLabel, isManagedTunnelOn, managedRouteMeta } from '../tunnelPageSelectors';
import type { TunnelRowViewFull } from '../table/types';

export type EndpointScope = 'managed' | 'system' | 'external';

/** Обработчики страницы, нужные строкам и меню AWG. */
export interface AwgRowHandlers {
	openDetail(id: string): void;
	handleToggleOnOff(id: string): void | Promise<void>;
	toggleEndpointVisible(scope: EndpointScope, id: string): void;
	checkPing(id: string): void | Promise<void>;
	openAwgDiagnostics(id: string, name: string, kind?: 'awg' | 'system'): void;
	openConnectivitySettings(tunnel: TunnelListItem): void;
	handleLockClick(id: string): void;
	requestDelete(id: string): void;
}

/** Строки + сортировка и импорт раздела AWG. */
export interface AwgSectionHandlers extends AwgRowHandlers {
	handleAwgSortChange(key: AwgTunnelSortKey): void;
	handleDrop(event: DragEvent): void;
	handleDragOver(event: DragEvent): void;
	handleDragLeave(event: DragEvent): void;
	handleExportAll(): void | Promise<void>;
	handleAdoptClick(interfaceName: string): void;
}

export interface SystemRowHandlers {
	toggleEndpointVisible(scope: EndpointScope, id: string): void;
	/** Включена ли проверка связи этого туннеля и сама проверка. */
	checkEnabled(id: string): boolean;
	check(id: string): void | Promise<void>;
}

/** Обработчики раздела системных туннелей (меню строки и сортировка). */
export interface SystemSectionHandlers extends Pick<SystemRowHandlers, 'toggleEndpointVisible'> {
	openDetail(id: string): void;
	openAwgDiagnostics(id: string, name: string, kind?: 'awg' | 'system'): void;
	markAsServer(id: string): void | Promise<void>;
	handleAwgSortChange(key: AwgTunnelSortKey): void;
}

export interface ExternalRowHandlers {
	toggleEndpointVisible(scope: EndpointScope, id: string): void;
	handleAdoptClick(interfaceName: string): void;
	handleForeignUnmark(interfaceName: string): void | Promise<void>;
	handleExternalDelete(interfaceName: string): void;
}

export interface AwgRowView {
	endpointVisible(scope: EndpointScope, id: string): boolean;
	/** Результаты проверки связи по id (для AWG — стор страницы, для системных — раздел). */
	connectivity: Map<string, Connectivity>;
	pingChecking: Record<string, boolean>;
	toggleLoading: Record<string, boolean>;
	deleteLoading: Record<string, boolean>;
	latestRate(id: string): { rx: number; tx: number };
}

/** «AmneziaWG 2.0», «WireGuard» — по параметрам конфига. */
export function awgVersionLabel(version: string | undefined): string {
	return AWG_VERSION[version ?? ''] ?? 'AmneziaWG';
}

const AWG_VERSION: Record<string, string> = {
	'awg3.1': 'AmneziaWG 3.1',
	awg3: 'AmneziaWG 3.0',
	'awg2.0': 'AmneziaWG 2.0',
	'awg1.5': 'AmneziaWG 1.5',
	'awg1.0': 'AmneziaWG 1.0',
	wg: 'WireGuard',
};

function splitEndpoint(endpoint: string): { host: string; port: string } {
	const match = endpoint.match(/^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/);
	return match ? { host: match[1] || match[2], port: match[3] } : { host: endpoint, port: '' };
}

function server(
	endpoint: string | undefined,
	scope: EndpointScope,
	id: string,
	h: { toggleEndpointVisible: AwgRowHandlers['toggleEndpointVisible'] },
	view: AwgRowView,
): TunnelRowViewFull['server'] {
	if (!endpoint) return undefined;
	return { ...splitEndpoint(endpoint), hidden: !view.endpointVisible(scope, id), ontoggle: () => h.toggleEndpointVisible(scope, id) };
}

function awgState(t: TunnelListItem, conn: Connectivity | undefined): TunnelRowViewFull['state'] {
	const st = tunnelState(t, conn);
	const sub = st.kind === 'up' && t.startedAt ? formatDuration(secondsSince(t.startedAt)) : st.reason;
	return { label: st.label, tone: st.tone, sub };
}

function rateText(rate: { rx: number; tx: number }): string {
	return `↓ ${formatBitRate(rate.rx)} ↑ ${formatBitRate(rate.tx)}`;
}

export function awgRows(list: TunnelListItem[], h: AwgRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => {
		const loading = view.toggleLoading[t.id] ?? false;
		const conn = view.connectivity.get(t.id);
		const ping = tunnelPing(t, conn);
		return {
			key: t.id,
			name: t.name,
			href: `/tunnels/${t.id}`,
			locked: !!t.locked,
			toggle: {
				checked: isManagedTunnelOn(t),
				busy: loading,
				disabled: loading || t.hasAddressConflict === true || !!t.locked,
				title: t.locked ? m.tunnels_card_locked_title() : t.hasAddressConflict ? m.tunnels_card_conflict_title() : undefined,
				onchange: () => void h.handleToggleOnOff(t.id),
			},
			type: awgVersionLabel(t.awgVersion),
			typeSub: [backendLabel(t.backend), managedRouteMeta(t)].filter(Boolean).join(' · '),
			typeSubWide: true,
			notDefaultRoute: !t.defaultRoute,
			warpAutopilot: t.warpAutopilot,
			server: server(t.endpoint, 'managed', t.id, h, view),
			state: awgState(t, conn),
			ping: ping && { ...ping, checking: view.pingChecking[t.id] ?? false, onclick: () => void h.checkPing(t.id) },
			// Выключенный — как на «Обзоре», без последней скорости до выключения.
			traffic: isManagedTunnelOn(t) ? rateText(view.latestRate(t.id)) : undefined,
		};
	});
}

/** Какие пункты меню ⋮ есть у строки AWG — те же условия, что у кнопок прежней строки. */
export function awgMenuFlags(t: TunnelListItem, view: AwgRowView) {
	const connRow = (t.status === 'running' || t.status === 'broken') && !t.hasAddressConflict;
	return {
		check: connRow && linkCheckEnabled(t),
		checking: view.pingChecking[t.id] ?? false,
		checkSettings: connRow,
		locked: !!t.locked,
		deleting: view.deleteLoading[t.id] ?? false,
	};
}

export function systemRows(list: SystemTunnel[], h: SystemRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => {
		const conn = t.status === 'up' ? view.connectivity.get(t.id) : undefined;
		const st = systemTunnelState(t, conn);
		return {
			key: t.id,
			name: t.description || t.id,
			href: `/system-tunnels/${t.id}`,
			type: t.interfaceName,
			warpAutopilot: t.warpAutopilot,
			server: server(t.peer?.endpoint, 'system', t.id, h, view),
			state: { label: st.label, tone: st.tone, sub: st.reason },
			ping:
				t.status === 'up' && h.checkEnabled(t.id)
					? { ...pingView(conn), checking: view.pingChecking[t.id] ?? false, onclick: () => void h.check(t.id) }
					: undefined,
		};
	});
}

export function externalRows(list: ExternalTunnel[], h: ExternalRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => ({
		key: t.interfaceName,
		name: t.interfaceName,
		type: t.isAWG ? 'AWG' : m.tunnels_awg_iface_only(),
		typeSub: [t.foreign ? m.tunnels_external_foreign() : '', t.description ? `«${t.description}»` : ''].filter(Boolean).join(' · ') || undefined,
		server: server(t.endpoint, 'external', t.interfaceName, h, view),
		state: {
			label: externalStatusLabel(t),
			tone: t.conflictsWith ? 'warning' : externalActive(t) ? 'success' : 'muted',
			sub: t.conflictsWith ? m.tunnels_external_conflict({ name: t.conflictsWith }) : undefined,
		},
	}));
}
