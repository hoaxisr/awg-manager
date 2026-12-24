// Снимок страницы: состояние модуля, его туннели и туннели ядра. Перечитывается по событиям
// и при возврате на вкладку; таймеров нет (MODULES.md §6).
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import {
	getKmodLoaded,
	getState,
	getTargets,
	listCoreTunnels,
	type CoreTunnel,
	type FreevpnState,
	type TunnelMasking,
	type TunnelTarget,
} from './api';
import { moduleDown } from './errors';
import { FREEVPN_STATE } from './resources';

export class FreeVpnState {
	data = $state.raw<FreevpnState | null>(null);
	targets = $state.raw<TunnelTarget[]>([]);
	masking = $state.raw<TunnelMasking[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	/** Список хотя бы раз прочитан: до этого пустой `targets` — не «подключений нет». */
	tunnelsLoaded = $state(false);
	/** Загружен ли модуль ядра AmneziaWG; `null` — ядро не ответило. */
	kmodLoaded = $state<boolean | null>(null);
	#stateError = $state.raw<unknown>(null);
	#tunnelsError = $state.raw<unknown>(null);
	loadError = $derived(this.#stateError ?? this.#tunnelsError);
	down = $derived(moduleDown(this.#stateError));

	// Номера запросов: ответ более раннего отбрасывается.
	#stateSeq = 0;
	#tunnelsSeq = 0;
	// Владельца и место туннеля модуль записывает уже после события `tunnels` от ядра, поэтому
	// `freevpn.state` старит и список. Пока операция идёт, он не меняется — читается по её концу.
	#tunnelsStale = false;

	async reload(): Promise<void> {
		const seq = ++this.#stateSeq;
		try {
			const next = await getState();
			if (seq !== this.#stateSeq) return;
			this.data = next;
			this.#stateError = null;
		} catch (e) {
			if (seq === this.#stateSeq) this.#stateError = e;
			return;
		}
		if (this.#tunnelsStale && !this.data.getWarp.running) await this.reloadTunnels();
	}

	async reloadTunnels(): Promise<void> {
		const seq = ++this.#tunnelsSeq;
		this.#tunnelsStale = false;
		try {
			const [{ targets, obfuscationSources }, core, kmod] = await Promise.all([
				getTargets(),
				listCoreTunnels(),
				// Только подсказка для вида нового туннеля: без неё список всё равно показываем.
				getKmodLoaded().catch(() => null),
			]);
			if (seq !== this.#tunnelsSeq) return;
			this.targets = targets;
			this.masking = obfuscationSources;
			this.coreTunnels = core;
			this.kmodLoaded = kmod;
			this.tunnelsLoaded = true;
			this.#tunnelsError = null;
		} catch (e) {
			if (seq === this.#tunnelsSeq) this.#tunnelsError = e;
		}
	}

	#reloadAll(): void {
		void this.reload();
		void this.reloadTunnels();
	}

	/** Первая загрузка и подписки. Возвращает остановку: после неё не применяются и ответы в пути. */
	start(): () => void {
		const onVisible = () => {
			if (document.visibilityState === 'visible') this.#reloadAll();
		};
		const offs = [
			onResourceInvalidated(FREEVPN_STATE, () => {
				this.#tunnelsStale = true;
				void this.reload();
			}),
			onResourceInvalidated('tunnels', () => void this.reloadTunnels()),
			onResourceInvalidated('modules', () => this.#reloadAll()),
		];
		document.addEventListener('visibilitychange', onVisible);
		this.#reloadAll();
		return () => {
			for (const off of offs) off();
			document.removeEventListener('visibilitychange', onVisible);
			this.#stateSeq++;
			this.#tunnelsSeq++;
		};
	}
}

export function createFreeVpnState(): FreeVpnState {
	return new FreeVpnState();
}
