// Группы и подписи их целей: читаются при открытии, по `firc.data` и `firc.status` и после своей правки.
import { list as listCoreTunnels, type Tunnel as CoreTunnel } from '$lib/api/tunnels';
import { latest } from '$lib/utils/latest';
import { FircStore } from './fircStore.svelte';
import { listGroups, listInterfaces, listTunnels, patchOf, putGroup, putGroups, putRule, getRule, tunnelStates } from './groupsApi';
import type { Group, Iface, Tunnel, TunnelState } from './groupTypes';

/** Набор групп сменился, пока переставляли: порядок не записан. */
export const CHANGED = 'changed';

export class GroupsStore extends FircStore {
	/** `null` — ещё не прочитаны. */
	groups = $state.raw<Group[] | null>(null);
	interfaces = $state.raw<Iface[]>([]);
	tunnels = $state.raw<Tunnel[]>([]);
	states = $state.raw<TunnelState[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	/** Отказ чтения групп. */
	error = $state.raw<unknown>(null);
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
	#readTunnels = latest(listTunnels, (v) => (this.tunnels = v), () => {});
	#readStates = latest(tunnelStates, (v) => (this.states = v), () => {});
	#loadTunnels = () => Promise.all([this.#readTunnels(), this.#readStates()]);
	#aux = [
		this.#loadTunnels,
		latest(listInterfaces, (v) => (this.interfaces = v), () => {}),
		latest(listCoreTunnels, (v) => (this.coreTunnels = v), () => {}),
	];
	protected byPart = { groups: this.loadGroups, tunnels: this.#loadTunnels };

	/** Своя запись или ход скачивания: показать, не дожидаясь чтения. */
	update(id: string, change: (group: Group) => Group): void {
		this.groups = this.groups?.map((g) => (g.id === id ? change(g) : g)) ?? null;
	}

	load = () => Promise.all([this.loadGroups(), ...this.#aux.map((read) => read())]).then(() => {});

	toggle(id: string, on: boolean): Promise<void> {
		return this.act(id, async () => {
			// Свежие имя и цель: прочитанные раньше затёрли бы чужую правку.
			const group = (await listGroups(false)).find((g) => g.id === id);
			if (group) await putGroup(id, { ...patchOf(group), enable: on });
		});
	}

	/** Действие над несколькими сразу: пока идёт, порядок не меняют. */
	bulk(job: () => Promise<unknown>): Promise<void> {
		return this.act('bulk', job);
	}

	/** `done` — сразу после записи, до чтения. */
	toggleRule(id: string, rule: string, on: boolean, done: () => void): Promise<void> {
		return this.act(rule, async () => {
			await putRule(id, { ...(await getRule(id, rule)), enable: on });
			done();
		});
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
