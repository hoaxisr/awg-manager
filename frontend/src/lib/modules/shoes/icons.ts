// Значки списков и правил: какой подходит сам.
import type { ExtraIcon } from '$lib/components/routing/iconChoices';
import { CATALOG, setOfUrl } from '$lib/components/routing/sets/sets';
import { brandIcons } from '$lib/components/ui/brandIcons.gen';
import type { Model, Rule } from './api';

/** Сервисы готовых наборов — для поиска по значкам. */
export const SET_ICONS: ExtraIcon[] = CATALOG.filter(
	(x, i) => Object.hasOwn(brandIcons, x.icon) && CATALOG.findIndex((y) => y.icon === x.icon) === i,
).map((x) => ({ id: x.icon, names: [x.name.en, x.name.ru] }));

/** Значок списка: у готового набора, узнанного по адресу, — свой. */
export const listIcon = (url: string): string => setOfUrl(url)?.icon ?? 'file';

/** Столько значков помещается в строке правила. */
const SHOWN = 3;

/** Значки правила: его списков, а без них — общий. */
export function ruleIcons({ target, ruleSets }: Rule, { ruleSets: lists }: Model): string[] {
	if (target === 'block') return ['ban'];
	const icons = ruleSets.flatMap((tag) => lists.find((x) => x.tag === tag) ?? []).map((x) => listIcon(x.url));
	return icons.length === 0 ? ['globe'] : [...new Set(icons)].slice(0, SHOWN);
}
