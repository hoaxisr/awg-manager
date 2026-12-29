// Что получается из окна «Новый прокси» и что в нём не так (проверки `fircd`, tconfig.c).
import { m } from '$lib/i18n';
import type { NewProxy } from '$lib/components/routing/proxy';
import type { DesyncRow, TunnelConfig, TunnelSource } from './tunnelTypes';

/** Набор `fircd` не бывает больше. */
export const MAX_TUNNELS = 16;

const LINK = /^((vless|hysteria2|hy2):\/\/\S+|tt:\/\/\??[A-Za-z0-9_-]+)$/;

export type NewTunnel = { description: string; desync: true } | { description: string; desync?: false; sources: TunnelSource[] };

export const linesOf = (text: string) => text.split(/\s+/).filter(Boolean);
export const isLink = (text: string) => LINK.test(text);

/** Имя подписки `fircd` берёт только латиницей и без повторов в туннеле. */
export function freeName(sources: TunnelSource[]): string {
	const taken = new Set(sources.map((s) => s.name));
	let name = 'Subscription';
	for (let n = 2; taken.has(name); n++) name = `Subscription ${n}`;
	return name;
}

/** Новые источники из того, что ввели: подписка одна, ссылки — по строке. */
export function sourcesOf(kind: 'subscription' | 'links', value: string, others: TunnelSource[]): TunnelSource[] {
	return kind === 'subscription'
		? [{ kind: 'subscription', name: freeName(others), url: value.trim() }]
		: linesOf(value).map((link) => ({ kind: 'link', link }));
}

/** Введённое в ответ не попадает: в нём секрет. */
export function newProxyProblem({ title, kind, value }: NewProxy): string | null {
	if (new TextEncoder().encode(title.trim()).length > 63) return m.m_firc_proxy_long_name();
	if (kind === 'subscription') return /^https?:\/\/\S+$/.test(value.trim()) ? null : m.m_firc_proxy_bad_url();
	return linesOf(value).every(isLink) ? null : m.m_firc_proxy_bad_link();
}

export function tunnelOf({ title, kind, value }: NewProxy): NewTunnel {
	const sources: TunnelSource[] =
		// Имя подписки `fircd` берёт только латиницей, а на экране его нет: название — в `description`.
		sourcesOf(kind, value, []);
	return { description: title.trim(), sources };
}

/** Свободные номера — по набору, который пишется. */
export function addedTunnel(all: TunnelConfig[], tunnel: NewTunnel): TunnelConfig {
	const ids = new Set(all.map((t) => t.id));
	const nums = new Set(all.map((t) => t.device.replace(/^\D+/, '')));
	let id = 1;
	while (ids.has(`tunnel${id}`)) id++;
	let num = 0;
	while (nums.has(String(num))) num++;
	return {
		id: `tunnel${id}`,
		device: `tunvless${num}`,
		enable: true,
		...tunnel,
		// Без него TCP из групп идёт мимо ядра; у обхода узлов нет.
		...(tunnel.desync ? {} : { advanced: { kernelTcp: true } }),
	};
}

/** Имя без единой удачи — по обоим протоколам одно; закрытое для QUIC идёт по TCP. */
export const missedSites = (rows: DesyncRow[]) => {
	const won = new Set(rows.filter((r) => r.wins > 0).map((r) => r.key));
	return new Set(rows.filter((r) => r.wins === 0 && !r.closed && !won.has(r.key)).map((r) => r.key)).size;
};
