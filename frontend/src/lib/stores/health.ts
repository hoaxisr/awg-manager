import { writable, type Readable } from 'svelte/store';

export type HealthState = {
	online: boolean;
	lastCheckAt: number;
	consecutiveFailures: number;
	instanceId?: string;
};

export interface HealthMonitor extends Readable<HealthState> {
	start: () => void;
	stop: () => void;
	/** Внеочередная проверка (обрыв потока событий): не ждать 30 с. */
	check: () => void;
}

// F983: в норме раз в 30 с (бюджет вкладки — ≤ 6 запросов/мин); после отказа
// чаще, чтобы оверлей «сервер недоступен» снимался быстро.
const POLL_INTERVAL_MS = 30_000;
const RETRY_INTERVAL_MS = 5_000;
const OFFLINE_THRESHOLD = 2; // consecutive failures before flipping online=false

export function shouldReloadForInstanceSwitch(previous?: string, next?: string): boolean {
	return Boolean(previous && next && previous !== next);
}

function createHealthMonitor(): HealthMonitor {
	const state = writable<HealthState>({
		online: true,
		lastCheckAt: 0,
		consecutiveFailures: 0,
		instanceId: undefined,
	});

	let timer: ReturnType<typeof setTimeout> | null = null;
	let failures = 0;
	let running = false;
	let visibilityHandler: (() => void) | null = null;

	async function tick() {
		try {
			const res = await fetch('/api/health', { method: 'GET', cache: 'no-store', credentials: 'same-origin' });
			if (!res.ok) throw new Error(`health ${res.status}`);
			const body = await res.json().catch(() => ({}));
			const nextInstanceId = typeof body?.data?.instanceId === 'string' ? body.data.instanceId : undefined;
			let shouldReload = false;
			state.update((s) => {
				if (shouldReloadForInstanceSwitch(s.instanceId, nextInstanceId)) {
					shouldReload = true;
				}
				failures = 0;
				return {
					online: true,
					lastCheckAt: Date.now(),
					consecutiveFailures: 0,
					instanceId: nextInstanceId ?? s.instanceId,
				};
			});
			if (shouldReload && typeof location !== 'undefined') {
				location.reload();
			}
		} catch {
			state.update(s => {
				const fails = s.consecutiveFailures + 1;
				failures = fails;
				return { ...s, lastCheckAt: Date.now(), consecutiveFailures: fails, online: fails < OFFLINE_THRESHOLD };
			});
		}
	}

	// Цепочка setTimeout: следующий интервал зависит от исхода проверки.
	async function run() {
		timer = null;
		await tick();
		if (running && timer === null && !hidden()) {
			timer = setTimeout(run, failures > 0 ? RETRY_INTERVAL_MS : POLL_INTERVAL_MS);
		}
	}

	function hidden() {
		return typeof document !== 'undefined' && document.visibilityState === 'hidden';
	}

	function stopTimer() {
		if (timer !== null) {
			clearTimeout(timer);
			timer = null;
		}
	}

	function checkNow() {
		stopTimer();
		void run();
	}

	return {
		subscribe: state.subscribe,
		start() {
			if (running) return;
			running = true;
			checkNow();
			if (typeof document !== 'undefined' && visibilityHandler === null) {
				visibilityHandler = () => {
					if (document.visibilityState === 'hidden') {
						stopTimer();
					} else {
						checkNow();
					}
				};
				document.addEventListener('visibilitychange', visibilityHandler);
			}
		},
		check() {
			if (running) checkNow();
		},
		stop() {
			running = false;
			stopTimer();
			if (typeof document !== 'undefined' && visibilityHandler !== null) {
				document.removeEventListener('visibilitychange', visibilityHandler);
				visibilityHandler = null;
			}
		},
	};
}

export const healthMonitor = createHealthMonitor();
