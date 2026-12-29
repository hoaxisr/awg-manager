// Страница обхода без сервера: читается при открытии, по частям `strategies` и `tunnels` и после своего действия.
import { list as listCoreTunnels, type Tunnel as CoreTunnel } from '$lib/api/tunnels';
import { latest } from '$lib/utils/latest';
import * as api from './desyncApi';
import { uplinkOf } from './desyncUplink';
import { itemsOf, movedOrder } from './ownOrder';
import type { Bypass, MemoryRes, Strategy, StrategyFile, StrategyOrder, StrategyProto } from './desyncTypes';
import { FircStore } from './fircStore.svelte';
import { listInterfaces } from './groupsApi';
import type { Iface } from './groupTypes';
import { readStates, readTunnels, restartTunnel, writeTunnels } from './tunnelsApi';
import type { TunnelLive } from './tunnelTypes';

export class DesyncStore extends FircStore {
	/** `null` — ещё не прочитаны. */
	tunnels = $state.raw<Bypass[] | null>(null);
	states = $state.raw<TunnelLive[]>([]);
	interfaces = $state.raw<Iface[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	/** `null` — ещё не прочитана. */
	memory = $state.raw<MemoryRes | null>(null);
	/** Просят все строки, а не 32 последних. */
	all = $state(false);
	strategies = $state.raw<Strategy[] | null>(null);
	files = $state.raw<StrategyFile[] | null>(null);
	/** Порядок своих способов; нет — подбирается сам. */
	order = $state.raw<StrategyOrder | undefined>(undefined);
	error = $state.raw<unknown>(null);
	/** Память не прочиталась: прочитанное раньше остаётся. */
	memoryError = $state.raw<unknown>(null);
	strategiesError = $state.raw<unknown>(null);
	filesError = $state.raw<unknown>(null);

	readonly id: string;

	constructor(id: string) {
		super();
		this.id = id;
	}

	tunnel = $derived.by(() => this.tunnels?.find((t) => t.id === this.id) ?? null);
	live = $derived.by(() => this.states.find((s) => s.id === this.id));
	/** Процесс обхода работает: только он отвечает на полное чтение и забывает строку. */
	up = $derived.by(() => this.tunnel?.enable === true && this.live?.status === 'up');

	#reads = [
		latest(
			readTunnels,
			(v) => {
				this.tunnels = v;
				this.error = null;
			},
			(e) => (this.error = e),
		),
		latest(readStates, (v) => (this.states = v), () => {}),
		latest(listInterfaces, (v) => (this.interfaces = v), () => {}),
		latest(listCoreTunnels, (v) => (this.coreTunnels = v), () => {}),
	];
	#memory = latest(
		() => api.readMemory(this.id, this.all && this.up),
		(v) => {
			this.memory = v;
			this.memoryError = null;
		},
		(e) => (this.memoryError = e),
	);
	#strategies = latest(
		api.readStrategies,
		({ strategies, order }) => {
			this.strategies = strategies;
			this.order = order;
			this.strategiesError = null;
		},
		(e) => (this.strategiesError = e),
	);
	#files = latest(
		api.readFiles,
		(v) => {
			this.files = v;
			this.filesError = null;
		},
		(e) => (this.filesError = e),
	);

	load = () => Promise.all([...this.#reads, this.#memory, this.#strategies, this.#files].map((read) => read())).then(() => {});

	/** `strategies` приходит и на каждый шаг проверки или подбора: не чаще раза в секунду. */
	protected byPart = {
		strategies: () => Promise.all([this.#strategies(), this.#files()]),
		// Память — тоже: перезапущенный процесс отдаёт снимок заново.
		tunnels: () => Promise.all([...this.#reads.slice(0, 2), this.#memory].map((read) => read())),
	};

	showAll(all: boolean): Promise<void> {
		this.all = all;
		return this.#memory();
	}

	/** Набор пишется целиком и из свежего чтения: иначе чужая правка потерялась бы. */
	#write(change: (t: Bypass) => Bypass): Promise<void> {
		return this.act('write', async () => {
			const all: Bypass[] = await readTunnels();
			if (!all.some((t) => t.id === this.id)) return;
			await writeTunnels(all.map((t) => (t.id === this.id ? change(t) : t)));
		});
	}

	toggle = (enable: boolean) => this.#write((t) => ({ ...t, enable }));
	setUplink = (value: string) => this.#write((t) => ({ ...t, uplink: uplinkOf(value) }));
	/** Пусто — без запасного пути. */
	setFallback = (value: string) => this.#write(({ desyncFallback: _, ...t }) => (value ? { ...t, desyncFallback: value } : t));
	restart = () => this.act('write', () => restartTunnel(this.id));

	forget = (key: string, proto: StrategyProto) => this.act('memory', () => api.forgetRow(this.id, key, proto));
	clear = () => this.act('memory', () => api.clearMemory(this.id));

	setOrder = (order: StrategyOrder) => this.act('store', () => api.putOrder(order));
	deleteStrategy = (name: string) => this.act('store', () => api.deleteStrategy(name));
	deleteFile = (name: string) => this.act('store', () => api.deleteFile(name));
	/** `true` — загружен. */
	async uploadFile(name: string, data: string): Promise<boolean> {
		await this.act('store', () => api.putFile(name, data));
		return this.actionError === null;
	}

	/** Сдвиг от свежего порядка: прочитанный раньше затёр бы чужой и назвал бы удалённый способ. */
	moveOrder = (name: string, by: -1 | 1) =>
		this.act('store', async () => {
			const { strategies, order } = await api.readStrategies();
			const items = itemsOf(
				strategies.filter((s) => s.kind === 'user' && s.id).map((s) => s.name),
				order,
			);
			const i = items.indexOf(name);
			if (i < 0 || i + by < 0 || i + by >= items.length) return;
			await api.putOrder(movedOrder(items, i, by));
		});
}
