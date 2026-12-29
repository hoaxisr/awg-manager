// «Подключение» обхода: откуда он выходит в интернет и куда идёт то, что открыть не удалось.
import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import { fallbackName } from './tunnelCards';
import type { TargetContext } from './targets';
import type { TunnelConfig } from './tunnelTypes';
import { ifaceOptions, keep, uplinkValue } from './uplinkChoice';

/** Интерфейсы роутера, провайдер — первым. */
function ways(ctx: TargetContext): { value: string; label: string }[] {
	const wan = new Set(ctx.interfaces.filter((i) => i.role === 'wan').map((i) => i.id));
	return ifaceOptions(ctx)
		.sort((a, b) => Number(wan.has(b.id)) - Number(wan.has(a.id)))
		.map(({ id, label }) => ({ value: `iface:${id}`, label }));
}

/** Без `tunnel:` — обход выходит только в интерфейс роутера. */
export function uplinkOptions(t: TunnelConfig, ctx: TargetContext): DropdownOption[] {
	return keep([{ value: 'auto', label: m.m_proxy_uplink_auto() }, ...ways(ctx)], uplinkValue(t.uplink));
}

export function fallbackOptions(t: TunnelConfig, ctx: TargetContext): DropdownOption[] {
	const tunnels = ctx.tunnels.filter((x) => !x.desync).map((x) => ({ value: x.id, label: fallbackName(x.id, ctx) }));
	const rest = ways(ctx).filter((o) => o.value !== uplinkValue(t.uplink));
	return keep([{ value: '', label: m.m_firc_fallback_none() }, ...tunnels, ...rest], t.desyncFallback ?? '');
}
