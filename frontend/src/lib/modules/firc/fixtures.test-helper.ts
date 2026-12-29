import { tick } from 'svelte';
import type { Writable } from 'svelte/store';
import { beforeEach, vi, type Mock } from 'vitest';
import type { FircStatus } from './api';
import type { AutolistState, Candidate } from './autolistApi';
import type { CheckRes, MemoryRow, Strategy } from './desyncTypes';
import type { Catalog, Group, GroupList, Iface, Rule } from './groupTypes';
import type { SettingsRes } from './settingsApi';
import type { TunnelConfig, TunnelLive, TunnelNode } from './tunnelTypes';

/** Дать отработать ответам подменённых запросов. */
export async function flush() {
	for (let i = 0; i < 30; i++) await tick();
}

export function fircStatus(over: Partial<FircStatus> = {}): FircStatus {
	return { state: 'ready', version: '0.11.0-1', minVersion: '0.11.0', owner: 'awgm', running: true, op: { busy: false }, ...over };
}

export function group(id: string, over: Partial<Group> = {}): Group {
	return { id, name: id, interface: 'nwg0', enable: true, live: true, ...over };
}

export const rule = (text: string, over: Partial<Rule> = {}): Rule => ({ id: text, type: 'namespace', rule: text, enable: true, ...over });

export const list = (id: string, over: Partial<GroupList> = {}): GroupList => ({
	id,
	url: `https://lists.example/${id}.srs`,
	interval: 86400,
	fetchVia: 'wan',
	lastUpdate: 0,
	rulesTotal: 0,
	sync: { state: 'idle' },
	...over,
});

export function candidate(domain: string, over: Partial<Candidate> = {}): Candidate {
	return { domain, host: domain, why: 'reset', fails: 3, clients: ['10.0.0.2'], lastAt: 1_793_000_000, state: 'candidate', ...over };
}

export function autolistState(over: Partial<AutolistState> = {}): AutolistState {
	return {
		enabled: true,
		running: true,
		failuresDay: 0,
		addedHour: 0,
		checking: false,
		candidates: [],
		addresses: [],
		probes: { usedHour: 0, results: [] },
		...over,
	};
}

/** `fircd` для закладки «Настройки», заново перед каждым тестом: чтения отдают `now`, запись удаётся. */
export function settingsServer(h: { get: Mock; put: Mock }, interfaces: Iface[] = []) {
	const server = { now: settingsRes() };
	beforeEach(() => {
		vi.resetAllMocks();
		server.now = settingsRes();
		h.get.mockImplementation(async (path: string) => (path === '/system/settings' ? server.now : { interfaces }));
		h.put.mockResolvedValue({ pendingRestart: ['app.link'] });
	});
	return server;
}

export function settingsRes(over: Partial<SettingsRes['settings']> = {}, pendingRestart: string[] = []): SettingsRes {
	return {
		settings: {
			'app.link': ['br0'],
			'app.check.url': 'http://check.test/204',
			'app.check.interval': 30,
			'app.check.timeout': 5,
			'app.dnsProxy.disableStats': false,
			'app.dnsProxy.upstream.address': '127.0.0.1',
			'app.dnsProxy.upstream.port': 53,
			'app.dnsProxy.disableRemap53': false,
			'app.dnsProxy.disableDropAAAA': true,
			'app.autolist.failThreshold': 3,
			'app.autolist.failTime': 60,
			'app.autolist.exclude': ['a.test', 'b.test'],
			'app.autolist.recheck': false,
			'app.autolist.recheckInterval': 21600,
			'app.addressPool.v4.pool': '198.18.0.0/15',
			'app.httpWeb.host.port': 8080,
			...over,
		},
		classes: { 'app.link': 'restart', 'app.dnsProxy.disableRemap53': 'restart', 'app.check.url': 'live' },
		pendingRestart,
	};
}

/** Группы, уже прочитанные у подменённого `fircd`. */
export async function openGroups() {
	vi.doMock('$lib/api/tunnels', () => ({ list: async () => [] }));
	const { GroupsStore } = await import('./groups.svelte');
	const store = new GroupsStore();
	await store.load();
	return store;
}

export function tunnel(id: string, over: Partial<TunnelConfig> = {}): TunnelConfig {
	return { id, device: `tunvless-${id}`, description: id, enable: true, sources: [], ...over };
}

export function live(id: string, over: Partial<TunnelLive> = {}): TunnelLive {
	return { id, status: 'up', ...over };
}

export const node = (name: string, state: TunnelNode['state'], over: Partial<TunnelNode> = {}): TunnelNode => ({ key: name, name, state, ...over });

export const memoryRow = (key: string, over: Partial<MemoryRow> = {}): MemoryRow => ({ key, proto: 'tcp', strategy: 'golden:1', wins: 1, losses: 0, at: 1_793_000_000, ...over });

export const way = (id: string, over: Partial<Strategy> = {}): Strategy => ({ id, kind: id.split(':')[0] as Strategy['kind'], name: id.split(':')[1] ?? '', ...over });

export function checkRes(over: Partial<CheckRes> = {}): CheckRes {
	return { id: 1, state: 'running', mode: 'check', done: 0, total: 0, leftS: 0, sites: [], pick: [], rows: [], ...over };
}

/** Каталог роутера: адреса — настоящие, по ним узнаются готовые наборы. */
export const catalog = (): Catalog => ({
	sources: [
		{ id: 'sagernet', url: 'https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-{}.srs', names: ['netflix', 'spotify', 'anthropic', 'category-ads-all', 'habr'] },
		{ id: 'hoaxisr', url: 'https://raw.githubusercontent.com/hoaxisr/rulesets/master/srs/{}.srs', names: ['netflix', 'youtube', 'rkn'] },
	],
});

/** Подмена `api` модуля: статус и `v1` из `vi.hoisted` теста. */
export async function mockApi(orig: () => Promise<unknown>, h: { getStatus: unknown; get: unknown; put: unknown; post: unknown; del?: unknown }) {
	return { ...((await orig()) as object), getStatus: h.getStatus, v1: { get: h.get, put: h.put, post: h.post, del: h.del } };
}

/** Подмена `$app/stores`: адрес страницы, который тест меняет через `h.page`. */
export async function mockPage(h: { page?: Writable<{ params: { id: string } }> }) {
	const { writable } = await import('svelte/store');
	h.page = writable({ params: { id: 'd' } });
	return { page: h.page };
}
