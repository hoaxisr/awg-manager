// Источники узлов туннеля: строки общей карточки, правка черновика и то, чего `fircd` не примет.
import type { SourceRow } from '$lib/components/routing/proxy';
import { m } from '$lib/i18n';
import { formatRelativeTime } from '$lib/utils/format';
import { withoutUrls } from './errors';
import { usageOf } from './subUsage';
import { hostOf } from './tunnelCards';
import { isLink } from './tunnelEdit';
import type { SubState, TunnelLive, TunnelSource } from './tunnelTypes';

export const sourceKey = (s: TunnelSource, i: number) => s.id ?? `new${i}`;

/** Имя узла из ссылки: хост, не учётные данные. У `tt://` в «хосте» — всё содержимое, поэтому только название. */
function linkHost(link: string): string {
	return link.startsWith('tt://') ? 'TrustTunnel' : hostOf(link);
}

/** Имя узла на экране. У ссылки без `#имени` `fircd` отдаёт пустое: тогда хост источника, по ключу `<id>:…`. */
export function nodeName(node: { key: string; name: string }, sources: TunnelSource[] = []): string {
	if (node.name) return node.name;
	const s = sources.find((x) => x.id && node.key.startsWith(`${x.id.slice(0, 8)}:`));
	const host = !s ? '' : s.kind === 'link' ? linkHost(s.link ?? '') : hostOf(s.url ?? '');
	return host || m.m_proxy_node();
}

function subNote(sub: SubState | undefined, saved: boolean, nowMs: number): string {
	// Сохранённая без состояния — оно не прочиталось, а не «не загружена».
	if (!sub) return saved ? m.m_firc_sub_unknown() : m.m_proxy_sub_unsaved();
	const kind = m.m_proxy_sub_nodes({ count: sub.nodes ?? 0 });
	const when = sub.fetching
		? m.m_proxy_sub_fetching()
		: sub.lastOk
			? m.m_proxy_sub_updated({ ago: formatRelativeTime(new Date(sub.lastOk * 1000), nowMs) })
			: m.m_proxy_sub_never();
	return `${kind}. ${when}`;
}

export function sourceRows(sources: TunnelSource[], live: TunnelLive | undefined, nowMs: number, locale: string): SourceRow[] {
	return sources.map((s, i) => {
		const key = sourceKey(s, i);
		if (s.kind === 'link') {
			const node = s.id ? live?.nodes?.find((n) => n.key.startsWith(`${s.id}:`)) : undefined;
			return { key, icon: 'globe', title: node?.name || (linkHost(s.link ?? '') || m.m_proxy_link_one()), note: m.m_proxy_link_one() };
		}
		const sub = live?.subscriptions?.find((x) => x.name === s.name);
		return {
			key,
			icon: 'file',
			title: hostOf(s.url ?? '') || (s.name ?? ''),
			note: subNote(sub, !!s.id, nowMs),
			usage: usageOf(sub?.usage, nowMs / 1000, locale),
			bad: sub?.error ? m.m_proxy_sub_error({ why: withoutUrls(sub.error) }) : undefined,
			refreshable: !!s.id,
		};
	});
}

/** Что не так в окне источника; введённое в ответ не попадает. */
export function sourceProblem(source: TunnelSource, others: TunnelSource[]): string | null {
	if (source.kind === 'link') return isLink(source.link ?? '') ? null : m.m_firc_proxy_bad_link();
	if (!/^https?:\/\/\S+$/.test(source.url ?? '')) return m.m_firc_proxy_bad_url();
	if (!/^[A-Za-z0-9 ._-]{1,63}$/.test(source.name ?? '')) return m.m_firc_source_bad_name();
	return others.some((s) => s.name === source.name) ? m.m_firc_source_taken_name() : null;
}
