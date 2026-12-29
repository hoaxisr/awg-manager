// События `fircd`: дочитываются от курсора при открытии и по `firc.data` и `firc.status`.
import { FircStore } from './fircStore.svelte';
import * as api from './journalApi';
import type { JournalEvent } from './journalApi';

/** Ответ с таким числом событий — не последний. */
export const PAGE = 1024;

/** Сколько держать: как кольца `fircd`, чтобы поток DNS не вытеснял строки службы. */
const HELD = { traffic: 4096, debug: 512, info: 512, alert: 256 };

const ringOf = (e: JournalEvent): keyof typeof HELD =>
	e.kind !== 'log' ? 'traffic' : e.level === 'debug' || e.level === 'info' ? e.level : 'alert';

export function trimHeld(events: JournalEvent[]): JournalEvent[] {
	const seen = { traffic: 0, debug: 0, info: 0, alert: 0 };
	const keep: JournalEvent[] = [];
	for (let i = events.length - 1; i >= 0; i--) {
		const ring = ringOf(events[i]);
		if (seen[ring]++ < HELD[ring]) keep.push(events[i]);
	}
	return keep.reverse();
}

export class EventsStore extends FircStore {
	/** Старые первыми. */
	events = $state.raw<JournalEvent[]>([]);
	/** `false` — ещё не прочитано. */
	read = $state(false);
	/** Отказ чтения; прочитанное раньше остаётся. */
	error = $state.raw<unknown>(null);
	#cursor = 0;
	#boot = '';
	/** Идущее чтение: второе рядом с ним взяло бы ту же страницу. */
	#reading: Promise<void> | null = null;
	#again = false;

	load = (): Promise<void> => {
		if (this.#reading) this.#again = true;
		else this.#reading = this.#catchUp().finally(() => (this.#reading = null));
		return this.#reading;
	};
	protected byPart = { journal: this.load };

	async #catchUp() {
		do {
			this.#again = false;
			try {
				for (;;) {
					const res = await api.getEvents(this.#cursor);
					const restarted = this.#boot !== '' && res.boot !== this.#boot;
					this.#boot = res.boot;
					if (restarted) {
						this.#cursor = 0;
						this.events = [];
						continue;
					}
					const moved = res.next > this.#cursor;
					if (res.events.length) {
						this.#cursor = res.next;
						this.events = trimHeld([...this.events, ...res.events]);
					}
					if (res.events.length < PAGE || !moved) break;
				}
				this.read = true;
				this.error = null;
			} catch (e) {
				this.error = e;
			}
		} while (this.#again);
	}
}
