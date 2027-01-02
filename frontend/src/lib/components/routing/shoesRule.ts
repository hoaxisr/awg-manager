// Правило Shoes, как его отдаёт модуль, и разбор его назначений: нужен странице маршрутизации, «Автосписку» и «Соединениям».
import { m } from '$lib/i18n';

/** Участник группы; `iface` — подключение роутера, id его интерфейса (B89). */
export type Member = { tunnel: string } | { iface: string } | { proxy: string };

export type Target = 'direct' | 'block' | Member | { group: string };

export interface Rule {
	/** Название, которое дал пользователь; без него правило называется по содержимому. */
	title?: string;
	/** Условие по устройству: страница его не предлагает, но сохраняет. */
	sources: string[];
	/** Точные имена, без поддоменов. */
	domains: string[];
	domainSuffixes: string[];
	ipCidrs: string[];
	/** Теги `Model.ruleSets`. */
	ruleSets: string[];
	/** Сайты компонента «Автосписок»; такое правило одно (B107). */
	autolist?: boolean;
	quic: boolean;
	target: Target;
}

/** Правило автосписка: модуль держит не больше одного. */
export const autolistRule = (rules: Rule[]): Rule | undefined => rules.find((r) => r.autolist);

export const titleOf = (x: { tag: string; title?: string }): string => x.title || x.tag;

/** Назначения правила по видам, в порядке строки правила; пустых видов нет. `sets` — списки модели. */
export function destinations(r: Rule, sets: { tag: string; title?: string }[]) {
	const lists = r.ruleSets.map((tag) => titleOf(sets.find((x) => x.tag === tag) ?? { tag }));
	return [
		{ kind: 'autolist' as const, values: r.autolist ? [m.m_shoes_rule_autolist()] : [] },
		{ kind: 'lists' as const, values: lists },
		{ kind: 'sites' as const, values: [...r.domainSuffixes, ...r.domains] },
		{ kind: 'nets' as const, values: r.ipCidrs },
	].filter((c) => c.values.length > 0);
}
