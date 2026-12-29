// Прокси shoes строками «Обзора».
import { countryOf } from '$lib/components/routing/proxy';
import { proxyMeta, type OverviewProxy } from '$lib/components/routing/proxy/overview';
import type { Nodes } from '../api';
import type { Proxy } from './api';
import { answerOf, badgeOf, currentKey, delayOf, silentOf, usable } from './rows';

export function overviewRows(list: Proxy[], nodes: Nodes | null, ready: boolean, pending: ReadonlySet<string>): OverviewProxy[] {
	return list.map((p) => {
		const answer = answerOf(nodes, p.id);
		const key = currentKey(p, answer);
		const taken = usable(p);
		const node = p.enabled && ready ? taken.find((n) => n.key === key) : undefined;
		const ms = node ? delayOf(answer, node.key, undefined) : undefined;
		return {
			id: p.id,
			name: p.title,
			href: `/engine/shoes/proxy/${p.id}`,
			meta: proxyMeta(new Set(p.sources.map((s) => (s.kind === 'links' ? 'link' : 'subscription'))), taken.length),
			badge: badgeOf(p, ready, answer, undefined),
			via: node && taken.length > 1 ? countryOf(node.name).name : undefined,
			ms,
			silent: !!node && ms === undefined && silentOf(answer, node.key),
			on: p.enabled,
			busy: pending.has(`write:${p.id}`),
			locked: false,
		};
	});
}
