// Снимок страницы: состояние модуля, его туннели и туннели ядра. Перечитывается по событиям
// и при возврате на вкладку; таймеров нет (MODULES.md §6).
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import {
	getKmodAvailable,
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
	/** Есть ли чем поднять туннель в ядре; `null` — ответа ещё не было. */
	kmodAvailable = $state<boolean | null>(null);
	#stateError = $state.raw<unknown>(null);
	#tunnelsError = $state.raw<unknown>(null);
	loadError = $derived(this.#stateError ?? this.#tunnelsError);
	down = $derived(moduleDown(this.#stateError));

	// Номер запроса состояния: ответ более раннего отбрасывается.
	#stateSeq = 0;
	// Владельца и место туннеля модуль записывает уже после события `tunnels` от ядра, поэтому
	// `freevpn.state` старит и список. Пока операция идёт, он не меняется — читается по её концу.
	// Прочитанным список считается только по успешному ответу на чтение, начатое после устаревания.
	#tunnelsVersion = 0;
	#tunnelsRead = 0;
	#tunnelsReading: Promise<void> | null = null;
	#life = 0;

	async reload(): Promise<void> {
		const seq = ++this.#stateSeq;
		try {
			const next = await getState();
			// Конец операции показываем вместе со списком: на прежнем списке «подключений нет»
			// с живой кнопкой запустило бы получение второй раз.
			if (seq === this.#stateSeq && !next.getWarp.running && this.#tunnelsRead !== this.#tunnelsVersion) {
				await this.#readTunnels();
			}
			if (seq !== this.#stateSeq) return;
			this.data = next;
			this.#stateError = null;
		} catch (e) {
			if (seq === this.#stateSeq) this.#stateError = e;
		}
	}

	/** Ответ изменяющего запроса — сразу, не дожидаясь события; остальное дочитывает `reload`. */
	apply(patch: Partial<Pick<FreevpnState, 'config' | 'getWarp'>>): Promise<void> {
		if (this.data) this.data = { ...this.data, ...patch };
		return this.reload();
	}

	reloadTunnels(): Promise<void> {
		this.#tunnelsVersion++;
		return this.#readTunnels();
	}

	/** Одно чтение в пути; список устарел за это время — по окончании читается ещё раз. */
	#readTunnels(): Promise<void> {
		return (this.#tunnelsReading ??= this.#readUntilFresh());
	}

	async #readUntilFresh(): Promise<void> {
		const life = this.#life;
		let version: number;
		do {
			version = this.#tunnelsVersion;
			try {
				const [{ targets, obfuscationSources }, core, kmod] = await Promise.all([
					getTargets(),
					listCoreTunnels(),
					// Только подсказка для вида нового туннеля: без неё список всё равно показываем.
					getKmodAvailable().catch(() => this.kmodAvailable),
				]);
				if (life !== this.#life) return;
				this.targets = targets;
				this.masking = obfuscationSources;
				this.coreTunnels = core;
				this.kmodAvailable = kmod;
				this.tunnelsLoaded = true;
				this.#tunnelsError = null;
				this.#tunnelsRead = version;
			} catch (e) {
				if (life !== this.#life) return;
				this.#tunnelsError = e;
			}
		} while (version !== this.#tunnelsVersion);
		this.#tunnelsReading = null;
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
				this.#tunnelsVersion++;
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
			this.#life++;
			this.#tunnelsReading = null;
		};
	}
}

export function createFreeVpnState(): FreeVpnState {
	return new FreeVpnState();
}
