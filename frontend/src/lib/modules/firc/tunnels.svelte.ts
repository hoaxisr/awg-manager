// Закладка «Прокси»: читается при открытии, по `firc.data` и `firc.status` и после своей правки. Любая правка набора
// собирается из свежего чтения: иначе чужая потерялась бы.
import { ApiError } from '$lib/api/core';
import { list as listCoreTunnels, type Tunnel as CoreTunnel } from '$lib/api/tunnels';
import { latest } from '$lib/utils/latest';
import { serverNow } from '$lib/utils/serverClock';
import { FircStore } from './fircStore.svelte';
import type { ByPart } from './onFircChange';
import { listGroups, listInterfaces } from './groupsApi';
import type { Group, Iface } from './groupTypes';
import { excludeOf, type Probed } from './nodeRows';
import { clearDesync, desyncRows, previewTunnel, probeNodes, refreshSubscriptions, readStates, readTunnels, restartTunnel, writeTunnels } from './tunnelsApi';
import { addedTunnel, type NewTunnel } from './tunnelEdit';
import type { DesyncRow, PreviewRow, TunnelConfig, TunnelLive } from './tunnelTypes';

export class TunnelsStore extends FircStore {
	/** `null` — ещё не прочитаны. */
	tunnels = $state.raw<TunnelConfig[] | null>(null);
	states = $state.raw<TunnelLive[]>([]);
	/** По id обхода: таблица того, чему он научился. */
	desync = $state.raw<Record<string, DesyncRow[]>>({});
	/** По id туннеля: узлы с замерами скорости. */
	previews = $state.raw<Record<string, PreviewRow[]>>({});
	groups = $state.raw<Group[]>([]);
	interfaces = $state.raw<Iface[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	error = $state.raw<unknown>(null);

	loadTunnels = latest(
		readTunnels,
		(v) => {
			this.tunnels = v;
			this.error = null;
		},
		(e) => (this.error = e),
	);
	// Остальное — подписи на карточках: без него прокси не прячутся.
	#readStates = latest(
		async () => {
			const states = await readStates();
			const up = states.filter((s) => s.desyncKeys !== undefined && s.status === 'up');
			const desync = await Promise.all(up.map(async (s) => [s.id, await desyncRows(s.id).catch(() => [])] as const));
			return { states, desync: Object.fromEntries(desync) };
		},
		({ states, desync }) => {
			this.states = states;
			this.desync = desync;
		},
		() => {},
	);
	// Замеры лежат в предпросмотре узлов, не в состоянии туннеля.
	#readPreviews = latest(
		async () => {
			await this.loadTunnels();
			const nodes = (this.tunnels ?? []).filter((t) => !t.desync);
			const rows = await Promise.all(nodes.map(async (t) => [t.id, await previewTunnel(t).then((p) => p.nodes, () => [])] as const));
			return Object.fromEntries(rows);
		},
		(v) => (this.previews = v),
		() => {},
	);
	#readGroups = latest(() => listGroups(false), (v) => (this.groups = v), () => {});
	#reads = [
		this.loadTunnels,
		this.#readStates,
		this.#readPreviews,
		this.#readGroups,
		latest(listInterfaces, (v) => (this.interfaces = v), () => {}),
		latest(listCoreTunnels, (v) => (this.coreTunnels = v), () => {}),
	];
	// Задержек узлов здесь нет: о них `fircd` не уведомляет (B42).
	protected byPart: ByPart = {
		tunnels: () => Promise.all([this.loadTunnels(), this.#readStates()]),
		groups: this.#readGroups,
		speedtest: this.#readPreviews,
		strategies: this.#readStates,
	};

	load = () => Promise.all(this.#reads.map((read) => read())).then(() => {});

	/** Очередь записей набора: две сразу прочитали бы одно и то же, и вторая затёрла бы первую. */
	#tail: Promise<unknown> = Promise.resolve();

	/** Записать набор, собранный из свежего чтения, — после всех записей, начатых раньше. */
	writeSet(change: (fresh: TunnelConfig[]) => TunnelConfig[]): Promise<void> {
		const run = this.#tail.then(async () => void (await writeTunnels(change(await readTunnels()))));
		this.#tail = run.catch(() => {});
		return run;
	}

	/** Правка одного туннеля поверх свежего чтения. */
	writeOne(id: string, change: (t: TunnelConfig) => Partial<TunnelConfig>): Promise<void> {
		return this.writeSet((all) => all.map((t) => (t.id === id ? { ...t, ...change(t) } : t)));
	}

	/** Идёт запись набора, узла или порядка: проверка и обновление подписки ей не мешают. */
	get saving(): boolean {
		return [...this.pending].some((k) => k === 'write' || k.startsWith('node:') || k.startsWith('order:'));
	}

	/** Один ключ на выключатели и добавление: повторное нажатие не пишет дважды. */
	#write(change: (fresh: TunnelConfig[]) => TunnelConfig[]): Promise<void> {
		return this.act('write', () => this.writeSet(change));
	}

	/** Правка одного туннеля с его страницы — под тем же ключом, что выключатель. */
	change = (id: string, patch: Partial<TunnelConfig>) => this.act('write', () => this.writeOne(id, () => patch));
	toggle = (id: string, on: boolean) => this.#write((all) => all.map((t) => (t.id === id ? { ...t, enable: on } : t)));
	remove = (id: string) => this.#write((all) => all.filter((t) => t.id !== id));
	add = (tunnel: NewTunnel) => this.#write((all) => [...all, addedTunnel(all, tunnel)]);
	restart = (id: string) => this.act('write', () => restartTunnel(id));
	refresh = (id: string) =>
		this.act(`refresh:${id}`, async () => {
			const said = await refreshSubscriptions(id);
			if (said?.queued === false) throw new ApiError('firc.not_queued', '', 202);
		});
	/** Включить или выключить узел: только `exclude`, мимо черновика. */
	exclude = (id: string, key: string, on: boolean) => this.act(`node:${id}:${key}`, () => this.writeOne(id, (t) => excludeOf(t, key, on)));
	/** Порядок узлов: только `order`, мимо черновика. Туннель он не перезапускает. */
	reorder = (id: string, order: string[]) => this.act(`order:${id}`, () => this.writeOne(id, () => ({ order })));
	/** Отвечает, когда проверка кончилась; без `keys` — все узлы. */
	/** По id туннеля и ключу узла: что сказала проверка по просьбе. */
	probes = $state.raw<Record<string, Record<string, Probed>>>({});
	probe = (id: string, keys?: string[]) =>
		this.act(`probe:${id}`, async () => {
			const rows = await probeNodes(id, keys);
			const after = serverNow() / 1000;
			const added = Object.fromEntries(rows.map((r) => [r.key, { ...r, after }]));
			this.probes = { ...this.probes, [id]: { ...this.probes[id], ...added } };
		});
	/** Забыть всё, чему научился обход. */
	clear = (id: string) => this.act(`clear:${id}`, () => clearDesync(id));
}
