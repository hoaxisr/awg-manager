// Снимок страницы: состояние модуля, его туннели и туннели ядра. Перечитывается по событиям
// и при возврате на вкладку; таймеров нет (MODULES.md §6). Проверки приходят потоком ядра.
import { system, type SystemInfo } from '$lib/api/tunnels';
import { onStream } from '$lib/api/events';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { onTabVisible } from '$lib/utils/onTabVisible';
import {
	getCheckLog,
	getState,
	getTargets,
	listCoreTunnels,
	type AddressHolder,
	type AutoswapRow,
	type CheckEntry,
	type CheckEvent,
	type CoreTunnel,
	type FreevpnState,
	type ScanRoute,
	type TunnelCheck,
	type TunnelMasking,
	type TunnelTarget,
} from './api';
import { mergeChecks } from '$lib/utils/checks';
import { FREEVPN_STATE } from './resources';

const phases = (s: FreevpnState | null) => s?.autoswap.map((a) => `${a.tunnelId}:${a.phase}`).join();

export class FreeVpnState {
	data = $state.raw<FreevpnState | null>(null);
	targets = $state.raw<TunnelTarget[]>([]);
	masking = $state.raw<TunnelMasking[]>([]);
	routes = $state.raw<ScanRoute[]>([]);
	usedIpv4 = $state.raw<string[]>([]);
	usedIpv4By = $state.raw<AddressHolder[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	/** Последние проверки по туннелям. */
	checks = $state.raw<Record<string, CheckEntry[]>>({});
	/** Список хотя бы раз прочитан: до этого пустой `targets` — не «подключений нет». */
	tunnelsLoaded = $state(false);
	/** Чем роутер умеет поднимать туннели; `null` — ответа ещё не было. */
	system = $state.raw<SystemInfo | null>(null);
	#stateError = $state.raw<unknown>(null);
	#tunnelsError = $state.raw<unknown>(null);
	loadError = $derived(this.#stateError ?? this.#tunnelsError);

	// Номер запроса состояния: ответ более раннего отбрасывается.
	#stateSeq = 0;
	// Владельца и место туннеля модуль записывает уже после события `tunnels` от ядра, поэтому
	// `freevpn.state` старит и список. Пока операция идёт, он не меняется — читается по её концу и по автоматическому поиску.
	// Прочитанным список считается только по успешному ответу на чтение, начатое после устаревания.
	#tunnelsVersion = 0;
	#tunnelsRead = 0;
	#tunnelsReading: Promise<void> | null = null;
	#life = 0;
	/** Страницу открыл человек или вернулся на вкладку: следующее чтение — со свежими названиями подключений. */
	#fresh = false;
	/** Проверки, пришедшие потоком за время чтения списка: они новее его. */
	#streamed = new Map<string, TunnelCheck>();
	/** Последний номер журнала, до которого лента туннеля прочитана без пропусков. */
	#checksRead = new Map<string, number>();

	async reload(): Promise<void> {
		const seq = ++this.#stateSeq;
		try {
			const next = await getState();
			// Конец операции показываем вместе со списком: на прежнем списке «подключений нет»
			// с живой кнопкой запустило бы получение второй раз.
			// Начало и конец автоматического поиска меняют состояние туннеля — оно в списке.
			const searched = phases(next) !== phases(this.data);
			if (seq === this.#stateSeq && (searched || !next.getWarp.running) && this.#tunnelsRead !== this.#tunnelsVersion) {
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
	apply(patch: Partial<Pick<FreevpnState, 'config' | 'getWarp' | 'autoswap' | 'proton' | 'scanner' | 'findJunk'>>): Promise<void> {
		if (this.data) this.data = { ...this.data, ...patch };
		return this.reload();
	}

	applyAutoswap(row: AutoswapRow): Promise<void> {
		return this.apply({ autoswap: this.data?.autoswap.map((a) => (a.tunnelId === row.tunnelId ? row : a)) });
	}

	/** `fresh` — и названия подключений роутера из нового списка. */
	reloadTunnels(fresh = false): Promise<void> {
		this.#fresh ||= fresh;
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
			this.#streamed.clear();
			const fresh = this.#fresh;
			this.#fresh = false;
			try {
				const [{ targets, obfuscationSources, routes, usedIpv4, usedIpv4By }, core] = await Promise.all([
					getTargets(fresh),
					listCoreTunnels(),
				]);
				if (life !== this.#life) return;
				this.targets = targets;
				this.masking = obfuscationSources;
				this.routes = routes;
				this.usedIpv4 = usedIpv4;
				this.usedIpv4By = usedIpv4By;
				this.coreTunnels = core.map((t) => ({ ...t, check: this.#streamed.get(t.id) ?? t.check }));
				this.tunnelsLoaded = true;
				this.#tunnelsError = null;
				this.#tunnelsRead = version;
				this.#readChecks((id) => !this.#checksRead.has(id));
			} catch (e) {
				if (life !== this.#life) return;
				this.#tunnelsError = e;
			}
		} while (version !== this.#tunnelsVersion);
		this.#tunnelsReading = null;
	}

	/** Ответа нет — в силе прежний: вид нового туннеля по нему только выбирается, отказывает ядро. */
	async readSystem(): Promise<SystemInfo | null> {
		try {
			this.system = await system();
		} catch {
			// Остаётся прежний.
		}
		return this.system;
	}

	/** Дочитывает ленты своих подключений — тех, для которых `which` — `true`. */
	#readChecks(which: (id: string) => boolean = () => true): void {
		for (const t of this.targets) {
			if (t.owned && (t.isWarp || t.isProton) && which(t.id)) void this.#readCheckLog(t.id);
		}
	}

	async #readCheckLog(id: string): Promise<void> {
		const life = this.#life;
		try {
			const { entries, next } = await getCheckLog(id, this.#checksRead.get(id));
			if (life !== this.#life) return;
			this.#checksRead.set(id, next);
			this.#addChecks(id, entries);
		} catch {
			// Без ленты страница цела; прочитается вместе со следующим чтением списка или при новом соединении.
		}
	}

	#addChecks(id: string, entries: CheckEntry[]): void {
		this.checks = { ...this.checks, [id]: mergeChecks(this.checks[id] ?? [], entries) };
	}

	#onCheck({ entry, check }: CheckEvent): void {
		// Номер — следующий по журналу: пропусков не было. Иначе их дочитает новое соединение.
		for (const [id, read] of this.#checksRead) {
			if (entry.n === read + 1) this.#checksRead.set(id, entry.n);
		}
		this.#addChecks(entry.id, [entry]);
		// Пробы не было: туннель опустили, и его новое состояние несёт список. Одна проверка без него разошлась бы с ним.
		if (entry.threshold === 0) return;
		this.#streamed.set(entry.id, check);
		this.coreTunnels = this.coreTunnels.map((t) => (t.id === entry.id ? { ...t, check } : t));
	}

	#reloadAll(): void {
		void this.reload();
		void this.reloadTunnels();
	}

	/** Первая загрузка и подписки. Возвращает остановку: после неё не применяются и ответы в пути. */
	start(): () => void {
		const offs = [
			onResourceInvalidated(FREEVPN_STATE, () => {
				this.#tunnelsVersion++;
				void this.reload();
			}),
			onResourceInvalidated('tunnels', () => void this.reloadTunnels()),
			onResourceInvalidated('modules', () => this.#reloadAll()),
			onStream('pingcheck', (data) => this.#onCheck(data as CheckEvent)),
			// Пока соединения не было, проверки шли мимо.
			onStream('connected', () => this.#readChecks()),
			onTabVisible(() => {
				this.#fresh = true;
				this.#reloadAll();
				this.#readChecks();
			}),
		];
		this.#fresh = true;
		this.#reloadAll();
		void this.readSystem();
		return () => {
			for (const off of offs) off();
			this.#stateSeq++;
			this.#life++;
			this.#tunnelsReading = null;
		};
	}
}

export function createFreeVpnState(): FreeVpnState {
	return new FreeVpnState();
}
