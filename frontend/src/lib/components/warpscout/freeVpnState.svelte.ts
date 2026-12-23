// Общее состояние страницы «Бесплатные VPN»: снимок сканера, туннели-цели,
// SSE, страховочный опрос и сохранение конфигурации. Один экземпляр на
// страницу, вкладки читают его вместе.
import { untrack } from 'svelte';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { warpFindJunkPush, warpScanPush, warpWatchPush } from '$lib/stores/warpscout';
import type { WarpConfig, WarpFilters, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';
import { notifyActionFailure } from '$lib/utils/failure';
import type { FindJunkForm } from './WarpFindJunkPanel.svelte';
import { LIMITS, defaultFilters, sanitizeFilters, sanitizeInt, warpCause } from './warpscoutUi';

// Состояние приходит по SSE (`warpscout:scan`, `warpscout:watchdog`);
// опрос — редкая страховка на случай потерянного события.
export const SAFETY_POLL_MS = 30_000;
// Сторож публикует событие на каждый шаг проверки — пачку сводим в один запрос.
export const WATCHDOG_RELOAD_DELAY_MS = 500;

export class FreeVpnState {
	ws = $state<WarpScoutState | null>(null);
	targets = $state<WarpTunnelRef[]>([]);
	/** Почему список туннелей не загрузился; null — загружен. */
	targetsError = $state<unknown>(null);
	/** Первая загрузка списка туннелей ещё идёт. */
	targetsPending = $state(false);
	/** Пустой `targets` ничего не значит: список не загружен. */
	targetsUnknown = $derived(this.targetsPending || !!this.targetsError);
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

	/** Почему состояние не загрузилось; null — загружено. */
	loadError = $state<unknown>(null);

	/** Идёт запуск поиска. */
	startingScan = $state(false);
	/** Причина, по которой поиск сейчас не запустить; пусто — можно. */
	scanBlocked = $derived.by(() => {
		if (!this.ws?.engine.available) return m.warpscout_err_engine_missing();
		if (!this.ws.account) return m.warpscout_scan_need_account_hint();
		return this.ws.findJunk?.running ? m.warpscout_err_busy() : '';
	});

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
			this.loadError = null;
		} catch (e) {
			if (my !== this.#loadSeq) return;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.loadError = e;
		}
	}

	async reloadTargets(): Promise<void> {
		try {
			this.targets = await api.warpscoutTargets();
			this.targetsError = null;
		} catch (e) {
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.targetsError = e;
		} finally {
			this.targetsPending = false;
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
		if (document.visibilityState !== 'visible') return;
		void this.reload();
		// Туннель могли удалить или создать на другой странице.
		void this.reloadTargets();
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
			this.targetsPending = true;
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
	 * на сервер не уходят. Ошибка — уведомлением; true при успехе.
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
			notifyActionFailure(m.save_error_title(), warpCause(e));
			return false;
		} finally {
			this.saving = false;
		}
	}

	/** Начать поиск узлов WARP с текущими настройками. */
	async startScan(): Promise<void> {
		const maxHits = sanitizeInt(this.scanMaxHits, LIMITS.maxHits);
		this.scanMaxHits = String(maxHits);
		this.startingScan = true;
		try {
			await api.warpscoutScanStart({
				filters: sanitizeFilters(this.scanFilters),
				maxHits,
				maxCandidates: 0,
				ifname: (this.ws?.config.scanInterface ?? '').trim() || undefined,
			});
			await this.reload();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_scan_start(), warpCause(e));
		} finally {
			this.startingScan = false;
		}
	}
}

export function createFreeVpnState(): FreeVpnState {
	return new FreeVpnState();
}
