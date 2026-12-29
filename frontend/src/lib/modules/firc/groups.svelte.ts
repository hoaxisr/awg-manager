// Группы и подписи их целей: читаются при открытии, по `firc.data` и `firc.status` и после своей правки.
import { list as listCoreTunnels, type Tunnel as CoreTunnel } from '$lib/api/tunnels';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { latest } from '$lib/utils/latest';
import { listGroups, listInterfaces, listTunnels, patchOf, putGroup, putGroups, tunnelStates } from './groupsApi';
import type { Group, Iface, Tunnel, TunnelState } from './groupTypes';

/** Набор групп сменился, пока переставляли: порядок не записан. */
export const CHANGED = 'changed';

export class GroupsStore {
	/** `null` — ещё не прочитаны. */
	groups = $state.raw<Group[] | null>(null);
	interfaces = $state.raw<Iface[]>([]);
	tunnels = $state.raw<Tunnel[]>([]);
	states = $state.raw<TunnelState[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	/** Отказ чтения групп. */
	error = $state.raw<unknown>(null);
	/** Отказ своей правки. */
	actionError = $state.raw<unknown>(null);
	/** Выключатели, которые пишутся. */
	pending = $state.raw<ReadonlySet<string>>(new Set());
	/** Идёт перестановка: второй нельзя, а чтения со старым порядком не принимаются. */
	moving = $state(false);

	loadGroups = latest(
		() => listGroups(),
		(groups) => {
			if (this.moving) return;
			this.groups = groups;
			this.error = null;
		},
		(e) => (this.error = e),
	);
	// Без них названия — имена интерфейсов, а у прокси нет счёта узлов: группы из-за этого не прячутся.
	#aux = [
		latest(listInterfaces, (v) => (this.interfaces = v), () => {}),
		latest(listTunnels, (v) => (this.tunnels = v), () => {}),
		latest(tunnelStates, (v) => (this.states = v), () => {}),
		latest(listCoreTunnels, (v) => (this.coreTunnels = v), () => {}),
	];

	/** Своя запись или ход скачивания: показать, не дожидаясь чтения. */
	update(id: string, change: (group: Group) => Group): void {
		this.groups = this.groups?.map((g) => (g.id === id ? change(g) : g)) ?? null;
	}

	load = () => Promise.all([this.loadGroups(), ...this.#aux.map((read) => read())]).then(() => {});

	start(): () => void {
		void this.load();
		const off = [
			onResourceInvalidated('firc.data', () => void this.load()),
			onResourceInvalidated('firc.status', () => void this.load()),
		];
		return () => off.forEach((stop) => stop());
	}

	async toggle(id: string, on: boolean): Promise<void> {
		if (this.pending.has(id)) return;
		this.pending = new Set([...this.pending, id]);
		this.actionError = null;
		try {
			// Свежие имя и цель: прочитанные раньше затёрли бы чужую правку.
			const group = (await listGroups(false)).find((g) => g.id === id);
			if (group) await putGroup(id, { ...patchOf(group), enable: on });
		} catch (e) {
			this.actionError = e;
		}
		await this.load();
		this.pending = new Set([...this.pending].filter((x) => x !== id));
	}

	/** `to` — новое место, с нуля. */
	async move(id: string, to: number): Promise<void> {
		const before = this.groups;
		const group = before?.find((g) => g.id === id);
		// Перестановка пишет весь набор: рядом с другой своей правкой она вернула бы старое.
		if (!before || !group || this.moving || this.pending.size) return;
		const next = before.filter((g) => g !== group).toSpliced(to, 0, group);
		this.moving = true;
		this.actionError = null;
		this.groups = next;
		try {
			const fresh = new Map((await listGroups(false)).map((g) => [g.id, g]));
			// Набор пишется целиком: при чужом добавлении или удалении прежний порядок стёр бы группу.
			if (fresh.size !== next.length || !next.every((g) => fresh.has(g.id))) {
				this.groups = before;
				this.actionError = CHANGED;
			} else await putGroups(next.map((g) => patchOf(fresh.get(g.id)!)));
		} catch (e) {
			this.groups = before;
			this.actionError = e;
		}
		this.moving = false;
		await this.load();
	}
}
