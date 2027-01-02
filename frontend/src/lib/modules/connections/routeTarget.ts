// «Добавить в маршрут»: куда можно добавить у каждого компонента маршрутизации и как это записать.
// Чужой модуль не импортируется (MODULES.md §6): его ручки зовутся отсюда, общее лежит в `components/routing`.
import { ApiError, apiFor, coreFetch } from '$lib/api/core';
import { destinations, titleOf, type Rule, type Target as Way } from '$lib/components/routing/shoesRule';
import { m } from '$lib/i18n';
import { cidrOf } from '$lib/utils/cidr';
import { failure } from '$lib/utils/failure';

export type Engine = 'firc' | 'shoes';
/** Сайт с поддоменами или один адрес. */
export type What = { site: string } | { address: string };

export interface Place {
	value: string;
	label: string;
	note?: string;
	side?: string;
	disabled?: boolean;
}

/** `off` — правило записано, а в силу вступит после включения; `offRule` — оно в группе есть, но выключено. */
export type Added = 'on' | 'off' | 'offRule';

export interface Target {
	/** `null` — прочитать их нельзя: маршрутизация выключена. */
	places: Place[] | null;
	add(where: string, what: What): Promise<Added>;
	/** Почему не вышло. */
	reason(e: unknown): string;
}

interface FircRule {
	type: string;
	rule: string;
	enable: boolean;
	proto?: string;
	ports?: string;
}
interface FircGroup {
	id: string;
	name: string;
	interface: string | string[];
	rules?: FircRule[];
}

async function firc(): Promise<Target> {
	const api = apiFor('firc');
	const groupsOf = (rules: boolean) =>
		api.get<{ groups: FircGroup[] }>(`/v1/groups${rules ? '?with_rules=true' : ''}`).then((r) => r.groups);
	const reason = (e: unknown) => failure(e).reason;
	const status = await api.get<{ owner: 'user' | 'awgm'; running: boolean }>('/status');
	// Выключенный FIRC не отвечает: ни прочитать группы, ни добавить.
	if (status.owner === 'awgm' && !status.running) return { places: null, add: async () => 'off', reason };
	// Свои ответы DNS — не маршрут.
	const groups = (await groupsOf(false)).filter((g) => !['dns', 'hosts'].includes(String(g.interface)));
	return {
		places: groups.map((g) => ({ value: g.id, label: g.name })),
		reason,
		async add(where, what) {
			const type = 'site' in what ? 'namespace' : what.address.includes(':') ? 'subnet6' : 'subnet';
			const value = 'site' in what ? what.site : cidrOf(what.address);
			// Повтор fircd принимает молча — сверяем сами, по свежим правилам.
			const has = (await groupsOf(true))
				.find((g) => g.id === where)
				?.rules?.find((r) => r.type === type && r.rule.toLowerCase() === value.toLowerCase() && !r.proto && !r.ports);
			if (has) return has.enable ? 'on' : 'offRule';
			await api.post(`/v1/groups/${where}/rules?save=true`, { type, rule: value, enable: true });
			return 'on';
		},
	};
}

interface Model {
	rules: Rule[];
	ruleSets: { tag: string; title?: string }[];
	groups: { tag: string; title?: string }[];
}
type Named = { id: string; name: string };

/** Столько назначений называют правило без названия. */
const SHOWN = 3;

async function shoes(): Promise<Target> {
	const api = apiFor('shoes');
	const [model, state, tunnels, ifaces, proxies] = await Promise.all([
		api.get<Model>('/model'),
		api.get<{ right: { held: boolean } }>('/state'),
		coreFetch<Named[]>('/api/tunnels'),
		api.get<Named[]>('/ifaces'),
		api.get<{ id: string; title: string }[]>('/proxies'),
	]);
	const off = !state.right.held;

	function wayName(way: Way): string {
		if (way === 'direct') return m.m_shoes_target_direct();
		if (way === 'block') return m.m_shoes_target_block();
		if ('group' in way) return titleOf(model.groups.find((g) => g.tag === way.group) ?? { tag: way.group });
		if ('proxy' in way) return proxies.find((p) => p.id === way.proxy)?.title ?? way.proxy;
		const [list, id] = 'tunnel' in way ? [tunnels, way.tunnel] : [ifaces, way.iface];
		return list.find((x) => x.id === id)?.name ?? id;
	}

	function place(rule: Rule, i: number): Place {
		const to = destinations(rule, model.ruleSets);
		const conditions = [rule.quic && to.length && m.m_shoes_mark_quic(), rule.sources.length && m.m_shoes_mark_sources()];
		return {
			value: String(i),
			label: rule.title ?? (to[0]?.values.slice(0, SHOWN).join(', ') || m.m_shoes_rule_all_quic()),
			// Без назначений правило берёт всё: ещё одно его только сузит.
			note: to.length ? conditions.filter(Boolean).join(' · ') : m.m_connections_route_takes_all(),
			side: `→ ${wayName(rule.target)}`,
			disabled: to.length === 0,
		};
	}

	const CODES: Record<string, () => string> = {
		'shoes.rules_changed': m.m_connections_route_changed,
		'shoes.rule_takes_all': m.m_connections_route_takes_all,
	};
	return {
		places: model.rules.map(place),
		reason: (e) => (e instanceof ApiError && CODES[e.code]?.()) || failure(e).reason,
		async add(where, what) {
			const index = Number(where);
			const value = 'site' in what ? { domainSuffix: what.site } : { ipCidr: cidrOf(what.address) };
			await api.post('/model/rule-match', { index, expected: model.rules[index], ...value });
			return off ? 'off' : 'on';
		},
	};
}

export const routeTarget = (engine: Engine): Promise<Target> => (engine === 'firc' ? firc() : shoes());
