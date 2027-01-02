// API модуля autolist (rust/crates/awgm-mod-autolist/BEHAVIOR.md, B20–B21) и правило «Автосписок» у Shoes (B107).
import { apiFor } from '$lib/api/core';
import { autolistRule, type Rule, type Target } from '$lib/components/routing/shoesRule';
import { listTunnels, withProxies, type CoreTunnel } from '$lib/components/routing/shoesTargets';

export type Mode = 'ask' | 'add';

export interface Device {
	mac: string;
	name?: string;
}

/** Найденный сайт; времена — секунды Unix. */
export interface Site {
	domain: string;
	cause: 'none' | 'silent' | 'reset' | 'freeze';
	devices: Device[];
	first: number;
	last: number;
	times: number;
	/** Адрес, на котором сайт проверен. */
	address: string;
	/** За сколько он открылся через выход. */
	exitMs: number;
}

export interface State {
	enabled: boolean;
	mode: Mode;
	shoes: 'absent' | 'waiting' | 'noDns' | 'noRule' | 'ready';
	/** Название выхода; только при `ready`. */
	exit?: string | { ru: string; en: string };
	watching: boolean;
	problem?: 'noBridges' | 'capture';
	/** Сколько сайтов добавлено без вопроса за последний час, и предел. */
	addedLastHour: number;
	limit: number;
	added: number;
	hidden: number;
	found: Site[];
	/** Устройства со своим DNS: их сайты идут мимо правил. */
	ownDns: { device: Device; domain: string; at: number }[];
}

export interface Lists {
	added: { domain: string; at: number; auto: boolean }[];
	hidden: { domain: string; at: number; byHand: boolean }[];
}

/** Куда отправляет правило автосписка и куда ещё можно. */
export interface Way {
	/** `null` — правила нет. */
	target: Target | null;
	groups: { tag: string; title?: string }[];
	/** Туннели, подключения роутера и прокси. */
	tunnels: CoreTunnel[];
}

const api = apiFor('autolist');
const shoes = apiFor('shoes');

export const getState = () => api.get<State>('/state');
export const getLists = () => api.get<Lists>('/lists');
export const putSettings = (changes: { enabled?: boolean; mode?: Mode }) => api.put<void>('/settings', changes);
export const addSites = (domains: string[]) => api.post<void>('/add', { domains });
export const removeSites = (domains: string[]) => api.post<void>('/remove', { domains });
/** `byHand` — домен вписан в «Не предлагать», а не скрыт из найденных. */
export const hideSites = (domains: string[], byHand = false) => api.post<void>('/hide', { domains, byHand });
export const unhideSites = (domains: string[]) => api.post<void>('/unhide', { domains });

export async function getWay(): Promise<Way> {
	const [{ rules, groups }, tunnels, proxies] = await Promise.all([
		shoes.get<{ rules: Rule[]; groups: Way['groups'] }>('/model'),
		listTunnels(),
		shoes.get<{ id: string; title: string; enabled: boolean }[]>('/proxies'),
	]);
	return { target: autolistRule(rules)?.target ?? null, groups, tunnels: withProxies(tunnels, proxies)! };
}

/** Найти правило, сменить ему направление, а без правила — поставить последним умеет сам Shoes; `rev` — чтобы не поверх чужой правки. */
export async function putTarget(target: Target): Promise<Target> {
	const { rev } = await shoes.get<{ rev: string }>('/model/autolist');
	return (await shoes.put<{ target: Target }>('/model/autolist', { rev, target })).target;
}
