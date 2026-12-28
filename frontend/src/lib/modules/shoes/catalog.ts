// Готовые наборы сайтов: списки по ссылкам и правило на них — одним действием.
import { locale } from '$lib/i18n';
import type { Target } from './api';
import { CATALOG } from './catalog.data';
import { newRule, newTag, noTarget, putRule, saveList, twinsOf, type Draft } from './model';

export { CATALOG };

export interface CatalogItem {
	/** Он же тег списка. */
	id: string;
	name: { ru: string; en: string };
	category: 'social' | 'media' | 'ai' | 'developer' | 'cloud' | 'gaming' | 'restricted' | 'ads';
	/** Имя значка (`EntityIcon`). */
	icon: string;
	notice?: { ru: string; en: string };
	/** Наборы, которые целиком входят в этот. */
	covers?: string[];
	url: string;
	/** Набор блокируют, а не направляют в туннель. */
	block?: boolean;
}

/** Набор, в который этот уже входит, — из выбранных. */
export function coveredBy(id: string, ids: string[]): CatalogItem | undefined {
	return CATALOG.find((x) => ids.includes(x.id) && x.covers?.includes(id));
}

export const isBlocked = (id: string) => CATALOG.some((x) => x.id === id && x.block);

/** Недостающие списки — в черновик; `tags` — списки выбранных наборов. Уже знакомый адрес второй раз не добавляется. */
export function addSets(d: Draft, ids: string[], via: string | null): { draft: Draft; tags: Map<string, string> } {
	const tags = new Map<string, string>();
	for (const { id, name, url } of CATALOG) {
		if (!ids.includes(id) || coveredBy(id, ids)) continue;
		const taken = d.model.ruleSets.map((x) => x.tag);
		const tag = twinsOf(d.model, url, 'srs')[0]?.tag ?? (taken.includes(id) ? newTag('list', taken) : id);
		tags.set(id, tag);
		if (!taken.includes(tag)) d = saveList(d, { tag, title: name[locale.current], url, format: 'srs', updateInterval: '1d', via });
	}
	return { draft: d, tags };
}

/** Списки и правила на них в конце: блокировка — своим правилом, остальное — одним. Без направления не добавляется ничего. */
export function addFromCatalog(d: Draft, ids: string[], target: Target, via: string | null): Draft {
	const { draft, tags } = addSets(d, ids, via);
	const of = (block: boolean) => [...tags].filter(([id]) => isBlocked(id) === block).map(([, tag]) => tag);
	const [blocked, routed] = [of(true), of(false)];
	if (routed.length > 0 && noTarget(target)) return d;
	const add = (to: Draft, ruleSets: string[], where: Target) =>
		ruleSets.length > 0 ? putRule(to, null, { ...newRule(), ruleSets, target: where }) : to;
	return add(add(draft, blocked, 'block'), routed, target);
}
