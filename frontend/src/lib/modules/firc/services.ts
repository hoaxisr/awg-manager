// Готовые списки по именам: сервисы плитками и любой набор из каталога роутера (`GET /groups/list/catalog`).
import { isIcon } from '$lib/components/ui/entityIcons';
import { m } from '$lib/i18n';
import { locale } from '$lib/i18n/locale.svelte';
import { newId } from './groupEdit';
import type { Catalog, GroupList } from './groupTypes';

interface Service {
	id: string;
	icon: string;
	title: () => string;
	/** Где брать: первое, что есть в каталоге роутера, — `[источник, имя набора]`. */
	from: [string, string][];
}

/** У `hoaxisr` наборы вместе с адресами подсетей, поэтому он первый. */
const both = (name: string, sagernet = name): [string, string][] => [['hoaxisr', name], ['sagernet', sagernet]];
const service = (id: string, title: string | (() => string), from = both(id), icon = id): Service => ({
	id,
	icon,
	title: typeof title === 'string' ? () => title : title,
	from,
});

const SERVICES: Service[] = [
	service('youtube', 'YouTube'),
	service('instagram', 'Instagram'),
	service('telegram', 'Telegram'),
	service('discord', 'Discord', [['hoaxisr', 'discord-full'], ['sagernet', 'discord']]),
	service('openai', 'ChatGPT'),
	service('anthropic', 'Claude', both('claude', 'anthropic')),
	service('netflix', 'Netflix'),
	service('spotify', 'Spotify'),
	service('x', 'X', [...both('x'), ['sagernet', 'twitter']]),
	service('facebook', 'Facebook'),
	service('blocked', () => m.m_firc_service_blocked(), [['hoaxisr', 'rkn']], 'lock'),
	service('ads', () => m.m_firc_service_ads(), [['sagernet', 'category-ads-all']], 'ban'),
];

/** Чей это набор, по имени файла. */
export const serviceOfName = (name: string): Service | undefined =>
	SERVICES.find((s) => s.from.some(([, n]) => n === name));

export interface ServiceItem {
	/** Сервис или `источник/набор`. */
	id: string;
	icon: string;
	title: string;
	url: string;
}

function urlOf(catalog: Catalog, source: string, name: string): string | undefined {
	const found = catalog.sources.find((s) => s.id === source);
	return found?.names.includes(name) ? found.url.replace('{}', () => name) : undefined;
}

/** Только то, что есть в каталоге роутера. */
export function available(catalog: Catalog): ServiceItem[] {
	return SERVICES.flatMap((s) => {
		const url = s.from.map(([source, name]) => urlOf(catalog, source, name)).find(Boolean);
		return url ? [{ id: s.id, icon: s.icon, title: s.title(), url }] : [];
	});
}

/** Все наборы каталога — их находят только поиском. */
export function everything(catalog: Catalog): ServiceItem[] {
	return catalog.sources.flatMap((s) =>
		s.names.map((name) => ({
			id: `${s.id}/${name}`,
			icon: serviceOfName(name)?.icon ?? (isIcon(name) ? name : 'file'),
			title: `${name} · ${s.id}`,
			url: s.url.replace('{}', () => name),
		})),
	);
}

/** Новые списки для выбранного; два выбора с одним адресом — один список. */
export function listsFor(ids: string[], catalog: Catalog): GroupList[] {
	const all = [...available(catalog), ...everything(catalog)];
	const urls = new Set(ids.flatMap((id) => all.find((x) => x.id === id)?.url ?? []));
	return [...urls].map(newList);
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
	const names = ids.map((id) => SERVICES.find((s) => s.id === id)?.title() ?? id.slice(id.indexOf('/') + 1));
	return new Intl.ListFormat(locale.current, { type: 'conjunction' }).format(names);
}
