import { describe, it, expect } from 'vitest';
import {
	buildSingboxDelayMap,
	filterSubscriptionsActiveCards,
	externalStatusLabel,
	isManagedTunnelOn,
	managedRouteMeta,
	matchQuery,
	sortFilterAwgList,
	sortFilterExternalList,
	sortFilterSingboxTunnels,
	sortFilterSystemList,
} from './tunnelPageSelectors';
import { locale } from '$lib/i18n';
import type {
	TunnelListItem,
	SystemTunnel,
	ExternalTunnel,
	SingboxTunnel,
	Subscription,
	SingboxTraffic,
} from '$lib/types';
import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';

function awg(over: Partial<TunnelListItem>): TunnelListItem {
	return {
		id: 'id',
		name: 'name',
		status: 'running',
		...over,
	} as TunnelListItem;
}

function sys(over: Partial<SystemTunnel>): SystemTunnel {
	return { id: 'wg0', status: 'up', ...over } as SystemTunnel;
}

function ext(over: Partial<ExternalTunnel>): ExternalTunnel {
	return { interfaceName: 'ext0', rxBytes: 0, txBytes: 0, isAWG: false, ...over } as ExternalTunnel;
}

function sbt(over: Partial<SingboxTunnel>): SingboxTunnel {
	return { tag: 'tag', protocol: 'vless', server: 's', port: 443, running: true, ...over } as SingboxTunnel;
}

function sub(over: Partial<Subscription>): Subscription {
	return { id: 'sub1', label: 'Sub', url: 'https://x', mode: 'urltest', proxyIndex: 0, ...over } as Subscription;
}

const traffic = (entries: Array<[string, number, number]>): Map<string, SingboxTraffic> =>
	new Map(entries.map(([tag, download, upload]) => [tag, { download, upload } as SingboxTraffic]));

const delays = (entries: Array<[string, number[]]>): Map<string, number[]> => new Map(entries);

describe('статусные хелперы', () => {
	it('isManagedTunnelOn true для running/starting/broken', () => {
		expect(isManagedTunnelOn(awg({ status: 'running' }))).toBe(true);
		expect(isManagedTunnelOn(awg({ status: 'broken' }))).toBe(true);
		expect(isManagedTunnelOn(awg({ status: 'stopped' }))).toBe(false);
	});

	it('managedRouteMeta: маршрут через туннель — «Через» один раз и на языке панели', () => {
		const via = (label: string, over = {}) => managedRouteMeta(awg({ ispInterface: 'tunnel:awg2', ispInterfaceLabel: label, ...over }));
		expect(via('DE')).toBe('Через DE');
		expect(via('Через DE')).toBe('Через DE');
		expect(via('')).toBe('Через awg2');
		expect(via('Через DE', { resolvedIspInterface: 'nwg2', resolvedIspInterfaceLabel: 'Через DE' })).toBe('Через DE (nwg2)');
		locale.set('en');
		expect(via('Через DE')).toBe('Via DE');
		locale.set('ru');
	});

	it('externalStatusLabel', () => {
		expect(externalStatusLabel(ext({}))).toBe('Неактивен');
		// TUN без рукопожатия: живой по поднятому устройству (usque, #F784)
		expect(externalStatusLabel(ext({ isAWG: false, up: true }))).toBe('Работает');
		expect(externalStatusLabel(ext({ isAWG: false, up: false }))).toBe('Неактивен');
		// AWG по-прежнему по рукопожатию, поднятое устройство его не оживляет
		expect(externalStatusLabel(ext({ isAWG: true, lastHandshake: 'x' }))).toBe('Работает');
		// Конфликт адресов — своё слово, а не «Неактивен» другим цветом
		expect(externalStatusLabel(ext({ conflictsWith: 'Дом' }))).toBe('Адрес занят');
	});

	it('matchQuery: пустой запрос всегда true, поиск без регистра', () => {
		expect(matchQuery(['Abc'], '')).toBe(true);
		expect(matchQuery(['Frankfurt', null], 'frank')).toBe(true);
		expect(matchQuery([undefined, 'x'], 'zzz')).toBe(false);
	});
});

describe('sortFilterAwgList', () => {
	const list = [
		awg({ id: 'a', name: 'Beta', status: 'stopped', endpoint: 'b.example:51820', rxBytes: 10, txBytes: 0 }),
		awg({ id: 'b', name: 'alpha', status: 'running', endpoint: 'a.example:51820', rxBytes: 5, txBytes: 100 }),
	];

	it('фильтрует по любому из полей', () => {
		expect(sortFilterAwgList(list, 'beta', null, true).map((t) => t.id)).toEqual(['a']);
		expect(sortFilterAwgList(list, 'A.EXAMPLE', null, true).map((t) => t.id)).toEqual(['b']);
	});

	it('без sortBy сохраняет исходный порядок', () => {
		expect(sortFilterAwgList(list, '', null, true).map((t) => t.id)).toEqual(['a', 'b']);
	});

	it('сортирует по имени/статусу/трафику с направлением', () => {
		expect(sortFilterAwgList(list, '', 'name', true).map((t) => t.name)).toEqual(['alpha', 'Beta']);
		expect(sortFilterAwgList(list, '', 'status', true).map((t) => t.status)).toEqual(['running', 'stopped']);
		expect(sortFilterAwgList(list, '', 'traffic', false).map((t) => t.id)).toEqual(['b', 'a']);
	});

	it('по состоянию — как оно показано, а не по сырому статусу', () => {
		// Все running: у одного проверка не прошла, у другого связь ещё проверяется.
		const running = [
			awg({ id: 'bad', status: 'running' }),
			awg({ id: 'new', status: 'running', lastHandshake: '' }),
			awg({ id: 'off', status: 'disabled', enabled: false }),
			awg({ id: 'ok', status: 'running' }),
			awg({ id: 'err', status: 'disabled', enabled: true }),
		];
		const conn = new Map([
			['bad', { connected: false, latency: null }],
			['ok', { connected: true, latency: 5 }],
		]);
		expect(sortFilterAwgList(running, '', 'status', true, conn).map((t) => t.id)).toEqual(['ok', 'new', 'bad', 'err', 'off']);
	});
});

describe('sortFilterSystemList / sortFilterExternalList', () => {
	it('по состоянию: «Работает», «Нет связи», «Выключен»; у найденных — «Адрес занят» между живыми и неактивными', () => {
		const systems = [
			sys({ id: 'off', status: 'down' }),
			sys({ id: 'bad', status: 'up' }),
			sys({ id: 'ok', status: 'up' }),
		];
		const conn = new Map([
			['bad', { connected: false, latency: null }],
			['ok', { connected: true, latency: 5 }],
		]);
		expect(sortFilterSystemList(systems, '', 'status', true, conn).map((t) => t.id)).toEqual(['ok', 'bad', 'off']);
		const externals = [ext({ interfaceName: 'idle' }), ext({ interfaceName: 'busy', conflictsWith: 'Дом' }), ext({ interfaceName: 'live', up: true })];
		expect(sortFilterExternalList(externals, '', 'status', true).map((t) => t.interfaceName)).toEqual(['live', 'busy', 'idle']);
	});

	it('system: фильтр по описанию, сортировка по handshake', () => {
		const list = [
			sys({ id: 'wg2', description: 'Piter', peer: { lastHandshake: '2026-01-03T00:00:00Z' } as SystemTunnel['peer'] }),
			sys({ id: 'wg1', description: 'Moscow', peer: { lastHandshake: '2026-01-02T00:00:00Z' } as SystemTunnel['peer'] }),
		];
		expect(sortFilterSystemList(list, 'mosc', null, true).map((t) => t.id)).toEqual(['wg1']);
		expect(sortFilterSystemList(list, '', 'handshake', true).map((t) => t.id)).toEqual(['wg1', 'wg2']);
		expect(sortFilterSystemList(list, '', 'handshake', false).map((t) => t.id)).toEqual(['wg2', 'wg1']);
	});

	it('external: фильтр по awg/wg метке', () => {
		const list = [ext({ interfaceName: 'e1', isAWG: true }), ext({ interfaceName: 'e2', isAWG: false })];
		expect(sortFilterExternalList(list, 'awg', null, true).map((t) => t.interfaceName)).toEqual(['e1']);
	});
});

describe('sing-box туннели', () => {
	const list = [sbt({ tag: 'b-slow' }), sbt({ tag: 'a-fast' })];

	it('buildSingboxDelayMap берёт последний положительный замер', () => {
		const map = buildSingboxDelayMap(list, delays([['a-fast', [100, 50]], ['b-slow', [0]]]));
		expect(map.get('a-fast')).toBe(50);
		expect(map.get('b-slow')).toBeNull();
	});

	it('сортировка по delay: null-задержки в конец', () => {
		const dm = buildSingboxDelayMap(list, delays([['a-fast', [50]], ['b-slow', []]]));
		const sorted = sortFilterSingboxTunnels(list, '', 'delay', true, () => dm, () => traffic([]));
		expect(sorted.map((t) => t.tag)).toEqual(['a-fast', 'b-slow']);
	});

	it('сортировка по трафику', () => {
		const tr = traffic([['a-fast', 10, 0], ['b-slow', 100, 5]]);
		const sorted = sortFilterSingboxTunnels(list, '', 'traffic', false, () => new Map(), () => tr);
		expect(sorted.map((t) => t.tag)).toEqual(['b-slow', 'a-fast']);
	});
});

describe('подписки', () => {
	const cardA: SubscriptionActiveCardVM = {
		subscription: sub({ id: 's1', label: 'Alpha' }),
		activeMember: { tag: 'm1', label: 'M1', server: 'srv1' } as SubscriptionActiveCardVM['activeMember'],
	};
	const cardB: SubscriptionActiveCardVM = {
		subscription: sub({ id: 's2', label: 'Beta' }),
		activeMember: { tag: 'm2', label: 'M2', server: 'srv2' } as SubscriptionActiveCardVM['activeMember'],
	};

	it('активные узлы: фильтр по member-тегу, пустой запрос — все в исходном порядке', () => {
		expect(filterSubscriptionsActiveCards([cardA, cardB], 'm2').map((c) => c.subscription.id)).toEqual(['s2']);
		expect(filterSubscriptionsActiveCards([cardB, cardA], '').map((c) => c.subscription.id)).toEqual(['s2', 's1']);
	});
});
