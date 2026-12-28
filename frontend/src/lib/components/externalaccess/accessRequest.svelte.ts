import { Request } from '$lib/utils/request.svelte';

/** Запрос из окна доступа: после ответа список перечитывается (и отказ мог его изменить), окно закрывает только успех. */
export class AccessRequest extends Request {
	readonly #reload: () => Promise<void>;
	readonly #onClose: () => void;

	constructor(reload: () => Promise<void>, onClose: () => void) {
		super();
		this.#reload = reload;
		this.#onClose = onClose;
	}

	async send(what: () => Promise<unknown>): Promise<void> {
		if (this.busy) return;
		const done = await this.run(what);
		await this.#reload();
		if (done) this.#onClose();
	}

	/** Пока ответа нет, окно не закрыть. */
	close = (): void => {
		if (!this.busy) this.#onClose();
	};
}
