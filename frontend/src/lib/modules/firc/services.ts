// Что FIRC добавляет в группу: готовые наборы и любой набор из каталога роутера (`GET /groups/list/catalog`).
import type { Tile } from '$lib/components/routing/ServiceTiles.svelte';
import { coveredBy, listKey, setById, setOfUrl } from '$lib/components/routing/sets/sets';
import { m } from '$lib/i18n';
import { locale } from '$lib/i18n/locale.svelte';
import { newId } from './groupEdit';
import type { Catalog, GroupList } from './groupTypes';
import { iconOfName } from './listIcons';

export interface CatalogEntry extends Tile {
	url: string;
}

/** Наборы каталога, которых нет среди готовых, — их находят только поиском. */
export function everything(catalog: Catalog): CatalogEntry[] {
	return catalog.sources.flatMap((s) =>
		s.names.flatMap((name) => {
			const url = s.url.replace('{}', () => name);
			if (setOfUrl(url)) return [];
			const group = m.m_sets_from_catalog();
			return { id: `${s.id}/${name}`, icon: iconOfName(name) ?? 'file', title: `${name} · ${s.id}`, group, url };
		}),
	);
}

/** Новые списки для выбранного; вошедшее в выбранный набор отдельно не берётся, один набор — один список. */
export function listsFor(ids: string[], catalog: Catalog | null): GroupList[] {
	const extra = catalog ? everything(catalog) : [];
	const urls = ids.flatMap((id) => (coveredBy(id, ids) ? [] : (setById(id)?.url ?? extra.find((x) => x.id === id)?.url ?? [])));
	return [...new Map(urls.map((url) => [listKey(url), url])).values()].map(newList);
}

/** Как часто `fircd` обновляет список, когда его об этом не просят. */
export const newList = (url: string): GroupList => ({ id: newId(), url, interval: 86400, fetchVia: 'wan' });

/** Адрес своего списка: `fircd` берёт только http и https с сервером. */
export function readListUrl(text: string): string | null {
	const url = text.trim();
	return /^https?:\/\/[^/\s?#]+\S*$/i.test(url) ? url : null;
}

/** «Netflix и Spotify». */
export function titleFor(ids: string[]): string {
	const names = ids.filter((id) => !coveredBy(id, ids)).map((id) => setById(id)?.name[locale.current] ?? id.slice(id.indexOf('/') + 1));
	return new Intl.ListFormat(locale.current, { type: 'conjunction' }).format(names);
}
