// «Подключение» обхода: откуда он выходит в интернет и куда идёт то, что открыть не удалось.
import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import type { Iface } from './groupTypes';
import type { Bypass } from './desyncTypes';
import { ifaceName, type TargetContext } from './targets';

/** Интерфейсы, через которые можно выйти: без «блокировать»/«DNS» и без устройств самих прокси. */
function ways(ctx: TargetContext, self: Bypass): Iface[] {
	const own = new Set(ctx.tunnels.map((t) => t.device));
	const synthetic = ['block', 'hosts', 'dns', 'blackhole'];
	return ctx.interfaces
		.filter((i) => !synthetic.includes(i.id) && !own.has(i.id) && i.id !== self.device)
		.sort((a, b) => Number(b.role === 'wan') - Number(a.role === 'wan'));
}

const iface = (ctx: TargetContext) => (i: Iface) => ({ value: `iface:${i.id}`, label: ifaceName(i.id, ctx) });

/** Записанное, которого на роутере нет, остаётся в списке: иначе поле показало бы не то, что записано. */
function keep(options: DropdownOption[], saved: string): DropdownOption[] {
	if (options.some((o) => o.value === saved)) return options;
	return [...options, { value: saved, label: saved.replace(/^iface:/, ''), description: m.m_firc_way_gone_iface() }];
}

export const uplinkValue = (t: Bypass) => (t.uplink?.kind === 'iface' ? `iface:${t.uplink.ref}` : 'auto');

export const uplinkOf = (value: string) =>
	value === 'auto' ? { kind: 'auto' as const, ref: '' } : { kind: 'iface' as const, ref: value.slice('iface:'.length) };

export function uplinkOptions(t: Bypass, ctx: TargetContext): DropdownOption[] {
	return keep([{ value: 'auto', label: m.m_firc_uplink_auto() }, ...ways(ctx, t).map(iface(ctx))], uplinkValue(t));
}

export function fallbackOptions(t: Bypass, ctx: TargetContext): DropdownOption[] {
	const tunnels = ctx.tunnels.filter((x) => !x.desync).map((x) => ({ value: x.id, label: x.description || x.device }));
	const out = t.uplink?.kind === 'iface' ? t.uplink.ref : '';
	const rest = ways(ctx, t).filter((i) => i.id !== out);
	return keep([{ value: '', label: m.m_firc_fallback_none() }, ...tunnels, ...rest.map(iface(ctx))], t.desyncFallback ?? '');
}

/** Название запасного пути для строк памяти. */
export const fallbackName = (t: Bypass, ctx: TargetContext): string | undefined =>
	t.desyncFallback ? fallbackOptions(t, ctx).find((o) => o.value === t.desyncFallback)?.label : undefined;
