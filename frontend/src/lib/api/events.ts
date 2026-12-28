// Поток событий ядра (panel.md B29–B34): один на вкладку.
import { version } from '$app/environment';
import { get } from 'svelte/store';
import { coreAuth } from '$lib/stores/coreAuth';
import { link, mismatch, restarting } from '$lib/stores/link';
import { invalidateAll, invalidateResource } from '$lib/stores/storeRegistry';

/** Та же пауза, что `retry` ядра (SSE_RETRY в http.rs): не растёт. */
const REOPEN_MS = 2000;
const RELOADED_FOR = 'awgm-reloaded-for';

let stream: EventSource | null = null;
const subscribers = new Set<[name: string, listener: (e: MessageEvent<string>) => void]>();

/** Поток данных: ключ ядра (`modules:progress`) или `<модуль>.<поток>`; живёт и через переподключения. Возвращает отписку. */
export function onStream(name: string, fn: (data: unknown) => void): () => void {
	const sub: [string, (e: MessageEvent<string>) => void] = [name, (e) => fn(JSON.parse(e.data))];
	subscribers.add(sub);
	stream?.addEventListener(...sub);
	return () => {
		subscribers.delete(sub);
		stream?.removeEventListener(...sub);
	};
}

/** Одна перезагрузка на версию ядра: не помогла — файлы панели на роутере и правда другие. */
function checkVersion(core: string) {
	if (core === version) {
		mismatch.set(null);
	} else if (reloadedFor(core)) {
		mismatch.set({ shell: version, core });
	} else {
		location.reload();
	}
}

/** Уже перезагружались ради этой версии; нет — запомнить. Хранилище закрыто браузером — считать, что да: иначе перезагрузкам не было бы конца. */
function reloadedFor(core: string): boolean {
	try {
		if (sessionStorage.getItem(RELOADED_FOR) === core) return true;
		sessionStorage.setItem(RELOADED_FOR, core);
		return false;
	} catch {
		return true;
	}
}

/** Поток открыт, пока есть вход и вкладка видна. Возвращает остановку. */
export function startEvents({ source = (url: string) => new EventSource(url) } = {}): () => void {
	let timer: ReturnType<typeof setTimeout> | undefined;

	function open() {
		const es = source('/api/events');
		stream = es;
		es.addEventListener('connected', (e: MessageEvent<string>) => {
			// Не `open`: ядро при остановке отвечает пустым потоком.
			link.set('up');
			restarting.set(false);
			checkVersion((JSON.parse(e.data) as { version: string }).version);
			invalidateAll();
		});
		es.addEventListener('resource:invalidated', (e: MessageEvent<string>) => {
			const { resource, reason } = JSON.parse(e.data) as ResourceInvalidatedEvent;
			invalidateResource(resource, reason);
		});
		es.addEventListener('error', () => {
			link.set('down');
			if (es.readyState === es.CLOSED) void refused(es);
		});
		for (const sub of subscribers) es.addEventListener(...sub);
	}

	/** После отказа браузер сам не вернётся (B32). Входа нет — поток закроет подписка на coreAuth. */
	async function refused(es: EventSource) {
		await coreAuth.check().catch(() => {});
		if (stream === es) timer = setTimeout(open, REOPEN_MS);
	}

	function close() {
		clearTimeout(timer);
		stream?.close();
		stream = null;
	}

	function sync() {
		const { authenticated } = get(coreAuth);
		// Полоса — о потоке этого входа: следующему она не достаётся.
		if (!authenticated) link.set('up');
		if (!authenticated || document.hidden) close();
		else if (!stream) open();
	}

	const unsubscribe = coreAuth.subscribe(sync);
	document.addEventListener('visibilitychange', sync);
	return () => {
		unsubscribe();
		document.removeEventListener('visibilitychange', sync);
		close();
	};
}

interface ResourceInvalidatedEvent {
	resource: string;
	reason?: string;
}
