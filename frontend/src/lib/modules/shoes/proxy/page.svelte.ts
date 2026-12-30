// Обе страницы прокси: список, состояние движка, узлы движка и действия. Перечитывание — по событиям модуля
// и ядра и по возврату на вкладку; опроса и таймеров нет, поздний ответ отбрасывается.
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { latest } from '$lib/utils/latest';
import { onTabVisible } from '$lib/utils/onTabVisible';
import { getModel, getNodes, getState, listTunnels, type CoreTunnel, type Model, type Nodes, type ShoesState } from '../api';
import { freshFirst } from '../freshFirst';
import { refreshSource, removeProxy, removeSource, selectNode, setNode, testProxyDelay, updateProxy, type ProxyEdit } from './api';
import { ProxiesStore } from './proxies.svelte';

export type Outcome = 'ok' | 'timeout' | 'failed';
/** Проверка по просьбе: держится, пока движок не измерил узел сам. */
export interface Probe {
	outcome: Outcome;
	delayMs?: number;
}

export const probeKey = (proxy: string, node: string) => `${proxy}:${node}`;

export class ProxyPageStore {
	readonly proxies = new ProxiesStore();
	state = $state.raw<ShoesState | null>(null);
	stateError = $state.raw<unknown>(null);
	/** `null` и когда движок не отвечает: задержек и «сейчас» нет. */
	nodes = $state.raw<Nodes | null>(null);
	/** Для названий правил и групп, где прокси занят. */
	model = $state.raw<Model | null>(null);
	/** Для «выхода через туннель»; `null` — ещё не прочитаны. */
	tunnels = $state.raw<CoreTunnel[] | null>(null);
	probes = $state.raw<Record<string, Probe>>({});
	/** Идущие действия: по ним крутятся значки и не жмут второй раз. */
	pending = $state.raw<ReadonlySet<string>>(new Set());
	/** Отказ последнего действия. */
	error = $state.raw<unknown>(null);
	/** Замечание о последнем сохранении: пропущенные строки. */
	notice = $state('');

	loadState = latest(getState, (s) => this.#gotState(s), (e) => (this.stateError = e));
	#loadNodes = latest(getNodes, (nodes) => (this.nodes = nodes), () => (this.nodes = null));
	#loadModel = latest(getModel, (model) => (this.model = model), () => {});
	#loadTunnels = freshFirst(latest(listTunnels, (tunnels) => (this.tunnels = tunnels), () => {}));

	#gotState(s: ShoesState): void {
		// Задержки и «сейчас» — от прежних настроек движка.
		if (s.applied !== this.state?.applied) {
			this.nodes = null;
			this.probes = {};
		}
		this.state = s;
		this.stateError = null;
		if (s.ready) void this.#loadNodes();
		else this.nodes = null;
	}

	/** Первая загрузка и подписки; возвращает снятие. `fresh` — открыта страница прокси: в ней выбирают выход. */
	start(fresh = false): () => void {
		const load = (fresh = false) => void Promise.all([this.loadState(), this.#loadModel(), this.#loadTunnels(fresh)]);
		const off = [
			this.proxies.start(),
			onResourceInvalidated('shoes.state', () => void this.loadState()),
			// Новый состав — новые узлы у движка.
			onResourceInvalidated('shoes.proxies', () => void this.loadState()),
			// Движок включают и выключают и без события модуля.
			onResourceInvalidated('modules', () => void this.loadState()),
			onResourceInvalidated('shoes.model', () => void this.#loadModel()),
			onResourceInvalidated('tunnels', () => void this.#loadTunnels()),
			onResourceInvalidated('shoes.ifaces', () => void this.#loadTunnels()),
			onTabVisible(() => load(fresh)),
		];
		load(fresh);
		return () => off.forEach((stop) => stop());
	}

	/** Действие: пока идёт — в `pending`; отказ — в `error`; после — свежие прокси и узлы. */
	async run(key: string, job: () => Promise<unknown>): Promise<boolean> {
		if (this.pending.has(key)) return false;
		this.pending = new Set([...this.pending, key]);
		this.error = null;
		let done = true;
		try {
			await job();
		} catch (e) {
			this.error = e;
			done = false;
		}
		await this.reload();
		this.pending = new Set([...this.pending].filter((k) => k !== key));
		return done;
	}

	async reload(): Promise<void> {
		await Promise.all([this.proxies.load(), this.state?.ready ? this.#loadNodes() : undefined]);
	}

	update = (id: string, edit: ProxyEdit) => this.run(`write:${id}`, () => updateProxy(id, edit));
	pin = (id: string, nodeOrder: string[]) => this.run(`pin:${id}`, () => updateProxy(id, { nodeOrder }));
	remove = (id: string) => this.run(`write:${id}`, () => removeProxy(id));
	pickNode = (id: string, node: string) => this.run(`pick:${id}`, () => selectNode(id, node));
	setNode = (id: string, node: string, on: boolean) => this.run(`node:${id}:${node}`, () => setNode(id, node, on));
	refresh = (id: string, source: string) => this.run(`refresh:${id}`, () => refreshSource(id, source));
	removeSource = (id: string, source: string) => this.run(`write:${id}`, () => removeSource(id, source));

	/** Без `node` — все узлы, что сейчас у движка; `keys` — они же, чтобы не ответивший не остался без исхода. */
	probe(id: string, node?: string): Promise<boolean> {
		const keys = node ? [node] : (this.nodes?.proxies.find((p) => p.id === id)?.nodes.map((n) => n.key) ?? []);
		return this.run(`probe:${id}`, async () => {
			const result = await testProxyDelay(id, node);
			const found: Record<string, Probe> = {};
			for (const key of keys)
				found[probeKey(id, key)] =
					'members' in result
						? result.members[key] === undefined
							? { outcome: 'timeout' }
							: { outcome: 'ok', delayMs: result.members[key] }
						: { outcome: result.outcome, delayMs: result.delayMs };
			this.probes = { ...this.probes, ...found };
		});
	}
}
