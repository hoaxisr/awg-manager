// Общее состояние страницы «Бесплатные VPN»: снимок сканера, туннели-цели,
// SSE, страховочный опрос и сохранение конфигурации. Один экземпляр на
// страницу, вкладки читают его вместе.
import { untrack } from 'svelte';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { warpFindJunkPush, warpScanPush, warpWatchPush } from '$lib/stores/warpscout';
import type {
	WarpConfig,
	WarpFilters,
	WarpFindJunkStatus,
	WarpScanStatus,
	WarpScoutState,
	WarpTargetMode,
	WarpTunnelRef,
} from '$lib/types/warpscout';
import { notifyActionFailure } from '$lib/utils/failure';
import type { FindJunkForm } from './WarpFindJunkPanel.svelte';
import { LIMITS, defaultFilters, sanitizeFilters, sanitizeInt, warpCause } from './warpscoutUi';

// Состояние приходит по SSE (`warpscout:scan`, `warpscout:watchdog`);
// опрос — редкая страховка на случай потерянного события.
export const SAFETY_POLL_MS = 30_000;
// Сторож публикует событие на каждый шаг проверки — пачку сводим в один запрос.
export const WATCHDOG_RELOAD_DELAY_MS = 500;

/** Итог действия ProtonVPN: `renewed` — отказ пришёл, когда ключ был уже новый. */
export type ProtonResult<T> = { ok: true; value: T } | { ok: false; renewed: boolean };

/** Состояние с новым снимком подбора; применённая попытка меняет и сохранённую обфускацию. */
function withFindJunk(ws: WarpScoutState, fj: WarpFindJunkStatus): WarpScoutState {
	const applied = (s: WarpFindJunkStatus | null | undefined) =>
		s?.applied ? s.appliedAttempt || s.best?.attempt || 0 : 0;
	const attempt = applied(fj);
	const awg =
		attempt > 0 && attempt !== applied(ws.findJunk)
			? ((fj.attempts ?? []).find((a) => a.attempt === attempt)?.awg ?? fj.best?.awg)
			: undefined;
	return { ...ws, findJunk: fj, config: awg ? { ...ws.config, awg: { ...awg } } : ws.config };
}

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
	/**
	 * Последнее действие ProtonVPN не удалось. Хранится здесь, а не в разделе:
	 * ответ может прийти, когда открыта другая вкладка. Убирает следующее действие.
	 */
	protonFailed = $state<{ title: () => string; error: unknown } | null>(null);
	/** Вставленные конфиги Proton. В них ключи: только в памяти страницы. */
	protonConfs = $state('');
	/** Как создать туннель ProtonVPN; mode — вид, выбранный руками, null — решает панель. */
	protonCreate = $state<{ via: string; watch: boolean; mode: WarpTargetMode | null }>({ via: '', watch: true, mode: null });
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
	/** Поиск шёл при открытой странице: узлы нужны, даже если туннель WARP уже есть. */
	searched = $state(false);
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
	#loading: Promise<void> | null = null;
	#targetsSeq = 0;
	// Последние снимки из событий: ответ, запрошенный до события, старше него.
	#scan: WarpScanStatus | null = null;
	#findJunk: WarpFindJunkStatus | null = null;

	/** Запрос состояния; ждёт, пока применено его состояние или более новое. */
	#loadState(): Promise<void> {
		return (this.#loading = this.#fetchState());
	}

	async #fetchState(): Promise<void> {
		const my = ++this.#loadSeq;
		const scan = this.#scan;
		const findJunk = this.#findJunk;
		try {
			let next = await api.warpscoutState();
			if (my !== this.#loadSeq) return this.#loading ?? undefined;
			if (this.#scan && this.#scan !== scan) next = { ...next, scan: this.#scan };
			if (this.#findJunk && this.#findJunk !== findJunk) next = withFindJunk(next, this.#findJunk);
			this.ws = next;
			this.loadError = null;
		} catch (e) {
			if (my !== this.#loadSeq) return this.#loading ?? undefined;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.loadError = e;
		}
	}

	async reloadTargets(): Promise<void> {
		const my = ++this.#targetsSeq;
		try {
			const next = await api.warpscoutTargets();
			if (my !== this.#targetsSeq) return;
			this.targets = next;
			this.targetsError = null;
		} catch (e) {
			if (my !== this.#targetsSeq) return;
			if (e instanceof DOMException && e.name === 'AbortError') return;
			this.targetsError = e;
		} finally {
			if (my === this.#targetsSeq) this.targetsPending = false;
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

	/** Перечитать состояние и список туннелей. */
	async reloadAll(): Promise<void> {
		await Promise.all([this.reload(), this.reloadTargets()]);
	}

	#onVisibility = (): void => {
		// Туннель могли удалить или создать на другой странице.
		if (document.visibilityState === 'visible') void this.reloadAll();
	};

	/** Загрузка, SSE, опрос; возвращает остановку. */
	start(): () => void {
		return untrack(() => {
			// В сторах лежит последнее событие, возможно давнее: берём только новые.
			let live = false;
			const unsubscribe = [
				// Событие скана несёт полный снимок — применяем без запроса.
				warpScanPush.subscribe((scan) => {
					if (!live || !scan) return;
					this.#scan = scan;
					if (this.ws) this.ws.scan = scan;
				}),
				warpFindJunkPush.subscribe((fj) => {
					if (!live || !fj) return;
					this.#findJunk = fj;
					if (this.ws) this.ws = withFindJunk(this.ws, fj);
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
	 * на сервер не уходят. Ошибка — уведомлением или в `onfail`; true при успехе.
	 */
	async saveConfig(
		patch: Partial<WarpConfig>,
		onfail = (e: unknown) => notifyActionFailure(m.save_error_title(), e),
	): Promise<boolean> {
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
			onfail(warpCause(e));
			return false;
		} finally {
			this.saving = false;
		}
	}

	/**
	 * Действие ProtonVPN. После любого исхода состояние и туннели перечитываются:
	 * отказ мог случиться на полпути — ключ уже новый, а туннель ещё на прежнем.
	 * Отказ попадает в `protonFailed`; раздел аккаунта показывает его плашкой.
	 * `kind`: `key` — действие меняет ключ, `server` — сервер туннеля.
	 */
	async runProton<T>(action: () => Promise<T>, failTitle: () => string, kind: 'key' | 'server' | 'other'): Promise<ProtonResult<T>> {
		const before = this.ws?.proton;
		this.protonBusy = true;
		this.protonFailed = null;
		try {
			const value = await action();
			await this.reloadAll();
			return { ok: true, value };
		} catch (e) {
			await this.reloadAll();
			const after = this.ws?.proton;
			// Остальные действия ключ не меняют: новый — след фоновой смены, не этого отказа.
			const newKey = kind === 'key' && !!after && after.publicKey !== before?.publicKey;
			// Перевод ждёт причины продолжиться: её уже показывает `protonMoveError`.
			const shown = !!after?.oldKeys?.length && (newKey || this.ws?.protonMoveError === (e as Error)?.message);
			// Почему отказ при новом ключе, неизвестно: туннель не перезапустился, потерян ответ…
			const title = newKey ? m.proton_key_new_failed : shown ? m.proton_move_waiting : failTitle;
			const error = warpCause(e);
			if (!shown) this.protonFailed = { title, error };
			// Плашку не увидеть: страница закрыта или раздел аккаунта далеко над нажатой строкой.
			if (this.#stopped || (kind === 'server' && !shown)) notifyActionFailure(title(), error);
			return { ok: false, renewed: newKey };
		} finally {
			this.protonBusy = false;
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
			this.searched = true;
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
