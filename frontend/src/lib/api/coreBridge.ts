// ПЕРЕХОДНОЕ: мост страниц модулей к ядру 3.0, пока оболочка живёт на API 2.x. Удаляется планом
// оболочки (panel.md B29): тогда `/api` целиком — ядро. Работает только в `npm run dev` с VITE_CORE_TARGET.
import type { ResourceInvalidatedEvent } from '$lib/api/events';
import { MODULE_RESOURCE_KEYS } from '$lib/modules/resources';
import { coreAuth } from '$lib/stores/coreAuth';
import { invalidateResource } from '$lib/stores/storeRegistry';

// В сборке правила `/_core/` нет: флаг, забытый в `.env`, её не касается.
const bridged = () => import.meta.env.DEV && Boolean(import.meta.env.VITE_CORE_TARGET);

/** Адрес ручки ядра: те же пути `/api/…` у панели 2.x — другие ручки. */
export function corePath(path: string): string {
	return bridged() ? `/_core${path}` : path;
}

let stream: EventSource | null = null;
const streamListeners = new Map<string, Set<(data: unknown) => void>>();

function forward(es: EventSource, name: string) {
	es.addEventListener(name, (e: MessageEvent<string>) => {
		const data: unknown = JSON.parse(e.data);
		for (const fn of streamListeners.get(name) ?? []) fn(data);
	});
}

/** Именованный поток данных ядра (`modules:progress`), и через переподключения. Возвращает отписку. */
export function onCoreStream(name: string, fn: (data: unknown) => void): () => void {
	let fns = streamListeners.get(name);
	if (!fns) {
		fns = new Set();
		streamListeners.set(name, fns);
		// Новые потоки берут имена при открытии, уже открытому имя добавляется здесь.
		if (stream) forward(stream, name);
	}
	fns.add(fn);
	return () => {
		fns.delete(fn);
	};
}

/**
 * Поток событий ядра. Возвращает остановку.
 *
 * Без входа ядро отвечает 401, а отказ закрывает EventSource насовсем, поэтому поток живёт, пока
 * coreAuth числит вход. Обрыв переподключает сам EventSource; закрытый отказом открывает заново
 * следующее известие о входе — форма входа или открытие страницы модуля.
 */
export function startCoreEvents(
	{ source }: { source(url: string): EventSource } = { source: (url) => new EventSource(url) },
): () => void {
	if (!bridged()) return () => {};

	// На все потоки моста: пропущенное между выходом и новым входом тоже надо догнать.
	let wasConnected = false;

	function open(): EventSource {
		const es = source(corePath('/api/events'));
		es.addEventListener('connected', () => {
			if (wasConnected) {
				for (const key of ['tunnels', 'modules', 'ports', 'publications', 'settings', ...MODULE_RESOURCE_KEYS]) invalidateResource(key, 'reconnected');
			}
			wasConnected = true;
		});
		es.addEventListener('resource:invalidated', (e: MessageEvent<string>) => {
			const { resource, reason } = JSON.parse(e.data) as ResourceInvalidatedEvent;
			invalidateResource(resource, reason);
		});
		for (const name of streamListeners.keys()) forward(es, name);
		return es;
	}

	function close() {
		stream?.close();
		stream = null;
	}

	const unsubscribe = coreAuth.subscribe(({ authenticated }) => {
		if (!authenticated) close();
		else if (!stream || stream.readyState === stream.CLOSED) stream = open();
	});
	return () => {
		unsubscribe();
		close();
	};
}
