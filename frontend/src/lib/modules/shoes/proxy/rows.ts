// Прокси shoes словами: плашка, узлы, источники и где используется — свойства общих карточек.
import { countryOf, type NodeItem, type ProxyUse, type SourceRow, type Usage as UsageShown } from '$lib/components/routing/proxy';
import { m } from '$lib/i18n';
import { formatRelativeTime } from '$lib/utils/format';
import { expiryText, expiryTone, trafficText, trafficTone, type SubUsage } from '$lib/utils/subUsage';
import type { Model, Nodes } from '../api';
import { targetUsers } from '../model';
import { placesText } from '../words';
import { titleOf } from '../view';
import type { Proxy, Source, UsedIn } from './api';
import type { Probe } from './page.svelte';
import { noteText, reasonText, sourceErrorText } from './proxyWords';

type Badge = { state: 'ok' | 'off' | 'warn' | 'err'; text: string };
type Answer = Nodes['proxies'][number];

export const answerOf = (nodes: Nodes | null, id: string): Answer | undefined => nodes?.proxies.find((p) => p.id === id);
/** Движок берёт узел: включён и ему по силам. */
export const usable = (p: Proxy) => p.nodes.filter((n) => n.enabled && !n.unsupported);
/** Узел, по которому идёт трафик: у движка, а пока он молчит — выбранный человеком. */
export const currentKey = (p: Proxy, answer: Answer | undefined) => answer?.now ?? (p.pick === 'manual' ? p.chosen : null);

export function noteOf(p: Proxy): string {
	const kinds = new Set(p.sources.map((s) => s.kind));
	if (kinds.size > 1) return m.m_proxy_by_both();
	if (kinds.has('links')) return m.m_proxy_by_link();
	if (kinds.has('subscription')) return m.m_proxy_by_sub();
	return m.m_proxy_no_sources();
}

export const cardOf = (p: Proxy) => ({ icon: p.icon ?? 'layers', title: p.title, note: noteOf(p) });

/** Последняя проверка узла самим движком не прошла. */
export const silentOf = (answer: Answer | undefined, key: string): boolean =>
	!!answer?.nodes.find((n) => n.key === key)?.failed;

/** `ready` — отвечает ли движок; `undefined` — состояние ещё не прочитано. */
export function badgeOf(p: Proxy, ready: boolean | undefined, answer: Answer | undefined, probe: Probe | undefined): Badge | undefined {
	if (!p.enabled) return { state: 'off', text: m.tunnel_state_off() };
	if (usable(p).length === 0) return { state: 'err', text: m.m_shoes_proxy_no_usable() };
	if (ready === undefined) return undefined;
	if (!ready) return { state: 'warn', text: m.m_shoes_state_starting() };
	const now = answer?.nodes.find((n) => n.key === answer.now);
	if (now?.delayMs == null && (now?.failed || (probe && probe.outcome !== 'ok'))) return { state: 'err', text: m.m_shoes_proxy_silent() };
	return { state: 'ok', text: m.m_shoes_state_working() };
}

export const delayOf = (answer: Answer | undefined, key: string, probe: Probe | undefined): number | undefined =>
	answer?.nodes.find((n) => n.key === key)?.delayMs ?? probe?.delayMs;

export function nodeRows(p: Proxy, answer: Answer | undefined, probes: Record<string, Probe>): NodeItem[] {
	const now = currentKey(p, answer);
	return p.nodes.map((n): NodeItem => {
		const probe = probes[`${p.id}:${n.key}`];
		const ms = delayOf(answer, n.key, probe);
		const silent = ms === undefined && (silentOf(answer, n.key) || (!!probe && probe.outcome !== 'ok'));
		const picked = p.pick === 'manual' && p.chosen === n.key;
		const udp = answer?.nodes.find((x) => x.key === n.key)?.udp;
		const more = [...n.notes.map(noteText), ...(udp === false ? [m.m_shoes_proxy_no_udp()] : [])].join(', ');
		const { code, name } = countryOf(n.name);
		const state = !n.enabled
			? { dot: 'muted', state: m.m_proxy_node_excluded() }
			: n.unsupported
				? { dot: 'warning', state: m.m_proxy_node_skipped(), why: reasonText(n.unsupported) }
				: silent
					? { dot: 'error', state: m.m_proxy_node_down(), why: probe?.outcome === 'timeout' ? m.m_shoes_proxy_timeout() : m.m_shoes_proxy_failed() }
					: n.key === now && answer
						? { dot: 'success', state: m.m_shoes_state_working() }
						: picked
							? { dot: 'success', state: m.m_shoes_proxy_picked() }
							: { dot: 'muted', state: m.m_proxy_node_reserve() };
		return {
			key: n.key,
			flag: code,
			name,
			...(state as Pick<NodeItem, 'dot' | 'state' | 'why'>),
			whyMore: more || undefined,
			ms,
			on: n.enabled,
			skipped: !!n.unsupported,
			carries: n.enabled && n.key === answer?.now,
			picked,
		};
	});
}

/** Расход подписки словами: `now` — секунды Unix. */
export function usageShown(usage: SubUsage, now: number): UsageShown {
	const tone = [trafficTone(usage), expiryTone(usage, now)];
	return {
		share: usage.total ? usage.used / usage.total : null,
		text: `${trafficText(usage)}, ${expiryText(usage, now)}`,
		tone: tone.includes('error') ? 'bad' : tone.includes('warning') ? 'warn' : undefined,
	};
}

export const sourceTitle = (s: Source) => (s.kind === 'links' ? m.m_proxy_kind_links() : (s.host ?? m.m_proxy_kind_subscription()));

export function sourceRows(sources: Source[], nowMs: number): SourceRow[] {
	return sources.map((s) => {
		if (s.kind === 'links') return { key: s.id, icon: 'globe', title: sourceTitle(s), note: m.m_proxy_sub_nodes({ count: s.nodes }) };
		const updated =
			s.fetchedAt === null ? m.m_proxy_sub_never() : m.m_proxy_sub_updated({ ago: formatRelativeTime(new Date(s.fetchedAt * 1000), nowMs) });
		const skipped = s.skipped ? `. ${m.m_shoes_proxy_skipped({ count: s.skipped })}` : '';
		return {
			key: s.id,
			icon: 'file',
			title: sourceTitle(s),
			note: `${m.m_proxy_sub_nodes({ count: s.nodes })}. ${updated}${skipped}`,
			usage: s.usage ? usageShown(s.usage, nowMs / 1000) : undefined,
			bad: s.error ? m.m_proxy_sub_error({ why: sourceErrorText(s.error) }) : undefined,
			refreshable: true,
		};
	});
}

/** Где занят прокси: ответ модуля и «Всё остальное» из модели. */
export function usedOf(p: Proxy, model: Model | null): Required<UsedIn> {
	const rest = !!model && targetUsers(model, (t) => typeof t === 'object' && 'proxy' in t && t.proxy === p.id).rest;
	return { ...p.usedIn, rest: rest || !!p.usedIn.rest };
}

export function usedByOf(p: Proxy, model: Model | null): ProxyUse[] {
	const { rules, groups, rest } = usedOf(p, model);
	return [
		...rules.map((i) => ({ title: m.m_shoes_place_rule({ rule: i + 1 }), href: `/engine/shoes?rule=${i}`, icon: 'globe' })),
		...(rest ? [{ title: m.m_shoes_rule_rest(), href: '/engine/shoes?rule=rest', icon: 'globe' }] : []),
		...groups.map((tag) => {
			const group = model?.groups.find((g) => g.tag === tag);
			return { title: titleOf(group ?? { tag }), href: `/engine/shoes?tab=groups&group=${tag}`, icon: group?.icon ?? 'layers' };
		}),
	];
}

/** Где прокси занят — одной строкой, для вопроса об удалении. */
export const placesOf = (p: Proxy, model: Model | null) =>
	model ? placesText(model, usedOf(p, model)) : usedByOf(p, model).map((u) => u.title).join(', ');

