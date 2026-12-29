// Замер скорости узла прокси. `fircd` называет только этап и итог, а поток уведомлений модуль ещё не подключил
// (R100, задача 14): состояние читается раз в секунду, пока открыто окно и замер идёт.
import { previewTunnel, readSpeed, startSpeed, stopSpeed } from './tunnelsApi';
import type { PreviewRow, SpeedState, TunnelConfig } from './tunnelTypes';

export type SpeedPhase = NonNullable<SpeedState['running']>['phase'];

const EVERY_MS = 1000;

export class NodeSpeedRun {
	/** `null` — замер не идёт. */
	phase = $state<SpeedPhase | null>(null);
	/** `iperf3: false` — мерить нечем; `null` — ещё не прочитано. */
	iperf = $state<boolean | null>(null);
	result = $state.raw<PreviewRow['speed'] | null>(null);
	/** Что сказал `fircd`, а при обрыве — запрос. */
	error = $state.raw<unknown>(null);
	#timer: ReturnType<typeof setInterval> | null = null;
	#key = '';

	constructor(private readonly tunnel: TunnelConfig) {}

	/** Возвращает остановку: вместе с окном кончается и замер. */
	watch(): () => void {
		void this.#check().catch((e) => (this.error = e));
		return () => {
			const running = this.phase !== null;
			this.#clear();
			if (running) void stopSpeed().catch(() => {});
		};
	}

	async #check() {
		const state = await readSpeed();
		this.iperf = state.iperf3;
	}

	async start(key: string): Promise<void> {
		this.#key = key;
		this.error = null;
		this.result = null;
		this.phase = 'preparing';
		try {
			const state = await startSpeed(this.tunnel.id, key);
			this.phase = state.running?.phase ?? 'preparing';
			this.#timer = setInterval(() => void this.#poll(), EVERY_MS);
		} catch (e) {
			this.error = e;
			this.phase = null;
		}
	}

	async #poll(): Promise<void> {
		try {
			const { running } = await readSpeed();
			// Чужой замер мог начаться следом: наш тогда уже кончился.
			if (running && running.tunnel === this.tunnel.id && running.key === this.#key) {
				this.phase = running.phase;
				return;
			}
			this.#clear();
			const { nodes } = await previewTunnel(this.tunnel);
			this.result = nodes.find((n) => n.key === this.#key)?.speed ?? null;
		} catch (e) {
			this.#clear();
			this.error = e;
		}
	}

	async stop(): Promise<void> {
		this.#clear();
		try {
			await stopSpeed();
		} catch (e) {
			this.error = e;
		}
	}

	#clear() {
		if (this.#timer) clearInterval(this.#timer);
		this.#timer = null;
		this.phase = null;
	}
}
