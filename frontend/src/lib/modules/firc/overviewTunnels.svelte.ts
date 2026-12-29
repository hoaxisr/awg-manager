// Стор прокси FIRC для «Обзора»: читает только то, что видно в строке, а пишет как страница.
import { latest } from '$lib/utils/latest';
import { listGroups } from './groupsApi';
import { TunnelsStore } from './tunnels.svelte';
import { readStates } from './tunnelsApi';

export class OverviewTunnels extends TunnelsStore {
	/** Без групп выключать нечем спросить. */
	groupsRead = $state(false);

	#states = latest(readStates, (v) => (this.states = v), () => {});
	#groups = latest(
		() => listGroups(false),
		(v) => {
			this.groups = v;
			this.groupsRead = true;
		},
		() => {},
	);

	override load = () => Promise.all([this.loadTunnels(), this.#states(), this.#groups()]).then(() => {});
	protected override byPart = {
		tunnels: () => Promise.all([this.loadTunnels(), this.#states()]),
		groups: () => this.#groups(),
	};
}
