// Закладка «Прокси»: читается при открытии, по `firc.data` и `firc.status` и после своей правки. Любая правка набора
// собирается из свежего чтения: иначе чужая потерялась бы.
import { list as listCoreTunnels, type Tunnel as CoreTunnel } from '$lib/api/tunnels';
import { latest } from '$lib/utils/latest';
import { FircStore } from './fircStore.svelte';
import { listGroups, listInterfaces } from './groupsApi';
import type { Group, Iface } from './groupTypes';
import { desyncRows, readStates, readTunnels, restartTunnel, writeTunnels } from './tunnelsApi';
import { addedTunnel, missedSites, type NewTunnel } from './tunnelEdit';
import type { TunnelConfig, TunnelLive } from './tunnelTypes';

export class TunnelsStore extends FircStore {
	/** `null` — ещё не прочитаны. */
	tunnels = $state.raw<TunnelConfig[] | null>(null);
	states = $state.raw<TunnelLive[]>([]);
	/** По id обхода: сколько сайтов без способа. */
	missed = $state.raw<Record<string, number>>({});
	groups = $state.raw<Group[]>([]);
	interfaces = $state.raw<Iface[]>([]);
	coreTunnels = $state.raw<CoreTunnel[]>([]);
	error = $state.raw<unknown>(null);

	#reads = [
		latest(
			readTunnels,
			(v) => {
				this.tunnels = v;
				this.error = null;
			},
			(e) => (this.error = e),
		),
		// Остальное — подписи на карточках: без него прокси не прячутся.
		latest(
			async () => {
				const states = await readStates();
				const up = states.filter((s) => s.desyncKeys !== undefined && s.status === 'up');
				const missed = await Promise.all(up.map(async (s) => [s.id, await desyncRows(s.id).then(missedSites, () => 0)] as const));
				return { states, missed: Object.fromEntries(missed) };
			},
			({ states, missed }) => {
				this.states = states;
				this.missed = missed;
			},
			() => {},
		),
		latest(() => listGroups(false), (v) => (this.groups = v), () => {}),
		latest(listInterfaces, (v) => (this.interfaces = v), () => {}),
		latest(listCoreTunnels, (v) => (this.coreTunnels = v), () => {}),
	];

	load = () => Promise.all(this.#reads.map((read) => read())).then(() => {});
	/** Карточкам нужны и туннели, и группы. */
	protected byPart = { tunnels: this.load, groups: this.load };

	/** Один ключ на все записи: две сразу затёрли бы друг друга. */
	#write(change: (fresh: TunnelConfig[]) => TunnelConfig[]): Promise<void> {
		return this.act('write', async () => writeTunnels(change(await readTunnels())));
	}

	toggle = (id: string, on: boolean) => this.#write((all) => all.map((t) => (t.id === id ? { ...t, enable: on } : t)));
	remove = (id: string) => this.#write((all) => all.filter((t) => t.id !== id));
	add = (tunnel: NewTunnel) => this.#write((all) => [...all, addedTunnel(all, tunnel)]);
	restart = (id: string) => this.act('write', () => restartTunnel(id));
}
