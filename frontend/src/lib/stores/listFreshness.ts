import { get, writable } from 'svelte/store';
import { m } from '$lib/i18n';
import { ApiNetworkError } from '$lib/api/clientCore';

/**
 * Свежесть списков, строки которых сервер знает только по номеру. Пока после правки
 * список не перечитан, номер на экране может указывать на соседнюю строку, поэтому
 * такие правки идут через editRows: по устаревшему списку она ничего не отправляет.
 *
 * read — запросы; вернуть надо функцию, которая раскладывает ответы по сторам.
 */
export function createListFreshness(read: () => Promise<() => void>, settled?: () => void) {
	const loading = writable(false);
	/** Чтение закончилось хоть раз, удачно или нет. */
	const initialized = writable(false);
	/** Список получен хоть раз. */
	const loaded = writable(false);
	/** Почему список устарел; снимается только удачным чтением, не началом повтора. */
	const error = writable<unknown>(null);

	let latest: Promise<void> = Promise.resolve();
	let seq = 0;
	let editing = false;

	async function run(mine: number): Promise<void> {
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
		}
		loading.set(false);
		initialized.set(true);
		settled?.();
	}

	function loadAll(): Promise<void> {
		loading.set(true);
		return (latest = run(++seq));
	}

	/** Правка по номеру строки с перечитыванием. Номер с устаревшего экрана не уходит на сервер. */
	async function editRows<T>(change: () => Promise<T>): Promise<T> {
		if (editing || get(loading)) throw new Error(m.singbox_list_refreshing());
		if (get(error) !== null) throw new Error(m.singbox_list_outdated());
		editing = true;
		try {
			const result = await change();
			await loadAll();
			return result;
		} catch (e) {
			// Ответа не было — правка могла и пройти: номера снова под вопросом.
			if (e instanceof ApiNetworkError) void loadAll();
			throw e;
		} finally {
			editing = false;
		}
	}

	return {
		loading: { subscribe: loading.subscribe },
		initialized: { subscribe: initialized.subscribe },
		loaded: { subscribe: loaded.subscribe },
		error: { subscribe: error.subscribe },
		loadAll,
		editRows,
	};
}
