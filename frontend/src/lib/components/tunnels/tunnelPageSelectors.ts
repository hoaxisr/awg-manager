// Чистые селекторы списков страницы туннелей (класс 2 декомпозиции
// +page.svelte): фильтрация по поисковому запросу + сортировка табличных
// представлений. Никакой реактивности — страница
// оборачивает вызовы в $derived, передавая значения сторов параметрами.
import { m } from '$lib/i18n';
import type {
	TunnelListItem,
	SystemTunnel,
	ExternalTunnel,
	SingboxTunnel,
	SingboxTraffic,
} from '$lib/types';
import type { AwgTunnelSortKey, SingboxTunnelSortKey } from '$lib/stores/tunnelTableSort';
import {
	applyDirection,
	compareBool,
	compareDelayLike,
	compareNullableNumber,
	compareString,
} from '$lib/utils/tunnelTableSort';
import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';

type TrafficMap = Map<string, SingboxTraffic>;
type DelayHistoryMap = Map<string, number[]>;

// Последний положительный замер задержки; пустая история и нулевые/отрицательные
// значения (проба не удалась) считаются отсутствием данных.
export function latestPositiveDelay(history: number[]): number | null {
	const latest = history.length > 0 ? history[history.length - 1] : null;
	return latest && latest > 0 ? latest : null;
}

// --- статусные хелперы карточек/таблиц ---

export function tunnelStatusBucket(status: string): 'running' | 'broken' | 'starting' | 'stopped' | 'disabled' | 'other' {
	switch (status) {
		case 'running':
			return 'running';
		case 'broken':
			return 'broken';
		case 'starting':
		case 'needs_stop':
		case 'stopping':
			return 'starting';
		case 'needs_start':
		case 'stopped':
		case 'not_created':
			return 'stopped';
		case 'disabled':
			return 'disabled';
		default:
			return 'other';
	}
}

// Туннель включён, а запись NDMS опущена: так её оставляет откат
// неудавшегося старта по существующей записи (подмена устройства только под
// down-записью). «Выключен» здесь неправда — тумблер пользователя включён,
// старт повторят бут, подъём WAN или кнопка; подпись —
// m.tunnels_state_failed_start().
export function isEnabledButDown(status: string, enabled: boolean | undefined): boolean {
	return status === 'disabled' && enabled === true;
}

export function isManagedTunnelOn(tunnel: TunnelListItem): boolean {
	return ['running', 'starting', 'broken'].includes(tunnel.status);
}

export function managedRouteMeta(tunnel: TunnelListItem): string {
	const iface = tunnel.resolvedIspInterface || tunnel.ispInterface || '';
	const label = tunnel.resolvedIspInterfaceLabel || tunnel.ispInterfaceLabel || '';
	if (label && iface) return label === iface ? label : `${label} (${iface})`;
	if (label) return label;
	if (iface) return iface;
	return m.tunnels_route_not_set();
}

export function systemStatusLabel(tunnel: SystemTunnel): string {
	if (tunnel.status !== 'up') return m.tunnels_status_off();
	return tunnel.peer?.online ? m.tunnels_status_active() : m.tunnels_status_no_handshake();
}

// AWG живой по рукопожатию; у TUN (usque, tunvless) рукопожатия нет —
// он живой, пока устройство в ядре поднято.
export function externalActive(tunnel: ExternalTunnel): boolean {
	return tunnel.isAWG ? !!tunnel.lastHandshake : tunnel.up === true;
}

export function externalStatusLabel(tunnel: ExternalTunnel): string {
	if (!externalActive(tunnel)) return m.tunnels_status_inactive();
	return tunnel.isAWG ? m.tunnels_external_connected() : m.tunnels_status_active();
}

export function matchQuery(values: Array<string | null | undefined>, query: string): boolean {
	const q = query.trim().toLowerCase();
	if (!q) return true;
	return values.some((value) => String(value ?? '').toLowerCase().includes(q));
}

export function awgStatusRank(tunnel: TunnelListItem): number {
	switch (tunnelStatusBucket(tunnel.status)) {
		case 'running':
			return 0;
		case 'starting':
			return 1;
		case 'broken':
			return 2;
		case 'stopped':
			return 3;
		case 'disabled':
			return 4;
		default:
			return 5;
	}
}

// --- сортировка/фильтрация списков вкладки AWG ---

export function sortFilterAwgList(
	list: TunnelListItem[],
	rawQuery: string,
	sortBy: AwgTunnelSortKey | null,
	asc: boolean,
): TunnelListItem[] {
	const query = rawQuery.trim().toLowerCase();
	const filtered = list.filter((tunnel) =>
		matchQuery(
			[
				tunnel.name,
				tunnel.interfaceName,
				tunnel.id,
				tunnel.ndmsName,
				tunnel.address,
				tunnel.endpoint,
				tunnel.backend,
				tunnel.awgVersion,
			],
			query,
		),
	);
	if (!sortBy) return filtered;
	return [...filtered].sort((a, b) => {
		switch (sortBy) {
			case 'name':
				return applyDirection(compareString(a.name, b.name), asc);
			case 'status':
				return applyDirection(compareNullableNumber(awgStatusRank(a), awgStatusRank(b), false), asc);
			case 'endpoint':
				return applyDirection(compareString(a.endpoint, b.endpoint), asc);
			case 'traffic':
				return applyDirection(
					compareNullableNumber((a.rxBytes ?? 0) + (a.txBytes ?? 0), (b.rxBytes ?? 0) + (b.txBytes ?? 0), false),
					asc,
				);
			case 'handshake':
				return applyDirection(
					compareNullableNumber(
						a.lastHandshake ? new Date(a.lastHandshake).getTime() : null,
						b.lastHandshake ? new Date(b.lastHandshake).getTime() : null,
					),
					asc,
				);
		}
	});
}

export function sortFilterSystemList(
	list: SystemTunnel[],
	rawQuery: string,
	sortBy: AwgTunnelSortKey | null,
	asc: boolean,
): SystemTunnel[] {
	const query = rawQuery.trim().toLowerCase();
	const filtered = list.filter((tunnel) =>
		matchQuery(
			[
				tunnel.description,
				tunnel.interfaceName,
				tunnel.id,
				tunnel.address,
				tunnel.peer?.endpoint,
				tunnel.peer?.via,
			],
			query,
		),
	);
	if (!sortBy) return filtered;
	return [...filtered].sort((a, b) => {
		switch (sortBy) {
			case 'name':
				return applyDirection(compareString(a.description || a.id, b.description || b.id), asc);
			case 'status':
				return applyDirection(compareBool(a.status === 'up', b.status === 'up'), asc);
			case 'endpoint':
				return applyDirection(compareString(a.peer?.endpoint, b.peer?.endpoint), asc);
			case 'traffic':
				return applyDirection(
					compareNullableNumber(
						(a.peer?.rxBytes ?? 0) + (a.peer?.txBytes ?? 0),
						(b.peer?.rxBytes ?? 0) + (b.peer?.txBytes ?? 0),
						false,
					),
					asc,
				);
			case 'handshake':
				return applyDirection(
					compareNullableNumber(
						a.peer?.lastHandshake ? new Date(a.peer.lastHandshake).getTime() : null,
						b.peer?.lastHandshake ? new Date(b.peer.lastHandshake).getTime() : null,
					),
					asc,
				);
		}
	});
}

export function sortFilterExternalList(
	list: ExternalTunnel[],
	rawQuery: string,
	sortBy: AwgTunnelSortKey | null,
	asc: boolean,
): ExternalTunnel[] {
	const query = rawQuery.trim().toLowerCase();
	const filtered = list.filter((tunnel) =>
		matchQuery([tunnel.interfaceName, tunnel.endpoint, tunnel.publicKey, tunnel.isAWG ? 'awg' : 'wg'], query),
	);
	if (!sortBy) return filtered;
	return [...filtered].sort((a, b) => {
		switch (sortBy) {
			case 'name':
				return applyDirection(compareString(a.interfaceName, b.interfaceName), asc);
			case 'status':
				return applyDirection(compareBool(!!a.lastHandshake, !!b.lastHandshake), asc);
			case 'endpoint':
				return applyDirection(compareString(a.endpoint, b.endpoint), asc);
			case 'traffic':
				return applyDirection(compareNullableNumber(a.rxBytes + a.txBytes, b.rxBytes + b.txBytes, false), asc);
			case 'handshake':
				return applyDirection(
					compareNullableNumber(
						a.lastHandshake ? new Date(a.lastHandshake).getTime() : null,
						b.lastHandshake ? new Date(b.lastHandshake).getTime() : null,
					),
					asc,
				);
		}
	});
}

// --- сортировка/фильтрация sing-box туннелей ---

export function buildSingboxDelayMap(
	list: SingboxTunnel[],
	delayHistory: DelayHistoryMap,
): Map<string, number | null> {
	const map = new Map<string, number | null>();
	for (const tunnel of list) {
		map.set(tunnel.tag, latestPositiveDelay(delayHistory.get(tunnel.tag) ?? []));
	}
	return map;
}

export function sortFilterSingboxTunnels(
	list: SingboxTunnel[],
	rawQuery: string,
	sortBy: SingboxTunnelSortKey | null,
	asc: boolean,
	getDelayValues: () => Map<string, number | null>,
	getTraffic: () => TrafficMap,
): SingboxTunnel[] {
	const query = rawQuery.trim().toLowerCase();
	const filtered = list.filter((tunnel) =>
		matchQuery(
			[
				tunnel.tag,
				tunnel.protocol,
				tunnel.server,
				tunnel.proxyInterface,
				tunnel.kernelInterface,
				tunnel.transport,
				tunnel.security,
			],
			query,
		),
	);
	if (!sortBy) return filtered;
	// Карты читаются лениво — только когда активная сортировка их требует,
	// иначе каждый poll трафика/задержек инвалидировал бы отсортированный
	// список даже без сортировки по этим колонкам.
	const delayValues = sortBy === 'delay' || sortBy === 'ping' ? getDelayValues() : null;
	const traffic = sortBy === 'traffic' ? getTraffic() : null;
	return [...filtered].sort((a, b) => {
		switch (sortBy) {
			case 'delay':
			case 'ping':
				return compareDelayLike(delayValues!.get(a.tag), delayValues!.get(b.tag), asc);
			case 'name':
				return applyDirection(compareString(a.tag, b.tag), asc);
			case 'protocol':
				return applyDirection(compareString(a.protocol, b.protocol), asc);
			case 'server':
				return applyDirection(compareString(`${a.server}:${a.port}`, `${b.server}:${b.port}`), asc);
			case 'running':
				return applyDirection(compareBool(a.running, b.running), asc);
			case 'traffic':
				return applyDirection(
					compareNullableNumber(
						(traffic!.get(a.tag)?.download ?? 0) + (traffic!.get(a.tag)?.upload ?? 0),
						(traffic!.get(b.tag)?.download ?? 0) + (traffic!.get(b.tag)?.upload ?? 0),
						false,
					),
					asc,
				);
		}
	});
}

// --- активные узлы подписок (раздел Sing-box «Туннелей») ---

export function filterSubscriptionsActiveCards(cards: SubscriptionActiveCardVM[], rawQuery: string): SubscriptionActiveCardVM[] {
	const query = rawQuery.trim().toLowerCase();
	return cards.filter(({ subscription, activeMember }) =>
		matchQuery(
			[
				subscription.label,
				subscription.url,
				subscription.path,
				subscription.inboundTag,
				subscription.selectorTag,
				activeMember.tag,
				activeMember.label,
				activeMember.server,
				`Proxy${subscription.proxyIndex}`,
				`t2s${subscription.proxyIndex}`,
			],
			query,
		),
	);
}
