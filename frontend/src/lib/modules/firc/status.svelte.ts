// Состояние интеграции: читается при открытии, по `firc.status` и после своего действия; опроса нет.
import { ApiError } from '$lib/api/core';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { latest } from '$lib/utils/latest';
import { adopt, disable, enable, getStatus, giveBack, install, restart, upgrade, v1, type FircStatus } from './api';

const ACTIONS = { enable, disable, restart, adopt, giveBack, install, upgrade };

export type ActionKind = keyof typeof ACTIONS;

/** Отдельной службой модуль не владеет и о ней не знает: спрашиваем сам `fircd`. Его отказ — тоже ответ. */
function answers(): Promise<boolean> {
	return v1.get('/system/settings').then(
		() => true,
		(e) => e instanceof ApiError && e.code === 'firc.daemon',
	);
}

async function read(): Promise<{ status: FircStatus; daemonAnswers: boolean | null }> {
	const status = await getStatus();
	const own = status.state === 'ready' && status.owner === 'user';
	return { status, daemonAnswers: own ? await answers() : null };
}

export class FircStatusStore {
	status = $state.raw<FircStatus | null>(null);
	daemonAnswers = $state.raw<boolean | null>(null);
	/** Отказ последнего чтения; прежний ответ остаётся. */
	error = $state.raw<unknown>(null);
	/** Своё действие, которое идёт. */
	busy = $state<ActionKind | null>(null);
	actionError = $state.raw<unknown>(null);

	load = latest(
		read,
		(r) => {
			this.status = r.status;
			this.daemonAnswers = r.daemonAnswers;
			this.error = null;
		},
		(e) => (this.error = e),
	);

	start(): () => void {
		void this.load();
		return onResourceInvalidated('firc.status', () => void this.load());
	}

	async act(kind: ActionKind): Promise<void> {
		if (this.busy) return;
		this.busy = kind;
		this.actionError = null;
		try {
			await ACTIONS[kind]();
		} catch (e) {
			this.actionError = e;
		}
		await this.load();
		this.busy = null;
	}
}
