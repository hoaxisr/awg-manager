// Найденное поиском и его настройки: читаются при открытии, по `firc.data` и `firc.status` и после своей правки.
import { latest } from '$lib/utils/latest';
import * as api from './autolistApi';
import type { Address, AutolistSettings, AutolistState } from './autolistApi';
import { FircStore } from './fircStore.svelte';
import { listHosts } from './groupsApi';
import type { Hosts } from './groupTypes';

export class AutolistStore extends FircStore {
	/** `null` — ещё не прочитано. */
	state = $state.raw<AutolistState | null>(null);
	settings = $state.raw<AutolistSettings | null>(null);
	hosts = $state.raw<Hosts>({ hosts: [] });
	/** Отказ чтения. */
	error = $state.raw<unknown>(null);

	#changed: () => unknown;
	#read = latest(
		() => Promise.all([api.getAutolist(), api.getSettings()]),
		([state, settings]) => {
			this.state = state;
			this.settings = settings;
			this.error = null;
		},
		(e) => (this.error = e),
	);
	// Без имён устройства видны адресами.
	#readHosts = latest(listHosts, (hosts) => (this.hosts = hosts), () => {});

	/** `changed` — перечитать группы: поиск пишет в них правила. */
	constructor(changed: () => unknown = () => {}) {
		super();
		this.#changed = changed;
	}

	load = () => Promise.all([this.#read(), this.#readHosts()]).then(() => {});
	// Вместе: закладка показывает найденное рядом с тем, что с ним делать.
	protected byPart = { autolist: this.#read, settings: this.#read };

	setEnabled = (on: boolean) => this.act('enabled', () => api.putSetting('enabled', on));
	setMode = (mode: AutolistSettings['mode']) => this.act('mode', () => api.putSetting('mode', mode));
	setGroup = (group: string) => this.act('group', () => api.putSetting('group', group));

	add = (domain: string) => this.#write(domain, () => api.addCandidate(domain));
	dismiss = (domain: string) => this.act(domain, () => api.dismissCandidate(domain));
	probe = (key: string, host: string) => this.act(key, () => api.probeHost(host));
	recheck = () => this.act('recheck', api.recheckAdded);

	never(domain: string) {
		return this.act(domain, async () => {
			// Свежий список: прочитанный раньше потерял бы чужие исключения.
			const { exclude } = await api.getSettings();
			await api.putSetting('exclude', [...new Set([...exclude, domain])]);
			await api.dismissCandidate(domain);
		});
	}

	remove(group: string, rule: string, domain: string) {
		return this.#write(domain, async () => {
			await api.deleteRule(group, rule);
			// Иначе тот же сайт сразу предложат снова. После перезапуска `fircd` его в найденных нет.
			if (this.state?.candidates.some((c) => c.domain === domain)) await api.dismissCandidate(domain);
		});
	}

	addAddress = (key: string, group: string, a: Address) => this.#write(key, () => api.addAddressRule(group, a));
	dismissAddress = (key: string, a: Address) => this.act(key, () => api.dismissAddress(a));

	#write(key: string, job: () => Promise<unknown>) {
		return this.act(key, async () => {
			try {
				await job();
			} finally {
				await this.#changed();
			}
		});
	}
}
