// «Куда направить»: вид цели, туннели по порядку и их состояние.
import { m } from '$lib/i18n';
import type { DropdownOption, StatusDotVariant } from '$lib/components/ui';
import { formatDuration } from '$lib/utils/format';
import type { GroupEdit } from './groupsApi';
import type { Group, IfaceState } from './groupTypes';
import { ifaceName, type TargetContext } from './targets';

export const KINDS = ['tunnels', 'block', 'hosts', 'dns', 'blackhole'] as const;
export type Kind = (typeof KINDS)[number];

/** Больше `fircd` не примет. */
export const MAX_TUNNELS = 4;

export const tunnelsOf = (group: Pick<Group, 'interface'>): string[] => [group.interface].flat().filter(Boolean);

export function kindOf(group: Pick<Group, 'interface'>): Kind {
	const [first] = tunnelsOf(group);
	return KINDS.find((k) => k === first) ?? 'tunnels';
}

/** Что из DNS и Cloudflare `fircd` принимает у этого вида. */
export const takesFallback = (kind: Kind) => kind === 'tunnels' || kind === 'dns';
export const takesCloudflare = (kind: Kind) => kind === 'tunnels';
/** Правило по метке DSCP ведёт соединения в туннель или в никуда; прочим вести нечего. */
export const takesDscp = (kind: Kind) => kind === 'tunnels' || kind === 'blackhole';

/** Вместе с видом меняется то, чего у нового нет: `fircd` отказал бы. Возврат к туннелям возвращает и его. */
export function withKind(draft: Group, saved: Group, kind: Kind): GroupEdit {
	const back = kind === 'tunnels';
	const { server = '' } = draft.resolve ?? {};
	const viaGroup = new Set(saved.lists?.filter((l) => l.fetchVia === 'group').map((l) => l.id));
	return {
		interface: !back ? kind : kindOf(saved) === 'tunnels' ? saved.interface : '',
		cloudflare: takesCloudflare(kind) && (saved.cloudflare ?? false),
		resolve: {
			tunnel: back ? (saved.resolve?.tunnel ?? true) : true,
			server,
			fallback: !takesFallback(kind) || (saved.resolve?.fallback ?? true),
		},
		lists: draft.lists?.map((l) => {
			if (!back && l.fetchVia === 'group') return { ...l, fetchVia: 'wan' };
			return back && viaGroup.has(l.id) ? { ...l, fetchVia: 'group' } : l;
		}),
	};
}

export const canAddTunnel = (list: string[]) => list.length < MAX_TUNNELS;

export const addTunnel = (list: string[], id: string): string[] =>
	list.includes(id) || !canAddTunnel(list) ? list : [...list, id];

/** Последний не убирают: группе некуда было бы идти. */
export const removeTunnel = (list: string[], id: string): string[] => (list.length > 1 ? list.filter((x) => x !== id) : list);

export const replaceTunnel = (list: string[], id: string, next: string): string[] => list.map((x) => (x === id ? next : x));

export function moveTunnel(list: string[], from: number, by: -1 | 1): string[] {
	const to = from + by;
	return to < 0 || to >= list.length ? list : list.toSpliced(from, 1).toSpliced(to, 0, list[from]);
}

function protocol(id: string, ctx: TargetContext): string {
	const own = ctx.tunnels.find((t) => t.device === id);
	if (own) return own.desync ? m.m_firc_kind_desync() : m.m_firc_proxy_note();
	return ctx.coreTunnels.some((t) => t.link?.kernel === id) ? m.m_firc_kind_awg() : '';
}

/** Туннели первыми, остальные интерфейсы роутера — отдельным разделом. */
export function tunnelOptions(ctx: TargetContext, chosen: string[]): DropdownOption[] {
	const free = ctx.interfaces.filter((i) => !chosen.includes(i.id) && !KINDS.some((k) => k === i.id));
	const isTunnel = (id: string, role?: string) => role === 'tunnel' || protocol(id, ctx) !== '';
	const option = (group: string) => (i: { id: string }) => {
		const label = ifaceName(i.id, ctx);
		return { value: i.id, label, description: protocol(i.id, ctx) || (label === i.id ? undefined : i.id), group };
	};
	return [
		...free.filter((i) => isTunnel(i.id, i.role)).map(option(m.m_firc_ifaces_tunnels())),
		...free.filter((i) => !isTunnel(i.id, i.role)).map(option(m.m_firc_ifaces_other())),
	];
}

/** Куда направить группу, не открывая её: один туннель или то, чему больше ничего не нужно. */
export const simpleTargets = (ctx: TargetContext): DropdownOption[] => [
	...tunnelOptions(ctx, []),
	{ value: 'block', label: m.m_firc_target_block(), group: m.m_firc_target_no_tunnel() },
	{ value: 'blackhole', label: m.m_firc_target_blackhole(), group: m.m_firc_target_no_tunnel() },
];

export interface TunnelLine {
	id: string;
	title: string;
	note: string;
	dot: StatusDotVariant;
}

const NO_PATH = ['no-interface', 'tunnel-down'];

/** `now` — часы роутера, секунды: `since` ставит он. */
function lifeOf(id: string, saved: Group, now: number): [StatusDotVariant, string] {
	// Добавлен в черновик: о нём ещё ничего не известно.
	if (!saved.enable || !tunnelsOf(saved).includes(id)) return ['muted', ''];
	const state: IfaceState | undefined = saved.interfaces?.find((i) => i.name === id);
	const active = (saved.active ?? tunnelsOf(saved)[0]) === id;
	if (state?.state === 'dead' || (active && NO_PATH.includes(saved.liveReason ?? ''))) {
		const time = state?.since ? formatDuration(Math.max(0, now - state.since)) : '';
		return ['error', time ? m.m_firc_tunnel_dead_for({ time }) : m.m_firc_live_no_interface()];
	}
	if (active) return saved.live ? ['success', m.m_firc_state_working()] : ['muted', ''];
	const word = tunnelsOf(saved)[0] === id ? m.m_firc_tunnel_answers() : m.m_firc_backup();
	return [state?.state === 'alive' ? 'success' : 'muted', word];
}

/** `ids` — из черновика, состояние — из сохранённой группы. */
export function tunnelLines(ids: string[], saved: Group, ctx: TargetContext, now: number): TunnelLine[] {
	return ids.map((id) => {
		const [dot, life] = lifeOf(id, saved, now);
		return { id, title: ifaceName(id, ctx), dot, note: [protocol(id, ctx), life].filter(Boolean).join('. ') };
	});
}
