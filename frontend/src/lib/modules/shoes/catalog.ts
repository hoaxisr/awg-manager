// Готовые наборы у shoes: списки по ссылкам и правило на них — одним действием.
import { locale } from '$lib/i18n';
import { CATALOG, coveredBy, listKey, setById } from '$lib/components/routing/sets/sets';
import type { Model, Rule, Target } from './api';
import { newRule, newTag, noTarget, putRule, saveList, type Draft } from './model';

/** Список черновика, который уже есть этот набор. */
export const listOfSet = (m: Model, url: string) => m.ruleSets.find((x) => x.format === 'srs' && listKey(x.url) === listKey(url));

/** Недостающие списки — в черновик; `tags` — списки выбранных наборов. Уже знакомый набор второй раз не добавляется. */
export function addSets(d: Draft, ids: string[], via: string | null): { draft: Draft; tags: Map<string, string> } {
	const tags = new Map<string, string>();
	for (const { id, name, url } of CATALOG) {
		if (!ids.includes(id) || coveredBy(id, ids)) continue;
		const taken = d.model.ruleSets.map((x) => x.tag);
		const tag = listOfSet(d.model, url)?.tag ?? (taken.includes(id) ? newTag('list', taken) : id);
		tags.set(id, tag);
		if (!taken.includes(tag)) d = saveList(d, { tag, title: name[locale.current], url, format: 'srs', updateInterval: '1d', via });
	}
	return { draft: d, tags };
}

/** Правило вместе с отмеченными в нём наборами, которых в черновике ещё нет: одной правкой. */
export function putRuleWithSets(d: Draft, i: number | null, rule: Rule, ids: string[]): Draft {
	if (ids.length === 0) return putRule(d, i, rule);
	const { draft, tags } = addSets(d, ids, null);
	return putRule(draft, i, { ...rule, ruleSets: [...new Set([...rule.ruleSets, ...tags.values()])] });
}

/** Списки и правила на них в конце: блокировка — своим правилом, остальное — одним. Без направления не добавляется ничего. */
export function addFromCatalog(d: Draft, ids: string[], target: Target, via: string | null): Draft {
	const { draft, tags } = addSets(d, ids, via);
	const of = (block: boolean) => [...tags].filter(([id]) => !!setById(id)?.block === block).map(([, tag]) => tag);
	const [blocked, routed] = [of(true), of(false)];
	if (routed.length > 0 && noTarget(target)) return d;
	const add = (to: Draft, ruleSets: string[], where: Target) =>
		ruleSets.length > 0 ? putRule(to, null, { ...newRule(), ruleSets, target: where }) : to;
	return add(add(draft, blocked, 'block'), routed, target);
}
