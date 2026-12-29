// Замер скорости узла прокси. `fircd` называет только этап и итог; о смене этапа он говорит частью `speedtest` (B42).
import { latest } from '$lib/utils/latest';
import { onFircChange } from './onFircChange';
import { previewTunnel, readSpeed, startSpeed, stopSpeed } from './tunnelsApi';
import type { PreviewRow, SpeedState, TunnelConfig } from './tunnelTypes';

export type SpeedPhase = NonNullable<SpeedState['running']>['phase'];

export class NodeSpeedRun {
	/** `null` — замер не идёт. */
	phase = $state<SpeedPhase | null>(null);
	/** `iperf3: false` — мерить нечем; `null` — ещё не прочитано. */
	iperf = $state<boolean | null>(null);
	result = $state.raw<PreviewRow['speed'] | null>(null);
	/** Что сказал `fircd`, а при обрыве — запрос. */
	error = $state.raw<unknown>(null);
	#key = '';
	/** Запуск принят: раньше «замер не идёт» значило бы, что он ещё не начался. */
	#started = false;

	constructor(private readonly tunnel: TunnelConfig) {}

	/** Возвращает остановку: вместе с окном кончается и замер. */
	watch(): () => void {
		void this.#check().catch((e) => (this.error = e));
		const poll = () => (this.#started ? this.#poll() : undefined);
		const off = onFircChange(poll, { speedtest: poll });
		return () => {
			off();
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
			this.#started = true;
		} catch (e) {
			this.error = e;
			this.phase = null;
		}
	}

	#poll = latest(
		async () => {
			const { running } = await readSpeed();
			// Чужой замер мог начаться следом: наш тогда уже кончился.
			if (running && running.tunnel === this.tunnel.id && running.key === this.#key) return { phase: running.phase };
			const { nodes } = await previewTunnel(this.tunnel);
			return { phase: null, result: nodes.find((n) => n.key === this.#key)?.speed ?? null };
		},
		({ phase, result }) => {
			if (!this.#started) return;
			if (phase) this.phase = phase;
			else {
				this.#clear();
				this.result = result;
			}
		},
		(e) => {
			this.#clear();
			this.error = e;
		},
	);

	async stop(): Promise<void> {
		this.#clear();
		try {
			await stopSpeed();
		} catch (e) {
			this.error = e;
		}
	}

	#clear() {
		this.#started = false;
		this.phase = null;
	}
}
