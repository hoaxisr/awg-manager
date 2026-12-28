// Состояние «Монитора трафика»: выбранный период и его история. Перечитывается по событиям потока
// `traffic` — не чаще, чем меняется график.
import { onStream } from '$lib/api/events';
import { getTraffic, type TrafficOut, type TrafficPeriod } from '$lib/api/system';
import { endOf } from '$lib/stores/traffic.svelte';
import { Loaded } from '$lib/utils/loaded.svelte';

/** На сколько секунд должна уйти история, чтобы её перечитать. */
const STALE: Record<TrafficPeriod, number> = { '3m': 10, '1h': 60, '3h': 60, '24h': 300 };

export class TrafficHistory {
	period = $state<TrafficPeriod>('1h');
	#loaded = new Loaded<{ period: TrafficPeriod; out: TrafficOut }>(async () => {
		const period = this.period;
		return { period, out: await getTraffic(period) };
	});

	/** Прежняя, пока читается новый период: см. `ready`. */
	get data() {
		return this.#loaded.data;
	}
	/** История — выбранного периода. */
	get ready(): boolean {
		return this.data?.period === this.period;
	}
	/** Отказ, если показать вместо него нечего. */
	get error(): unknown {
		return this.ready ? null : this.#loaded.error;
	}

	/** Возвращает остановку. */
	start(): () => void {
		const offs = [
			onStream('traffic', (event) => {
				const { data } = this;
				// По модулю: часы роутера могли уйти и назад.
				if (data && Math.abs(endOf(event as TrafficOut) - endOf(data.out)) >= STALE[data.period]) void this.reload();
			}),
			onStream('connected', () => void this.reload()),
		];
		void this.reload();
		return () => offs.forEach((off) => off());
	}

	select(period: TrafficPeriod): void {
		this.period = period;
		void this.reload();
	}

	reload = () => this.#loaded.reload();
}
