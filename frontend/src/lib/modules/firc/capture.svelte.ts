// Проверка «Мимо туннеля»: пять минут, запускается и останавливается отсюда.
import { get } from 'svelte/store';
import { createPersistedStore } from '$lib/stores/persisted';
import { latest } from '$lib/utils/latest';
import { addAddressRule } from './autolistApi';
import { FircStore } from './fircStore.svelte';
import * as api from './journalApi';
import type { CaptureRes } from './journalApi';

/** Переживает перезагрузку страницы: без него свою проверку не остановить. */
const token = createPersistedStore<string>('awgm.firc.capture', {
	defaultValue: '',
	serialize: (v) => v,
	deserialize: (v) => v,
});

export class CaptureStore extends FircStore {
	/** `null` — ещё не прочитано. */
	state = $state.raw<CaptureRes | null>(null);
	/** Когда идущая проверка кончится, мс по часам браузера. */
	until = $state(0);
	/** Отказ чтения. */
	error = $state.raw<unknown>(null);

	#changed: () => unknown;
	#read = latest(api.getCapture, (res) => this.#take(res), (e) => (this.error = e));

	/** `changed` — перечитать группы и события. */
	constructor(changed: () => unknown = () => {}) {
		super();
		this.#changed = changed;
	}

	load = () => this.#read();
	protected byPart = { capture: this.load };

	/** Запустили отсюда: остановить можно. */
	get ours() {
		return this.state?.running === true && get(token) !== '';
	}

	run() {
		return this.act('run', async () => {
			const res = await api.startCapture();
			if (res.token) token.set(res.token);
			this.#take(res);
		});
	}

	stop() {
		return this.act('run', async () => {
			this.#take(await api.stopCapture(get(token)));
			await this.#changed();
		});
	}

	add = (key: string, group: string, a: Parameters<typeof addAddressRule>[1]) =>
		this.act(key, async () => {
			await addAddressRule(group, a);
			await this.#changed();
		});

	#take(res: CaptureRes) {
		if (!res.running) token.set('');
		this.until = res.running ? Date.now() + (res.secondsLeft ?? 0) * 1000 : 0;
		this.state = res;
		this.error = null;
	}
}
