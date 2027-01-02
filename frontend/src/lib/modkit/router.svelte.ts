// Страницы компонента по адресам: то, чем в панели занят SvelteKit.
import type { Component } from 'svelte';

/** Адрес, как имя каталога маршрута (`/engine/firc/groups/[id]`), → страница. */
export type Routes = Record<string, () => Promise<{ default: Component }>>;

/** Форма `page` SvelteKit — то, что из неё читают страницы. */
export interface Place {
	url: URL;
	/** `null` — адрес не этого компонента. */
	route: { id: string | null };
	params: Record<string, string>;
}

let routes: Routes = {};
const listeners = new Set<(place: Place) => void>();

export function locate(url: URL): Place {
	const parts = url.pathname.replace(/\/$/, '').split('/');
	for (const id of Object.keys(routes)) {
		const pattern = id.split('/');
		if (pattern.length !== parts.length) continue;
		const params: Record<string, string> = {};
		const fits = pattern.every((want, i) => {
			const name = /^\[(.+)\]$/.exec(want)?.[1];
			if (!name) return want === parts[i];
			params[name] = decodeURIComponent(parts[i]);
			return params[name] !== '';
		});
		if (fits) return { url, route: { id }, params };
	}
	return { url, route: { id: null }, params: {} };
}

class Router {
	place = $state.raw<Place>(locate(new URL('http://closed/')));
	/** `undefined` — по этому адресу страницы нет. */
	Page = $state.raw<Component>();
	#asked = 0;

	/** Прежняя страница остаётся, пока новая не загрузится. */
	async open(url: URL): Promise<void> {
		const mine = ++this.#asked;
		const place = locate(url);
		const Page = place.route.id === null ? undefined : (await routes[place.route.id]()).default;
		if (mine !== this.#asked) return;
		this.Page = Page;
		this.place = place;
		for (const fn of listeners) fn(place);
	}
}

export const router = new Router();

export function useRoutes(next: Routes): void {
	routes = next;
}

/** Зовёт `fn` после каждого перехода. Возвращает отписку. */
export function onPlace(fn: (place: Place) => void): () => void {
	listeners.add(fn);
	return () => listeners.delete(fn);
}
