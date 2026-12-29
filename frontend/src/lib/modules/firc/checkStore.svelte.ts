// Проверка и подбор способов: идёт в `fircd`, одна на всех. Ход приходит частью `strategies`, без опроса.
import { latest } from '$lib/utils/latest';
import * as api from './desyncApi';
import type { CheckRes, FindsRes } from './desyncTypes';
import { FircStore } from './fircStore.svelte';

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

	/** Номер запущенного отсюда: чужие строки с номерами своей вставки не путать. */
	mine = $state(0);
	begin = (req: api.CheckReq) =>
		this.act('run', async () => {
			this.mine = (await api.startCheck(req)).id;
		});
	stop = () => this.act('run', () => api.stopCheck(this.check!.id));
	/** `true` — сохранено. */
	async add(list: { name: string; text: string }[]): Promise<boolean> {
		await this.act('add', () => api.addStrategies(list));
		return this.actionError === null;
	}
}
