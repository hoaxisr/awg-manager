// Действия над аккаунтом и подключением ProtonVPN. Таймеров нет: итог — в ответе и в событиях модуля.
import type { WanRef } from '$lib/api/tunnels';
import { ApiError } from '$lib/api/core';
import { saveConfig, setAutoswap } from './api';
import { notifyFailed } from './controls.svelte';
import { connectProton, createProton, deleteProton, importProton, pingProton, refreshProton, swapProton, type ProtonAccount, type ProtonCreate, type ProtonServer } from './protonApi';
import type { VpnRow } from './rows';
import type { FreeVpnState } from './state.svelte';

export type ProtonAct = 'login' | 'import' | 'refresh' | 'rekey' | 'create' | 'swap' | 'route' | 'delete';

/** Модуль без DNS путь не примет, а от провайдера их брать нельзя: он и подменяет адрес Proton. */
const DNS = ['1.1.1.1', '8.8.8.8'];

export class ProtonControls {
	acting = $state<ProtonAct | null>(null);
	pinging = $state(false);
	/** Последний замер: ни один сервер не ответил. */
	silent = $state(false);
	loginError = $state.raw<unknown>(null);
	importError = $state.raw<unknown>(null);
	/** Имена туннелей, на которых оборвалось создание: заняли адрес. */
	takenBy = $state.raw<string[]>([]);
	/** Созданное подключение, у которого не менять сервер самому: модуль примет это, когда увидит его. */
	#autoOffFor = $state('');

	#st: FreeVpnState;
	constructor(st: FreeVpnState) {
		this.#st = st;
		// Строка автоматической смены появляется событием уже после создания.
		$effect(() => {
			const row = this.#autoOffFor ? st.data?.autoswap.find((a) => a.tunnelId === this.#autoOffFor) : undefined;
			if (!row) return;
			this.#autoOffFor = '';
			if (row.enabled) void setAutoswap(row.tunnelId, false).then((r) => st.applyAutoswap(r), notifyFailed);
		});
	}

	/** Одно действие за раз. `true` — принято. */
	async #run(act: ProtonAct, send: () => Promise<unknown>, failed: (e: unknown) => unknown = notifyFailed): Promise<boolean> {
		if (this.acting) return false;
		this.acting = act;
		try {
			await send();
			return true;
		} catch (e) {
			// Отказ бывает и после записи: что вышло на деле, знает модуль.
			await this.#st.reload();
			await failed(e);
			return false;
		} finally {
			this.acting = null;
		}
	}

	#take = async (account: Promise<ProtonAccount>) => this.#st.apply({ proton: await account });

	async #saveRoute(ifname: string): Promise<void> {
		await this.#st.apply({ config: await saveConfig({ warpApiRoute: ifname ? { ifname, dns: DNS } : null }) });
	}

	/** `via` — имя подключения в ядре, пусто — основное; нет — прежний путь. Сохраняется: этим же путём роутер продлевает ключ. */
	login(via?: string): Promise<boolean> {
		const before = this.#st.data?.config.warpApiRoute?.ifname ?? '';
		const moved = via !== undefined && via !== before;
		this.loginError = null;
		return this.#run(
			'login',
			async () => {
				if (moved) await this.#saveRoute(via);
				await this.#take(connectProton());
			},
			async (e) => {
				// Аккаунт записан, не прочитался только список серверов: о нём скажет раздел.
				if (this.#st.data?.proton) return notifyFailed(e);
				// Путь не помог, а общий он и с запросами к Cloudflare.
				if (moved) await this.#saveRoute(before).catch(notifyFailed);
				this.loginError = e;
			},
		);
	}

	import(confs: string[]): Promise<boolean> {
		this.importError = null;
		return this.#run('import', () => this.#take(importProton(confs)), (e) => (this.importError = e));
	}

	rekey = () => this.#run('rekey', () => this.#take(connectProton()));
	refresh = () => this.#run('refresh', () => this.#take(refreshProton()));
	saveRoute = (ifname: string) => this.#run('route', () => this.#saveRoute(ifname));
	remove = () =>
		this.#run('delete', async () => {
			await deleteProton();
			this.loginError = null;
			await this.#st.apply({ proton: null });
		});

	async ping(wan: WanRef): Promise<void> {
		if (this.pinging) return;
		this.pinging = true;
		this.silent = false;
		try {
			const account = await pingProton(wan);
			this.silent = !account.servers.some((s) => s.pingMs !== undefined);
			await this.#st.apply({ proton: account });
		} catch (e) {
			notifyFailed(e);
		} finally {
			this.pinging = false;
		}
	}

	create(req: ProtonCreate, autoswap: boolean): Promise<boolean> {
		this.takenBy = [];
		return this.#run(
			'create',
			async () => {
				const { tunnelId } = await createProton(req);
				if (!autoswap) this.#autoOffFor = tunnelId;
				await this.#st.reloadTunnels();
			},
			(e) => {
				const names = e instanceof ApiError && e.code === 'freevpn.address_in_use' ? e.details?.tunnels : undefined;
				if (Array.isArray(names)) this.takenBy = names.map(String);
				notifyFailed(e);
			},
		);
	}

	swap(row: VpnRow, server: ProtonServer): Promise<boolean> {
		return this.#run('swap', async () => {
			await swapProton({ targetId: row.id, mode: row.mode, endpoint: server.endpoint, colo: server.city });
			await this.#st.reloadTunnels();
		});
	}
}
