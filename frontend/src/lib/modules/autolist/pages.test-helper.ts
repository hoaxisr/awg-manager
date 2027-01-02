// Ответы роутера для страницы «Автосписок»: подменён только `fetch`.
import { render } from '@testing-library/svelte';
import { flush } from '$lib/test-utils/flush';
import { moduleFetch } from '$lib/test-utils/moduleFetch.test-helper';
import type { Lists, Site, State } from './api';
import Autolist from './pages/Autolist.svelte';

const NOW = Math.floor(Date.now() / 1000);

export const site = (domain: string, over: Partial<Site> = {}): Site => ({
	domain, cause: 'reset', devices: [{ mac: '02:00:00:00:00:01', name: 'Ноутбук' }], first: NOW - 3600, last: NOW - 240, times: 6, address: '198.51.100.24', exitMs: 310, ...over,
});

export const state = (over: Partial<State> = {}): State => ({
	enabled: true, mode: 'ask', shoes: 'ready', exit: 'Нидерланды', watching: true, addedLastHour: 0, limit: 50, added: 0, hidden: 0, found: [], ownDns: [], ...over,
});

export const lists = (added: string[] = [], hidden: string[] = []): Lists => ({
	added: added.map((domain, i) => ({ domain, at: NOW - i, auto: i % 2 === 0 })),
	hidden: hidden.map((domain, i) => ({ domain, at: NOW - i, byHand: i % 2 === 0 })),
});

const PLAIN = { sources: [], domains: [], domainSuffixes: ['a.example'], ipCidrs: [], ruleSets: [], quic: false, target: 'direct' };
const AUTO = { ...PLAIN, domainSuffixes: [], autolist: true, target: { tunnel: 't1' } };
const S = '/api/m/shoes';

/** Shoes с правилом автосписка через «Нидерланды»; `rule: null` — правила ещё нет. */
export const shoes = (rule: object | null = AUTO, over: Record<string, unknown> = {}): Record<string, unknown> => ({
	[`${S}/model`]: { rules: rule ? [PLAIN, rule] : [PLAIN], groups: [{ tag: 'g', title: 'Видео' }] },
	[`${S}/model/autolist`]: { rev: 'r7', index: rule ? 1 : null, target: null },
	[`${S}/ifaces`]: [],
	[`${S}/proxies`]: [{ id: 'p1', title: 'Подписка', enabled: true }],
	'/api/tunnels': [
		{ id: 't1', name: 'Нидерланды', enabled: true, state: 'running' },
		{ id: 't2', name: 'Дом', enabled: true, state: 'running' },
	],
	...over,
});

export async function open(s: State, l = lists(), rest = shoes()) {
	const server = moduleFetch('autolist', { '/state': s, '/lists': l, ...rest });
	render(Autolist);
	await flush();
	return server;
}
