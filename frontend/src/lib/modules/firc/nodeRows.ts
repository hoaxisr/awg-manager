// Узлы туннеля строками общей карточки: состояние словами, задержка и скорость.
import { countryOf, type NodeItem } from '$lib/components/routing/proxy';
import { m } from '$lib/i18n';
import { formatDuration } from '$lib/utils/format';
import { skipOf, whyOf } from './nodeWhy';
import { latencyOf } from './tunnelCards';
import { nodeName } from './tunnelSources';
import type { PreviewRow, ProbeRow, TunnelConfig, TunnelLive, TunnelNode } from './tunnelTypes';

/** Проверка по просьбе: держится, пока туннель не проверил узел сам. */
export type Probed = ProbeRow & { after: number };

const DOT = { active: 'success', down: 'error', reserve: 'muted', excluded: 'muted', skipped: 'warning' } as const;

function stateText(node: TunnelNode, nowS: number): string {
	if (node.state === 'active') return m.m_firc_state_working();
	if (node.state === 'reserve') return m.m_proxy_node_reserve();
	if (node.state === 'excluded') return m.m_proxy_node_excluded();
	if (node.state === 'skipped') return m.m_proxy_node_skipped();
	const gone = node.since ? Math.max(0, nowS - node.since) : null;
	return gone === null ? m.m_proxy_node_down() : m.m_proxy_node_down_for({ time: formatDuration(gone) });
}

export interface NodeSources {
	live: TunnelLive | undefined;
	/** Когда туннель стоит, узлы известны только по предпросмотру. */
	preview: PreviewRow[];
	probes: Record<string, Probed>;
}

export function rowsOf(t: TunnelConfig, { live, preview, probes }: NodeSources, nowS: number): NodeItem[] {
	const tested = new Map(preview.map((r) => [r.key, r]));
	const nodes: TunnelNode[] = live?.nodes?.length
		? live.nodes
		: preview.map((r) => ({
				key: r.key,
				name: r.name,
				state: r.excluded ? 'excluded' : r.skipReason ? 'skipped' : 'reserve',
				skipReason: r.skipReason,
			}));
	const excluded = new Set(t.exclude);
	return nodes.map((node) => {
		const probe = probes[node.key];
		const fresh = probe && (node.check?.at ?? 0) <= probe.after;
		const check = fresh ? probe : node.check;
		// Выключатель — по сохранённому: состояние туннеля отстаёт от записи.
		const on = !excluded.has(node.key);
		const state: TunnelNode['state'] = on ? (node.state === 'excluded' ? 'reserve' : node.state) : 'excluded';
		// Проверка перебивает «не отвечает», если узел ответил.
		const shown: TunnelNode['state'] = fresh && probe.ok && state === 'down' ? 'reserve' : state;
		const reason: { why?: string; whyMore?: string } =
			shown === 'down' || (fresh && !probe.ok)
				? { why: whyOf(check) }
				: shown === 'skipped' && node.skipReason
					? skipOf(node.skipReason)
					: { why: undefined };
		const speed = tested.get(node.key)?.speed?.down;
		const { code, name } = countryOf(nodeName(node, t.sources));
		return {
			key: node.key,
			flag: code,
			name,
			dot: DOT[shown],
			state: stateText({ ...node, state: shown }, nowS),
			...reason,
			ms: latencyOf({ check }),
			mbps: node.speed?.mbps || speed || undefined,
			on,
			skipped: shown === 'skipped',
			carries: node.state === 'active',
		};
	});
}

/** Переключить узел — только `exclude`. */
export function excludeOf(t: TunnelConfig, key: string, on: boolean): Partial<TunnelConfig> {
	const rest = (t.exclude ?? []).filter((k) => k !== key);
	return { exclude: on ? rest : [...rest, key] };
}
