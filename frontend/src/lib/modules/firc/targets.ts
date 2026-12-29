// Цель группы словами: куда идёт, точка состояния и что не так.
import { m } from '$lib/i18n';
import type { RouteTarget } from '$lib/components/routing/routeRows';
import type { Tunnel as CoreTunnel } from '$lib/api/tunnels';
import type { Group, Iface, Tunnel, TunnelState } from './groupTypes';

export interface TargetContext {
	interfaces: Iface[];
	tunnels: Tunnel[];
	states: TunnelState[];
	/** Туннели панели: их имена понятнее описаний интерфейсов. */
	coreTunnels: Pick<CoreTunnel, 'name' | 'link'>[];
}

export function ifaceName(id: string, ctx: TargetContext): string {
	const iface = ctx.interfaces.find((i) => i.id === id);
	return (
		ctx.tunnels.find((t) => t.device === id)?.description ||
		ctx.coreTunnels.find((t) => t.link?.kernel === id)?.name ||
		iface?.name ||
		iface?.ndmsName ||
		id
	);
}

export const BLOCK_NOTES = { null: m.m_firc_block_null, nxdomain: m.m_firc_block_nxdomain, refused: m.m_firc_block_refused };

export const BROKEN: Partial<Record<NonNullable<Group['liveReason']>, { dot: 'warning' | 'error'; note: () => string }>> = {
	'no-interface': { dot: 'error', note: m.m_firc_live_no_interface },
	'tunnel-down': { dot: 'error', note: m.m_firc_live_no_interface },
	'dns-down': { dot: 'error', note: m.m_firc_live_dns_down },
	'not-enabled': { dot: 'error', note: m.m_firc_live_not_enabled },
	'not-written': { dot: 'warning', note: m.m_firc_live_not_written },
};

function proxyNote(tunnel: Tunnel, ctx: TargetContext): string {
	const state = ctx.states.find((s) => s.id === tunnel.id);
	const total = state?.nodes?.length ?? 0;
	if (tunnel.desync) return m.m_firc_kind_desync();
	if (!total) return m.m_firc_proxy_note();
	return m.m_firc_proxy_nodes({ count: state?.active?.length ?? 0, total });
}

export function targetOf(group: Group, ctx: TargetContext): RouteTarget {
	const ids = [group.interface].flat();
	const [first] = ids;
	const off = !group.enable;
	const answer = (icon: string, title: string, note: string): RouteTarget => ({
		icon,
		title,
		note: off ? m.m_firc_group_off() : note,
	});
	if (first === 'block') return answer('ban', m.m_firc_target_block(), BLOCK_NOTES[group.block ?? 'null']());
	if (first === 'hosts') return answer('home', m.m_firc_target_hosts(), '');
	if (first === 'dns') return answer('globe', m.m_firc_target_dns(), '');
	if (first === 'blackhole') return answer('ban', m.m_firc_target_blackhole(), '');

	const active = group.active ?? first;
	if (off) return { dot: 'muted', title: ifaceName(first, ctx), note: m.m_firc_group_off() };
	const title = ifaceName(active, ctx);
	const broken = group.liveReason && BROKEN[group.liveReason];
	if (broken) return { dot: broken.dot, title, note: broken.note(), warn: true };
	if (active !== first) {
		const dead = group.interfaces?.find((i) => i.name === first)?.state === 'dead';
		const note = dead ? m.m_firc_backup_dead({ name: ifaceName(first, ctx) }) : m.m_firc_backup();
		return { dot: 'warning', title, note, warn: true };
	}
	const dot = group.live ? 'success' : 'muted';
	const tunnel = ctx.tunnels.find((t) => t.device === active);
	if (tunnel) return { dot, title, note: proxyNote(tunnel, ctx) };
	const rest = ids.slice(1).map((id) => ifaceName(id, ctx));
	return { dot, title, note: rest.length ? m.m_firc_backups({ names: rest.join(', ') }) : undefined };
}
