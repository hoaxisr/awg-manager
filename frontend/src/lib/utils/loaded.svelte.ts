/** Данные одного чтения: поздний ответ прежнего запроса отбрасывается, отказ прежних данных не стирает. */
export class Loaded<T> {
	data = $state.raw<T | null>(null);
	/** Отказ последнего чтения; прежние данные остаются. */
	error = $state.raw<unknown>(null);
	#sent = 0;

	constructor(private readonly get: () => Promise<T>) {}

	async reload(): Promise<void> {
		const my = ++this.#sent;
		try {
			const data = await this.get();
			// Обгоняющий запрос решит сам.
			if (my !== this.#sent) return;
			this.data = data;
			this.error = null;
		} catch (e) {
			if (my === this.#sent) this.error = e;
		}
	}

	/** Данные из ответа на запись: чтения, отправленные раньше, несут прежнее. */
	set(data: T): void {
		this.#sent++;
		this.data = data;
		this.error = null;
	}
}
