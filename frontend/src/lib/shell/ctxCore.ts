// Члены ctx, которые дают странице компонента ядро и адрес всей панели (MODULES.md §6).
import { goto } from '$app/navigation';
import { client, coreFetch } from '$lib/api/core';
import { CORE_RESOURCE_KEYS } from '$lib/stores/storeRegistry';

/** Потоки ядра, доступные страницам: связь восстановлена, проверки туннелей, замер скорости. */
const CORE_STREAMS = ['connected', 'pingcheck', 'speedtest'];

/** API ядра; пути полные — `/api/…`. */
export const coreApi = client(coreFetch, (path) => {
	if (!path.startsWith('/api/')) throw new TypeError(`path "${path}" must start with "/api/"`);
	return path;
});

export interface GoOptions {
	/** Заменить запись истории, а не добавить. */
	replaceState?: boolean;
	/** Не прокручивать к началу страницы. */
	noScroll?: boolean;
	/** Не уводить фокус. */
	keepFocus?: boolean;
}

/** Переход на адрес панели; `?a=b` — от текущего. Наружу — отказ. */
export function goInPanel(href: string, { replaceState, noScroll, keepFocus }: GoOptions = {}): Promise<void> {
	const url = new URL(href, location.href);
	if (url.origin !== location.origin) throw new TypeError(`go: "${href}" is not a panel address`);
	return goto(url, { replaceState, noScroll, keepFocus });
}

/** Ключ подписки: свой `<имя>.…` или ядра; чужого компонента — отказ. */
export function readableKey(name: string, key: string, kind: 'resource' | 'stream'): string {
	const core: readonly string[] = kind === 'resource' ? CORE_RESOURCE_KEYS : CORE_STREAMS;
	if (!key.startsWith(`${name}.`) && !core.includes(key)) throw new TypeError(`key "${key}" must start with "${name}." or be a core ${kind}`);
	return key;
}

/** Переход, который вот-вот начнётся; `cancel` его отменяет. */
export interface Leaving {
	/** Куда; `null` — вкладку закрывают: `cancel` вызовет вопрос браузера. */
	to: URL | null;
	/** Шаг по истории у «Назад» и «Вперёд»: отменённый повторяет `history.go(delta)`. */
	delta?: number;
	/** Документ сменится: адрес вне панели. */
	unload: boolean;
	cancel(): void;
}
