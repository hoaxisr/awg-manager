// Запуск из окна: поиск сервера или подбор маскировки. Итоги чужих запусков окну не показываются.
import { registerAccount } from './accountApi';
import { notifyFailed } from './controls.svelte';
import type { FreeVpnState } from './state.svelte';

interface Api<S> {
	start: () => Promise<S>;
	stop: (runId: number) => Promise<void>;
}

export class OwnRun<K extends 'scanner' | 'findJunk', S extends { runId: number; running: boolean }> {
	runId = $state(0);
	starting = $state(false);
	/** Почему не запустился. */
	error = $state.raw<unknown>(null);
	#closed = false;

	#st: FreeVpnState;
	#key: K;
	#api: Api<S>;
	constructor(st: FreeVpnState, key: K, api: Api<S>) {
		this.#st = st;
		this.#key = key;
		this.#api = api;
	}

	/** Состояние нашего запуска; `null` — его ещё нет или после него был другой. */
	get status(): S | null {
		const last = this.#st.data?.[this.#key] as S | undefined;
		return this.runId && last?.runId === this.runId ? last : null;
	}

	get running(): boolean {
		return this.starting || this.status?.running === true;
	}

	start = async (): Promise<void> => {
		this.starting = true;
		this.error = null;
		this.runId = 0;
		try {
			if (!this.#st.data?.account) {
				await registerAccount();
				await this.#st.reload();
			}
			if (this.#closed) return;
			const status = await this.#api.start();
			if (this.#closed) return void this.#stop(status.runId);
			this.runId = status.runId;
			void this.#st.apply({ [this.#key]: status });
		} catch (e) {
			this.error = e;
		} finally {
			this.starting = false;
		}
	};

	stop = async (): Promise<void> => {
		await this.#stop(this.runId);
		await this.#st.reload();
	};

	/** Окно закрыли: брошенный запуск держал бы следующий. */
	close = (): void => {
		this.#closed = true;
		if (this.status?.running) void this.#stop(this.runId);
	};

	#stop(runId: number): Promise<void> {
		return this.#api.stop(runId).catch(notifyFailed);
	}
}
