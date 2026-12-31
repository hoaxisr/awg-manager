// Снимок ручкой и хвост потоком: читается при показе и после переподключения, дальше правят события.
import { onStream } from '$lib/api/events';
import { Loaded } from '$lib/utils/loaded.svelte';

export class Tailed<T, E> extends Loaded<T> {
	/** Незаконченные чтения: события за их время — в ответе их может не быть. */
	#reading: Set<E[]>;
	#watchers = 0;
	#off = () => {};

	constructor(
		private readonly stream: string,
		read: () => Promise<T>,
		private readonly merge: (data: T, event: E) => T
	) {
		const reading = new Set<E[]>();
		super(async () => {
			const late: E[] = [];
			reading.add(late);
			try {
				const data = await read();
				return late.reduce(merge, data);
			} finally {
				reading.delete(late);
			}
		});
		this.#reading = reading;
	}

	/** Читать, пока данные на экране. Возвращает отписку; подписка одна на всех, кто смотрит. */
	watch(): () => void {
		if (this.#watchers++ === 0) this.#off = this.#follow();
		let done = false;
		return () => {
			if (done) return;
			done = true;
			if (--this.#watchers === 0) this.#off();
		};
	}

	#follow(): () => void {
		const offs = [
			onStream(this.stream, (data) => {
				const event = data as E;
				for (const late of this.#reading) late.push(event);
				// Не `set`: тот отменил бы идущее чтение, а в событии только хвост.
				if (this.data) this.data = this.merge(this.data, event);
			}),
			onStream('connected', () => void this.reload()),
		];
		void this.reload();
		return () => offs.forEach((off) => off());
	}
}
