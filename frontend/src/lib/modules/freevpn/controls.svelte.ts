// Действия над подключением, одинаковые у всех VPN страницы: выключатель, «Если связь пропала», история смен.
import { notifications } from '$lib/stores/notifications';
import { saveCheck, setAutoswap, setTunnelEnabled, type CheckPatch } from './api';
import { apiErrorMessage } from './errors';
import type { FreeVpnState } from './state.svelte';

export const notifyFailed = (e: unknown) => void notifications.error(apiErrorMessage(e));

export class TunnelControls {
	/** Подключение, чей выключатель ждёт ответа. */
	toggling = $state<string | null>(null);
	/** Подключения, у которых открыты «Если связь пропала» и «Смены сервера». */
	tuning = $state('');
	history = $state('');
	saving = $state(false);
	#autoStopping = $state(false);

	#st: FreeVpnState;
	constructor(st: FreeVpnState) {
		this.#st = st;
	}

	/** Свойства `VpnDetail` для подключения. */
	for(id: string) {
		return {
			toggling: this.toggling === id,
			stopping: this.#autoStopping,
			ontoggle: (on: boolean) => this.toggle(id, on),
			onautooff: () => this.#autoOff(id),
			ontune: () => void (this.tuning = id),
			onhistory: () => void (this.history = id),
		};
	}

	toggle = async (id: string, on: boolean): Promise<void> => {
		if (this.toggling !== null) return;
		this.toggling = id;
		try {
			await setTunnelEnabled(id, on);
		} catch (e) {
			notifyFailed(e);
		}
		await this.#st.reloadTunnels();
		this.toggling = null;
	};

	async #autoOff(id: string): Promise<void> {
		this.#autoStopping = true;
		try {
			void this.#st.applyAutoswap(await setAutoswap(id, false));
		} catch (e) {
			notifyFailed(e);
		} finally {
			this.#autoStopping = false;
		}
	}

	async saveTuning(change: { enabled?: boolean; check?: CheckPatch }): Promise<void> {
		const id = this.tuning;
		this.saving = true;
		try {
			if (change.check) {
				await saveCheck(id, change.check);
				void this.#st.reloadTunnels();
			}
			if (change.enabled !== undefined) void this.#st.applyAutoswap(await setAutoswap(id, change.enabled));
			this.tuning = '';
		} catch (e) {
			notifyFailed(e);
		} finally {
			this.saving = false;
		}
	}
}
