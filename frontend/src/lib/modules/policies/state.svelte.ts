// Состояние модуля: перечитывается по событию и после своей записи, таймеров нет (MODULES.md §6).
import { ApiError } from '$lib/api/core';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { Loaded } from '$lib/utils/loaded.svelte';
import { Request } from '$lib/utils/request.svelte';
import { deletePolicy, editPolicy, getState, setDevices } from './api';
import type { DeviceFailed, Policy, PolicyChange } from './types';

export class PoliciesStore {
	readonly read = new Loaded(getState);

	/** Политика из ответа на запись — раньше, чем придёт новое чтение. */
	take(fresh: Policy) {
		const state = this.read.data;
		if (state) this.read.set({ ...state, policies: state.policies.map((p) => (p.name === fresh.name ? fresh : p)) });
	}

	/** Первая загрузка и подписка; возвращает отписку. */
	start(): () => void {
		void this.read.reload();
		return onResourceInvalidated('policies.state', () => void this.read.reload());
	}
}

export const codeOf = (e: unknown) => (e instanceof ApiError ? e.code : undefined);

/** Введённое в «Основном» и `rev`, который человек видел, когда начал вводить. */
export interface Draft {
	rev: string;
	title?: string;
	standalone?: boolean;
}

/** Записи одной страницы: по одной за раз, после каждой — свежее чтение, и удачной, и нет. */
export class Writes {
	readonly request = new Request();
	/** Отказ «политику изменили»: на странице уже новое состояние. */
	stale = $state(false);
	/** Кому роутер отказал в последней привязке. */
	failed = $state.raw<DeviceFailed[]>([]);
	draft = $state.raw<Draft | null>(null);

	constructor(
		readonly store: PoliciesStore,
		private readonly name = '',
	) {}

	rev(name = this.name): string | undefined {
		return this.store.read.data?.policies.find((p) => p.name === name)?.rev;
	}

	edit(policy: Policy, change: PolicyChange, rev = policy.rev) {
		return this.run(async () => this.store.take(await editPolicy(policy.name, rev, change)));
	}

	remove(policy: Policy) {
		return this.run(() => deletePolicy(policy.name, policy.rev));
	}

	devices(set: Record<string, string | null>) {
		return this.run(async () => (this.failed = (await setDevices(set)).failed));
	}

	/** `true` — принято. */
	private async run(send: () => Promise<unknown>): Promise<boolean> {
		if (this.request.busy) return false;
		this.stale = false;
		this.failed = [];
		const before = this.rev();
		const ok = await this.request.run(async () => {
			try {
				await send();
			} catch (e) {
				const fresh = e instanceof ApiError ? (e.details?.policy as Policy | undefined) : undefined;
				if (fresh) this.store.take(fresh);
				throw e;
			} finally {
				await this.store.read.reload();
			}
		});
		this.stale = codeOf(this.request.error) === 'conflict';
		// Своя запись меняет `rev`: черновику это не чужая правка. Об отказе «изменили» уже сказано — следующее «Сохранить» решает человек.
		const draft = this.draft;
		if (draft && (this.stale || (ok && draft.rev === before))) this.draft = { ...draft, rev: this.rev() ?? draft.rev };
		return ok;
	}
}
