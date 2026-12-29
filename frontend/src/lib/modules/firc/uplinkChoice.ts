// Через что туннель идёт к серверам (и через что качать подписку): выбор из интерфейсов и туннелей.
import type { DropdownOption } from '$lib/components/ui';
import { m } from '$lib/i18n';
import { ifaceName, type TargetContext } from './targets';
import type { TunnelConfig } from './tunnelTypes';

type Uplink = NonNullable<TunnelConfig['uplink']>;

export const uplinkValue = (u: Uplink | undefined) => (!u || u.kind === 'auto' ? 'auto' : `${u.kind}:${u.ref ?? ''}`);

export function parseUplink(value: string): Uplink {
	const at = value.indexOf(':');
	const kind = value.slice(0, at);
	return at > 0 && (kind === 'iface' || kind === 'tunnel') ? { kind, ref: value.slice(at + 1) } : { kind: 'auto' };
}

/** Замкнуло бы круг: `target` сам идёт через `self`. */
export function loops(tunnels: TunnelConfig[], self: string, target: string): boolean {
	const seen = new Set<string>();
	for (let cur: string | undefined = target; cur !== undefined && !seen.has(cur); ) {
		if (cur === self) return true;
		seen.add(cur);
		const u: Uplink | undefined = tunnels.find((t) => t.id === cur)?.uplink;
		cur = u?.kind === 'tunnel' ? u.ref : undefined;
	}
	return false;
}

/** Не интерфейсы: то, куда направляют группы. */
const SYNTHETIC = ['block', 'blackhole', 'dns', 'hosts'];

export function ifaceOptions(ctx: TargetContext): { id: string; label: string }[] {
	const devices = new Set(ctx.tunnels.map((t) => t.device));
	return ctx.interfaces
		.filter((i) => !SYNTHETIC.includes(i.id) && !devices.has(i.id))
		.map((i) => ({ id: i.id, label: ifaceName(i.id, ctx) }));
}

/** Выбранный, которого на роутере нет, из списка не пропадает. */
export function keep(options: DropdownOption[], saved: string): DropdownOption[] {
	return saved && !options.some((o) => o.value === saved)
		? [...options, { value: saved, label: saved.replace(/^(iface|tunnel):/, ''), description: m.m_proxy_uplink_gone() }]
		: options;
}

const nameOf = (t: { description: string; device: string }) => t.description || t.device;

export function uplinkOptions(self: TunnelConfig, tunnels: TunnelConfig[], ctx: TargetContext): DropdownOption[] {
	const options: DropdownOption[] = [
		{ value: 'auto', label: m.m_proxy_uplink_auto() },
		...ifaceOptions(ctx).map((i) => ({ value: `iface:${i.id}`, label: i.label })),
		...tunnels
			.filter((t) => t.id !== self.id && !t.desync && !loops(tunnels, self.id, t.id))
			.map((t) => ({ value: `tunnel:${t.id}`, label: m.m_firc_uplink_tunnel({ name: nameOf(t) }) })),
	];
	return keep(options, uplinkValue(self.uplink));
}

/** Через что качать подписку: `fircd` берёт id туннеля или `iface:<имя>`; пусто — как сам туннель. */
export function fetchViaOptions(saved: string, tunnels: TunnelConfig[], ctx: TargetContext): DropdownOption[] {
	const options: DropdownOption[] = [
		{ value: '', label: m.m_firc_fetch_same() },
		...tunnels.map((t) => ({ value: t.id, label: m.m_firc_uplink_tunnel({ name: nameOf(t) }) })),
		...ifaceOptions(ctx).map((i) => ({ value: `iface:${i.id}`, label: i.label })),
	];
	return keep(options, saved);
}
