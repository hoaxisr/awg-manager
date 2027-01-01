// Данные для тестов модуля shoes.
import type { Member, Model, Rule, ShoesState } from './api';
import type { Proxy } from './proxy/api';

/**
 * Тела `GET state` байт в байт из тестов модуля (rust/crates/awgm-mod-shoes/src/app/tests/):
 * `b62_a_list_that_outgrows_the_limit_loses_its_routes`, последний ответ.
 */
export const STATE_OVER_LIMIT =
	'{"engine":{"status":"ready","version":"0.3.8-awgm.4","build":"0.3.8-awgm.4+gtest","reason":null},"missing":["desyncReset","bandwidthTest"],"right":{"held":true,"holder":"shoes","lock":null,"error":null},"choices":{},"listRouteLimit":2000,"running":true,"ready":true,"applied":1798120000001,"interface":{"id":"OpkgTun0","kernel":"opkgtun0"},"clientDns":"172.18.0.2","unavailableTunnels":[],"lastError":null,"pendingRoutes":0,"ruleLists":[{"tag":"ads","ranges":2001,"unrouted":0,"omitted":0,"routes":2001,"overLimit":true}],"listsOverLimit":[{"tag":"ads","routes":2001}],"ruleListsError":null,"ruleCacheError":{"code":"notSaved","message":"the rule list word-1 was not kept on disk: x","list":"word-1"},"unrouted":[],"blocked":[]}';

/** `b48_a_list_that_fails_a_reload_is_named`: оба списка модели — с одним адресом `https://lists.example/a.srs?t=secret`. */
export const STATE_LIST_FAILED =
	'{"engine":{"status":"ready","version":"0.3.8-awgm.4","build":"0.3.8-awgm.4+gtest","reason":null},"missing":["desyncReset","bandwidthTest"],"right":{"held":true,"holder":"shoes","lock":null,"error":null},"choices":{},"listRouteLimit":2000,"running":true,"ready":true,"applied":1798120000001,"interface":{"id":"OpkgTun0","kernel":"opkgtun0"},"clientDns":"172.18.0.2","unavailableTunnels":[],"lastError":{"code":"shoes.rule_list","message":"the rule list ads could not be downloaded: HTTP 404. Check the tunnel","ruleList":{"tag":"ads","url":"https://lists.example/a.srs","via":"t-aaaaaa"}},"pendingRoutes":0,"ruleLists":[],"listsOverLimit":[],"ruleListsError":null,"ruleCacheError":null,"unrouted":[],"blocked":[]}';

/** Включена, работает, замечаний нет. */
export function shoesState(changes: Partial<ShoesState> = {}): ShoesState {
	return {
		...(JSON.parse(STATE_LIST_FAILED) as ShoesState),
		lastError: null,
		...changes,
	};
}

/** Участники группы — туннели. */
export const members = (...ids: string[]): Member[] => ids.map((tunnel) => ({ tunnel }));

export function rule(changes: Partial<Rule> = {}): Rule {
	return {
		sources: [],
		domains: [],
		domainSuffixes: [],
		ipCidrs: [],
		ruleSets: [],
		quic: false,
		target: 'direct',
		...changes,
	};
}

/** Модель модуля по умолчанию. */
export function model(changes: Partial<Model> = {}): Model {
	return {
		rules: [],
		groups: [],
		ruleSets: [],
		rewrites: [],
		dnsServers: ['https://1.1.1.1/dns-query', 'https://8.8.8.8/dns-query'],
		fakeIp: { enabled: true, ipv4Range: '198.18.0.0/15', ipv6Range: 'fc00::/18' },
		suppressHttps: false,
		ruleCacheDir: null,
		policy: { enabled: false, rest: 'direct' },
		...changes,
	};
}

/** Участники группы — прокси. */
export const proxyMember = (proxy: string): Member => ({ proxy });

export function proxy(changes: Partial<Proxy> = {}): Proxy {
	return {
		id: 'p1',
		title: 'Франкфурт VPN',
		icon: null,
		enabled: true,
		pick: 'manual',
		uplink: null,
		chosen: null,
		sources: [],
		nodes: [],
		nodeOrder: [],
		usedIn: { rules: [], groups: [] },
		...changes,
	};
}
