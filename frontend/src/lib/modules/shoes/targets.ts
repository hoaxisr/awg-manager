// Прокси рядом с туннелями: один список «куда можно отправить», где прокси — запись с ключом участника
// (`memberKey`), а выключенный — `enabled: false`.
import { m } from '$lib/i18n';
import type { CoreTunnel, Model, Target } from './api';
import { memberKey, memberOf, noTarget, proxyOf } from './model';
import type { Proxy } from './proxy/api';
import { titleOf, tunnelIds } from './view';

/** `null`, пока не получен любой из двух списков: по половине не сказать, что чего-то нет. */
export function withProxies(tunnels: CoreTunnel[] | null, proxies: Proxy[] | null): CoreTunnel[] | null {
	if (!tunnels || !proxies) return null;
	return [
		...tunnels,
		...proxies.map((p): CoreTunnel => ({ id: memberKey({ proxy: p.id }), name: p.title, enabled: p.enabled, state: 'running' })),
	];
}

export const targetKey = (t: Target): string => {
	if (typeof t === 'string') return t;
	if (noTarget(t)) return '';
	return 'group' in t ? `group:${t.group}` : `tunnel:${memberKey(t)}`;
};

export interface Choice {
	target: Target;
	kind: 'direct' | 'block' | 'group' | 'tunnel' | 'proxy';
	/** Тег группы или ключ участника (`memberKey`). */
	id: string;
	/** Заголовок раздела; одинаковые стоят подряд. */
	section?: string;
}

/** Куда можно отправить. Выбранный туннель или прокси остаётся среди вариантов, даже если удалён. */
export function targetChoices(model: Model, tunnels: CoreTunnel[] | null, target: Target): Choice[] {
	const own = typeof target === 'object' && !('group' in target) && !noTarget(target) ? [memberKey(target)] : [];
	const ids = tunnelIds(model, tunnels, own);
	return [
		{ target: 'direct', kind: 'direct', id: 'direct' },
		{ target: 'block', kind: 'block', id: 'block' },
		...model.groups.map((g): Choice => ({ target: { group: g.tag }, kind: 'group', id: g.tag, section: m.m_shoes_target_groups() })),
		// Разделы идут подряд: сначала туннели, потом прокси.
		...[false, true].flatMap((proxies) =>
			ids
				.filter((id) => (proxyOf(id) !== null) === proxies)
				.map((id): Choice => ({
					target: memberOf(id),
					kind: proxies ? 'proxy' : 'tunnel',
					id,
					section: proxies ? m.m_shoes_target_proxies() : m.m_shoes_target_tunnels(),
				})),
		),
	];
}

export function choiceName(c: Choice, model: Model): string | undefined {
	if (c.kind === 'direct') return m.m_shoes_target_direct();
	if (c.kind === 'block') return m.m_shoes_target_block();
	if (c.kind === 'group') return titleOf(model.groups.find((g) => g.tag === c.id) ?? { tag: c.id });
}
