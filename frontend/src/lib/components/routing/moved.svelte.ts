// После перестановки строки: фокус едет за ней, и диктору говорят новое место.
import { tick } from 'svelte';
import { focusMoved } from './MoveButtons.svelte';

export class Moved<K> {
	/** Куда встала последняя передвинутая; места — с единицы. */
	at = $state.raw<{ at: number; of: number } | null>(null);

	/**
	 * `done` — сама перестановка; `keys` — ключи строк после неё; `by` — стрелка, которой двигали, и тогда
	 * `row` отдаёт строку на новом месте.
	 */
	async after(done: unknown, keys: () => K[], key: K, to: number, row?: () => Element | null | undefined, by?: -1 | 1) {
		// Без записи ждать нечего: лишний такт отложил бы объявление.
		if (done) await done;
		await tick();
		// Владелец строку не переставил или показал уже другие: говорить не о чем.
		if (keys()[to] !== key) return;
		if (by) focusMoved(row?.() ?? undefined, by);
		this.at = { at: to + 1, of: keys().length };
	}
}
