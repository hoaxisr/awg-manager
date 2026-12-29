// Память и способы на странице обхода без сервера. Сам туннель читает и пишет общий стор прокси (`TunnelsStore`).
import { latest } from '$lib/utils/latest';
import * as api from './desyncApi';
import type { MemoryRes, Strategy, StrategyFile, StrategyOrder, StrategyProto } from './desyncTypes';
import { FircStore } from './fircStore.svelte';
import { itemsOf, movedOrder } from './ownOrder';
import type { TunnelsStore } from './tunnels.svelte';
import { clearDesync } from './tunnelsApi';

export class DesyncStore extends FircStore {
	/** `null` — ещё не прочитана. */
	memory = $state.raw<MemoryRes | null>(null);
	/** Просят все строки, а не 32 последних. */
	all = $state(false);
	strategies = $state.raw<Strategy[] | null>(null);
	files = $state.raw<StrategyFile[] | null>(null);
	/** Порядок своих способов; нет — подбирается сам. */
	order = $state.raw<StrategyOrder | undefined>(undefined);
	/** Память не прочиталась: прочитанное раньше остаётся. */
	memoryError = $state.raw<unknown>(null);
	strategiesError = $state.raw<unknown>(null);
	filesError = $state.raw<unknown>(null);

	readonly id: string;
	readonly proxies: TunnelsStore;

	constructor(id: string, proxies: TunnelsStore) {
		super();
		this.id = id;
		this.proxies = proxies;
	}

	tunnel = $derived.by(() => this.proxies.tunnels?.find((t) => t.id === this.id) ?? null);
	/** Процесс обхода работает: только он отвечает на полное чтение и забывает строку. */
	up = $derived.by(() => this.tunnel?.enable === true && this.proxies.states.find((s) => s.id === this.id)?.status === 'up');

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

	readMemory = () => this.#memory();
	load = () => Promise.all([this.#memory(), this.#strategies(), this.#files()]).then(() => {});

	/** `strategies` приходит и на каждый шаг проверки или подбора: не чаще раза в секунду. */
	protected byPart = {
		strategies: () => Promise.all([this.#strategies(), this.#files()]),
		// Память — тоже: перезапущенный процесс отдаёт снимок заново.
		tunnels: this.readMemory,
	};

	showAll(all: boolean): Promise<void> {
		this.all = all;
		return this.#memory();
	}

	forget = (key: string, proto: StrategyProto) => this.act('memory', () => api.forgetRow(this.id, key, proto));
	clear = () => this.act('memory', () => clearDesync(this.id));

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
