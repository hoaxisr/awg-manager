// Действия над туннелем: пока запрос идёт, строка занята; новое состояние приносит ядро
// (подсказка `tunnels` перечитывает список), своих переворотов здесь нет.
import type { Tunnel } from '$lib/api/tunnels';
import { fromStore } from 'svelte/store';
import { modules } from '$lib/stores/modules';
import type { RowBusy } from '$lib/components/tunnels/sections/awgRows';
import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
import { removeTunnel } from '$lib/utils/tunnelActions';
import { locale } from '$lib/i18n';
import { phobosTroubles } from '$lib/components/tunnels/phobos/state.svelte';

export class TunnelsPageState {
	busy = $state<Record<string, RowBusy>>({});
	endpointVisible = $state<Record<string, boolean>>({});
	deleteTarget = $state<Tunnel | null>(null);
	#modules = fromStore(modules);

	// Только названия для метки: не пришли — в метке имя модуля.
	moduleTitle = (name: string): string => this.#modules.current.data?.find((r) => r.name === name)?.title[locale.current] ?? name;

	trouble = phobosTroubles();

	toggleEndpoint = (id: string): void => {
		this.endpointVisible[id] = !this.endpointVisible[id];
	};

	async #run(id: string, kind: RowBusy, job: () => Promise<unknown>): Promise<void> {
		if (this.busy[id]) return;
		this.busy[id] = kind;
		try {
			await job();
		} finally {
			delete this.busy[id];
		}
	}

	setEnabled = (t: Tunnel, on: boolean): void => {
		void this.#run(t.id, 'toggle', () => setTunnelEnabled(t, on));
	};

	/** Действие меню строки: пока идёт, строка занята. */
	act = (t: Tunnel, job: (t: Tunnel) => Promise<unknown>): void => {
		void this.#run(t.id, 'action', () => job(t));
	};

	requestDelete = (t: Tunnel): void => {
		this.deleteTarget = t;
	};

	confirmDelete = (): void => {
		const t = this.deleteTarget;
		if (!t) return;
		this.deleteTarget = null;
		this.act(t, removeTunnel);
	};
}
