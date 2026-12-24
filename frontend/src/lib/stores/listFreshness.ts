import { get, writable } from 'svelte/store';
import { isAbortError } from '$lib/api/clientCore';
import { m } from '$lib/i18n';
import { notifyActionFailure } from '$lib/utils/failure';

/**
 * Свежесть списков, строки которых сервер знает только по номеру. Пока после правки
 * список не перечитан, номер на экране может указывать на соседнюю строку, поэтому
 * такие правки идут через editRows: по устаревшему списку она ничего не отправляет.
 * Идущее чтение и предыдущую правку она пережидает: отказ «список обновляется» человек
 * получал бы и за чужую подсказку, и за вторую быструю правку. Сместиться номер за это
 * время может, но сервер сверяет запись (expected) и соседнюю строку не тронет.
 *
 * read — запросы; вернуть надо функцию, которая раскладывает ответы по сторам.
 */
export function createListFreshness(read: () => Promise<() => void>, settled?: () => void) {
	const loading = writable(false);
	/** Список получен хоть раз. */
	const loaded = writable(false);
	/** Почему список устарел; снимается только удачным чтением, не началом повтора. */
	const error = writable<unknown>(null);

	let latest: Promise<void> = Promise.resolve();
	let seq = 0;
	/** Последняя правка; отказ в ней следующей не мешает. */
	let edits: Promise<unknown> = Promise.resolve();

	async function run(mine: number, quiet: boolean): Promise<void> {
		try {
			const apply = await read();
			// Начато более позднее чтение: этот ответ мог быть снят до правки.
			if (mine !== seq) return latest;
			apply();
			error.set(null);
			loaded.set(true);
		} catch (e) {
			if (mine !== seq) return latest;
			error.set(e);
			// Плашка с «Повторить» может быть выше экрана. После отказа правки о сбое уже сказано,
			// а отменённое чтение — это выход из панели, не сбой.
			if (get(loaded) && !quiet && !isAbortError(e)) notifyActionFailure(m.singbox_list_stale(), e);
		}
		loading.set(false);
		settled?.();
	}

	function reload(quiet: boolean): Promise<void> {
		loading.set(true);
		return (latest = run(++seq, quiet));
	}

	const loadAll = () => reload(false);

	/**
	 * Правка по номеру строки с перечитыванием. Номер с устаревшего экрана не уходит на сервер.
	 * change может начаться не сразу: номер и запись вызывающий запоминает до editRows.
	 */
	function editRows<T>(change: () => Promise<T>): Promise<T> {
		const run = edits.then(() => editNow(change));
		edits = run.catch(() => {});
		return run;
	}

	async function editNow<T>(change: () => Promise<T>): Promise<T> {
		while (get(loading)) await latest;
		if (get(error) !== null) {
			void reload(true);
			throw new Error(m.singbox_list_outdated());
		}
		try {
			const result = await change();
			await loadAll();
			return result;
		} catch (e) {
			// Отказ не значит, что ничего не изменилось: номера снова под вопросом.
			void reload(true);
			throw e;
		}
	}

	return {
		loading: { subscribe: loading.subscribe },
		loaded: { subscribe: loaded.subscribe },
		error: { subscribe: error.subscribe },
		loadAll,
		editRows,
	};
}
