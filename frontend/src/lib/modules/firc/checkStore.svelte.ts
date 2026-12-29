// Проверка и подбор способов: идёт в `fircd`, одна на всех. Ход приходит частью `strategies`, без опроса.
import { get } from 'svelte/store';
import { latest } from '$lib/utils/latest';
import * as api from './desyncApi';
import type { CheckRes, FindsRes } from './desyncTypes';
import { FircStore } from './fircStore.svelte';
import { remembered } from './remembered';

export class CheckStore extends FircStore {
	/** `null` — ещё не прочитано. */
	check = $state.raw<CheckRes | null>(null);
	finds = $state.raw<FindsRes | null>(null);
	/** Отказ чтения. */
	error = $state.raw<unknown>(null);

	#check = latest(
		api.readCheck,
		(v) => {
			this.check = v;
			this.error = null;
		},
		(e) => (this.error = e),
	);
	#finds = latest(api.readFinds, (v) => (this.finds = v), () => {});

	load = () => Promise.all([this.#check(), this.#finds()]).then(() => {});
	protected byPart = { strategies: this.load };

	get running() {
		return this.check?.state === 'running';
	}

	#mine = remembered('check.mine', { id: 0, text: '' });
	#seen = remembered('find.seen', 0);
	/**
	 * Номер и текст запущенной отсюда проверки: чужие строки с номерами своей вставки не путать.
	 * Переживает перезагрузку. Номера `fircd` после его перезапуска начинаются заново.
	 */
	mine = $state.raw(get(this.#mine));
	seen = $state.raw(get(this.#seen));
	begin = (req: api.CheckReq) =>
		this.act('run', async () => {
			this.mine = { id: (await api.startCheck(req)).id, text: 'text' in req ? req.text : '' };
			this.#mine.set(this.mine);
			// `fircd` мог перезапуститься и выдать номер уже просмотренного.
			// Прежний ход убирается сразу: открытое окно отметило бы его просмотренным снова.
			this.check = null;
			this.seen = 0;
			this.#seen.set(0);
		});

	/** Законченный подбор, итог которого ещё не открывали. */
	get news() {
		const c = this.check;
		return c?.mode === 'find' && c.state !== 'running' && c.state !== 'idle' && c.id !== this.seen ? c : null;
	}

	see() {
		if (!this.news) return;
		this.seen = this.news.id;
		this.#seen.set(this.seen);
	}

	stop = () => this.act('run', () => api.stopCheck(this.check!.id));
	/** `true` — сохранено. */
	async add(list: { name: string; text: string }[]): Promise<boolean> {
		await this.act('add', () => api.addStrategies(list));
		return this.actionError === null;
	}
}
