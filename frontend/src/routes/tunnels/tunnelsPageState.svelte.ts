// Действия над туннелем: пока запрос идёт, строка занята; новое состояние приносит ядро
// (подсказка `tunnels` перечитывает список), своих переворотов здесь нет.
import * as api from '$lib/api/tunnels';
import type { Tunnel } from '$lib/api/tunnels';
import { listModules, type ModuleRow } from '$lib/api/coreModules';
import type { RowBusy } from '$lib/components/tunnels/sections/awgRows';
import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
import { locale, m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { notifyDeleteFailure, notifyFailure } from '$lib/utils/failure';

export class TunnelsPageState {
	busy = $state<Record<string, RowBusy>>({});
	endpointVisible = $state<Record<string, boolean>>({});
	deleteTarget = $state<Tunnel | null>(null);
	#modules = $state<ModuleRow[]>([]);

	constructor() {
		// Только названия для метки: не пришли — в метке имя модуля.
		void listModules().then(
			(rows) => (this.#modules = rows),
			() => {},
		);
	}

	moduleTitle = (name: string): string => this.#modules.find((r) => r.name === name)?.title[locale.current] ?? name;

	toggleEndpoint = (id: string): void => {
		this.endpointVisible[id] = !this.endpointVisible[id];
	};

	async #run(id: string, kind: RowBusy, job: () => Promise<void>): Promise<void> {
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

	check = (t: Tunnel): void => {
		void this.#run(t.id, 'check', async () => {
			const failed = (reason: string) => m.tunnel_check_failed({ name: t.name, reason });
			try {
				const r = await api.testConnectivity(t.id);
				if (r.ok) notifications.success(m.tunnels_check_ok({ name: t.name, ms: r.latencyMs ?? 0 }));
				else notifications.error(failed(r.reason ?? m.tunnel_state_no_link()));
			} catch (e) {
				notifyFailure(failed, e);
			}
		});
	};

	requestDelete = (t: Tunnel): void => {
		this.deleteTarget = t;
	};

	confirmDelete = (): void => {
		const t = this.deleteTarget;
		if (!t) return;
		this.deleteTarget = null;
		void this.#run(t.id, 'delete', async () => {
			try {
				await api.remove(t.id);
				notifications.success(m.tunnels_deleted_toast({ name: t.name }));
			} catch (e) {
				notifyDeleteFailure(t.name, e);
			}
		});
	};
}
