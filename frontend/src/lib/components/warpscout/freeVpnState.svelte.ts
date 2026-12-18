// Общее состояние страницы «Бесплатные VPN»: снимок сканера, туннели-цели,
// SSE, страховочный опрос и сохранение конфигурации. Один экземпляр на
// страницу, вкладки читают его вместе.
import { untrack } from 'svelte';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { warpFindJunkPush, warpScanPush, warpWatchPush } from '$lib/stores/warpscout';
import type { WarpConfig, WarpFilters, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';
import type { FindJunkForm } from './WarpFindJunkPanel.svelte';
import { LIMITS, defaultFilters, warpErrorMessage } from './warpscoutUi';

// Состояние приходит по SSE (`warpscout:scan`, `warpscout:watchdog`);
// опрос — редкая страховка на случай потерянного события.
export const SAFETY_POLL_MS = 30_000;
// Сторож публикует событие на каждый шаг проверки — пачку сводим в один запрос.
export const WATCHDOG_RELOAD_DELAY_MS = 500;

export class FreeVpnState {
	ws = $state<WarpScoutState | null>(null);
	targets = $state<WarpTunnelRef[]>([]);
	/**
	 * Идёт сохранение конфигурации. Сохранение отправляет всю конфигурацию,
	 * поэтому второе, начатое до ответа первого, затёрло бы его: элементы,
	 * которые сохраняют, блокируются на это время.
	 */
	saving = $state(false);
	/**
	 * Идёт запрос ProtonVPN (обновление, пинг, подключение, удаление, создание
	 * или переключение туннеля): разделы аккаунта и серверов не начинают второй.
	 */
	protonBusy = $state(false);
	// Настройки поиска узлов не сохраняются на сервере, но переживают смену вкладок.
	scanFilters = $state<WarpFilters>(defaultFilters(0));
	/** «Сколько найти» как введено: пустая строка допустима, пока поле в фокусе. */
	scanMaxHits = $state(String(LIMITS.maxHits.def));
	// Поля подбора обфускации и выбранная попытка тоже переживают смену вкладок.
	junkForm = $state<FindJunkForm>({
		profile: 'random',
		hostPreset: 'default',
		domains: '',
		maxAttempts: LIMITS.findJunkAttempts.def,
		thresholdPct: LIMITS.findJunkThreshold.def,
		selectedAttempt: null,
	});
	/** Запуск подбора, к которому относится выбранная попытка; новый запуск сбрасывает выбор. */
	junkRunId = 0;

	#loadErr = $state<unknown>(null);
	loadError = $derived(this.#loadErr ? warpErrorMessage(this.#loadErr) : '');

	#stopped = false;
	#pollTimer: ReturnType<typeof setTimeout> | null = null;
	#watchTimer: ReturnType<typeof setTimeout> | null = null;
	// Поколение запроса состояния: ответ устаревшего запроса не применяется.
	#loadSeq = 0;

	async #loadState(): Promise<void> {
		const my = ++this.#loadSeq;
		try {
			const next = await api.warpscoutState();
			if (my !== this.#loadSeq) return;
			this.ws = next;
			this.#loadErr = null;
		} catch (e) {
			if (my !== this.#loadSeq) return;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.#loadErr = e;
		}
	}

	async reloadTargets(): Promise<void> {
		try {
			this.targets = await api.warpscoutTargets();
		} catch (e) {
			if (e instanceof DOMException && e.name === 'AbortError') return;
			notifications.error(m.warpscout_targets_err({ err: warpErrorMessage(e) }));
		}
	}

	#schedule(): void {
		if (this.#stopped) return;
		if (this.#pollTimer) clearTimeout(this.#pollTimer);
		this.#pollTimer = setTimeout(() => void this.#tick(), SAFETY_POLL_MS);
	}

	async #tick(): Promise<void> {
		this.#pollTimer = null;
		if (this.#stopped) return;
		if (document.visibilityState !== 'hidden') await this.#loadState();
		this.#schedule();
	}

	/** Перечитать состояние сейчас и отложить страховочный опрос. */
	async reload(): Promise<void> {
		await this.#loadState();
		this.#schedule();
	}

	#onVisibility = (): void => {
		if (document.visibilityState === 'visible') void this.reload();
	};

	/** Загрузка, SSE, опрос; возвращает остановку. */
	start(): () => void {
		return untrack(() => {
			// В сторах лежит последнее событие, возможно давнее: берём только новые.
			let live = false;
			const unsubscribe = [
				// Событие скана несёт полный снимок — применяем без запроса.
				warpScanPush.subscribe((scan) => {
					if (live && scan && this.ws) this.ws.scan = scan;
				}),
				warpFindJunkPush.subscribe((fj) => {
					const ws = this.ws;
					if (!live || !fj || !ws) return;
					const prevAttempt = ws.findJunk?.applied
						? ws.findJunk.appliedAttempt || ws.findJunk.best?.attempt || 0
						: 0;
					const nextAttempt = fj.applied ? fj.appliedAttempt || fj.best?.attempt || 0 : 0;
					ws.findJunk = fj;
					if (nextAttempt > 0 && nextAttempt !== prevAttempt) {
						const pickedAwg =
							(fj.attempts ?? []).find((a) => a.attempt === nextAttempt)?.awg ?? fj.best?.awg;
						if (pickedAwg) ws.config = { ...ws.config, awg: { ...pickedAwg } };
					}
				}),
				// Событие сторожа — статус одного профиля; статистика и журнал
				// подмен в него не входят, поэтому перечитываем состояние.
				warpWatchPush.subscribe(() => {
					if (!live || this.#watchTimer || document.visibilityState === 'hidden') return;
					this.#watchTimer = setTimeout(() => {
						this.#watchTimer = null;
						void this.reload();
					}, WATCHDOG_RELOAD_DELAY_MS);
				}),
			];
			live = true;
			this.#stopped = false;
			document.addEventListener('visibilitychange', this.#onVisibility);
			void (async () => {
				await Promise.all([this.#loadState(), this.reloadTargets()]);
				this.#schedule();
			})();

			return () => {
				this.#stopped = true;
				for (const off of unsubscribe) off();
				document.removeEventListener('visibilitychange', this.#onVisibility);
				if (this.#pollTimer) clearTimeout(this.#pollTimer);
				if (this.#watchTimer) clearTimeout(this.#watchTimer);
				this.#pollTimer = null;
				this.#watchTimer = null;
			};
		});
	}

	/**
	 * Отправить сохранённую конфигурацию с `patch`: черновики открытых окон
	 * на сервер не уходят. Ошибка — тостом; true при успехе.
	 */
	async saveConfig(patch: Partial<WarpConfig>): Promise<boolean> {
		if (!this.ws) return false;
		this.saving = true;
		try {
			const next = await api.warpscoutSaveConfig({ ...this.ws.config, ...patch });
			// Запрос состояния, начатый до сохранения, вернёт прежнюю конфигурацию.
			this.#loadSeq++;
			this.ws.config = next;
			await this.reload();
			return true;
		} catch (e) {
			notifications.error(warpErrorMessage(e));
			return false;
		} finally {
			this.saving = false;
		}
	}
}

export function createFreeVpnState(): FreeVpnState {
	return new FreeVpnState();
}
