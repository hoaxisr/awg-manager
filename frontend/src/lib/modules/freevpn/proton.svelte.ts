// Действия над аккаунтом и подключением ProtonVPN. Таймеров нет: итог — в ответе и в событиях модуля.
import type { WanRef } from '$lib/api/tunnels';
import { saveConfig, type FetchRoute } from './api';
import { notifyFailed } from './controls.svelte';
import { connectProton, createProton, deleteProton, importProton, pingProton, refreshProton, swapProton, type ProtonAccount, type ProtonCreate, type ProtonServer } from './protonApi';
import type { VpnRow } from './rows';
import type { FreeVpnState } from './state.svelte';

export type ProtonAct = 'login' | 'import' | 'refresh' | 'rekey' | 'create' | 'swap' | 'route' | 'delete';

/** Модуль без DNS путь не примет, а от провайдера их брать нельзя: он и подменяет адрес Proton. */
const DNS = ['1.1.1.1', '8.8.8.8'];
/** `ifname` — имя подключения в ядре, пусто — основное. */
const route = (ifname: string): FetchRoute | null => (ifname ? { ifname, dns: DNS } : null);

export class ProtonControls {
	acting = $state<ProtonAct | null>(null);
	pinging = $state(false);
	/** Последний замер: ни один сервер не ответил. */
	silent = $state(false);
	loginError = $state.raw<unknown>(null);
	importError = $state.raw<unknown>(null);

	#st: FreeVpnState;
	constructor(st: FreeVpnState) {
		this.#st = st;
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

	/** `via` — имя подключения в ядре, пусто — основное; нет — сохранённый путь. Им же роутер продлевает ключ. */
	login(via?: string): Promise<boolean> {
		this.loginError = null;
		return this.#run(
			'login',
			() => this.#take(connectProton(via === undefined ? undefined : route(via))),
			// Аккаунт записан, не вышло только с тем, что после: об этом скажет раздел.
			(e) => (this.#st.data?.proton ? notifyFailed(e) : (this.loginError = e)),
		);
	}

	import(confs: string[]): Promise<boolean> {
		const before = this.#st.data?.proton?.serversAtUnix;
		this.importError = null;
		return this.#run(
			'import',
			() => this.#take(importProton(confs)),
			// Файлы приняты, не перешли на новый ключ подключения: окну сказать уже нечего.
			(e) => (this.#st.data?.proton && this.#st.data.proton.serversAtUnix !== before ? notifyFailed(e) : (this.importError = e)),
		);
	}

	rekey = () => this.#run('rekey', () => this.#take(connectProton()));
	refresh = () => this.#run('refresh', () => this.#take(refreshProton()));
	saveRoute = (ifname: string) => this.#run('route', async () => this.#st.apply({ config: await saveConfig({ protonApiRoute: route(ifname) }) }));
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

	create(req: ProtonCreate): Promise<boolean> {
		return this.#run(
			'create',
			async () => {
				await createProton(req);
				await this.#st.reloadTunnels();
			},
			(e) => {
				notifyFailed(e);
				// Адрес могли занять, пока страница открыта: кем — в списке.
				return this.#st.reloadTunnels(true);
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
