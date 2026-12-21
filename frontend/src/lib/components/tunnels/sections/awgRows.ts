import { m } from '$lib/i18n';
import { formatBitRate, formatDuration, secondsSince } from '$lib/utils/format';
import { awgManagedStatusDot } from '$lib/utils/statusDot';
import { awgConnectivityCheckEnabled, awgPingStatusNote, awgShowConnectivityRow } from '$lib/utils/awgPingStatus';
import type { AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
import type { TunnelListItem, SystemTunnel, ExternalTunnel } from '$lib/types';
import { externalActive, externalStatusLabel, isManagedTunnelOn, managedRouteMeta, systemStatusLabel } from '../tunnelPageSelectors';
import type { RowTone, TunnelRowViewFull } from '../table/types';

type Connectivity = { connected: boolean; latency: number | null };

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
	handleDragLeave(): void;
	handleFileSelect(event: Event): void;
	handleExportAll(): void | Promise<void>;
	handleAdoptClick(interfaceName: string): void;
}

export interface SystemRowHandlers {
	openDetail(id: string): void;
	toggleEndpointVisible(scope: EndpointScope, id: string): void;
	openAwgDiagnostics(id: string, name: string, kind?: 'awg' | 'system'): void;
	markAsServer(id: string): void | Promise<void>;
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

const AWG_VERSION: Record<string, string> = {
	'awg3.1': 'AmneziaWG 3.1',
	awg3: 'AmneziaWG 3.0',
	'awg2.0': 'AmneziaWG 2.0',
	'awg1.5': 'AmneziaWG 1.5',
	'awg1.0': 'AmneziaWG 1.0',
	wg: 'WireGuard',
};

const DOT_TONE: Record<string, RowTone> = {
	success: 'success',
	warning: 'warning',
	error: 'danger',
	broken: 'danger',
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

function latencyTitle(conn: Connectivity | undefined): string | undefined {
	return conn?.latency != null ? m.tunnels_state_latency({ ms: conn.latency }) : undefined;
}

function awgState(t: TunnelListItem, conn: Connectivity | undefined, checking: boolean): TunnelRowViewFull['state'] {
	const title = latencyTitle(conn);
	const dot = awgManagedStatusDot(t, conn);
	const tone = DOT_TONE[dot.variant] ?? 'muted';
	if (t.hasAddressConflict) return { label: dot.label, tone, title };
	const note = awgPingStatusNote(t, 'full');
	if (t.status === 'running' && note?.tone === 'recovering') return { label: note.text, tone: 'warning', title };
	if (t.status === 'running' && awgConnectivityCheckEnabled(t) && (checking || conn === undefined)) {
		return { label: m.ping_status_checking(), tone, title };
	}
	if (t.status === 'broken') return { label: t.statusDetails || dot.label, tone, title };
	if (t.status === 'running' && tone === 'success') {
		if (!t.lastHandshake) return { label: m.tunnels_status_no_handshake(), tone: 'warning', title };
		if (t.startedAt) return { label: m.tunnels_state_up_for({ duration: formatDuration(secondsSince(t.startedAt)) }), tone, title };
	}
	return { label: dot.label, tone, title };
}

function rateText(rate: { rx: number; tx: number }): string {
	return `↓ ${formatBitRate(rate.rx)} ↑ ${formatBitRate(rate.tx)}`;
}

export function awgRows(list: TunnelListItem[], h: AwgRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => {
		const loading = view.toggleLoading[t.id] ?? false;
		return {
			key: t.id,
			name: t.name,
			onopen: () => h.openDetail(t.id),
			locked: !!t.locked,
			toggle: {
				checked: isManagedTunnelOn(t),
				busy: loading,
				disabled: loading || t.hasAddressConflict === true || !!t.locked,
				title: t.locked ? m.tunnels_card_locked_title() : t.hasAddressConflict ? m.tunnels_card_conflict_title() : undefined,
				onchange: () => void h.handleToggleOnOff(t.id),
			},
			type: AWG_VERSION[t.awgVersion ?? ''] ?? 'AmneziaWG',
			typeSub:
				[t.backend === 'nativewg' ? 'NativeWG' : t.backend === 'kernel' ? m.tunnels_card_kernel_badge() : '', managedRouteMeta(t)]
					.filter(Boolean)
					.join(' · ') || undefined,
			notDefaultRoute: !t.defaultRoute,
			warpAutopilot: t.warpAutopilot,
			server: server(t.endpoint, 'managed', t.id, h, view),
			state: awgState(t, view.connectivity.get(t.id), view.pingChecking[t.id] ?? false),
			traffic: rateText(view.latestRate(t.id)),
		};
	});
}

/** Какие пункты меню ⋮ есть у строки AWG — те же условия, что у кнопок прежней строки. */
export function awgMenuFlags(t: TunnelListItem, view: AwgRowView) {
	const connRow = awgShowConnectivityRow(t.status) && !t.hasAddressConflict;
	return {
		check: connRow && awgConnectivityCheckEnabled(t),
		checking: view.pingChecking[t.id] ?? false,
		checkSettings: connRow,
		locked: !!t.locked,
		deleting: view.deleteLoading[t.id] ?? false,
	};
}

export function systemRows(list: SystemTunnel[], h: SystemRowHandlers, view: AwgRowView): TunnelRowViewFull[] {
	return list.map((t) => {
		const conn = t.status === 'up' ? view.connectivity.get(t.id) : undefined;
		let state: TunnelRowViewFull['state'];
		if (t.status !== 'up') state = { label: systemStatusLabel(t), tone: 'muted' };
		else if (conn && !conn.connected) state = { label: m.tunnels_card_status_no_link(), tone: 'danger' };
		else if (view.pingChecking[t.id]) state = { label: m.ping_status_checking(), tone: t.peer?.online ? 'success' : 'warning' };
		else state = { label: systemStatusLabel(t), tone: t.peer?.online ? 'success' : 'warning' };
		return {
			key: t.id,
			name: t.description || t.id,
			onopen: () => h.openDetail(t.id),
			type: t.interfaceName,
			warpAutopilot: t.warpAutopilot,
			server: server(t.peer?.endpoint, 'system', t.id, h, view),
			state: { ...state, title: latencyTitle(conn) },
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
			title: t.conflictsWith ? m.tunnels_external_conflict({ name: t.conflictsWith }) : undefined,
		},
	}));
}
