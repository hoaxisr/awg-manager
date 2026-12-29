// Черновик «Настроек»: помнит только тронутое — остальное идёт за `fircd`. Читается при открытии закладки,
// по `firc.data` и `firc.status` и после своей записи.
import { ApiError } from '$lib/api/core';
import { latest } from '$lib/utils/latest';
import { listInterfaces } from './groupsApi';
import type { Iface } from './groupTypes';
import { onFircChange } from './onFircChange';
import { sameValue, shownOf, valueOf, type Raw } from './settingKeys';
import { getSettings, putSettings, type SettingsRes, type SettingValue } from './settingsApi';

interface Edit {
	raw: Raw;
	/** Что было записано, когда начали править. */
	base: SettingValue | undefined;
}

export class SettingsDraft {
	/** `null` — ещё не прочитаны. */
	res = $state.raw<SettingsRes | null>(null);
	/** Без них сети названы именами интерфейсов. */
	interfaces = $state.raw<Iface[]>([]);
	/** Отказ чтения; прежнее остаётся. */
	error = $state.raw<unknown>(null);
	saveError = $state.raw<unknown>(null);
	saving = $state(false);
	#edits = $state.raw<Record<string, Edit>>({});

	get saved(): Record<string, SettingValue> {
		return this.res?.settings ?? {};
	}

	get classes(): SettingsRes['classes'] {
		return this.res?.classes ?? {};
	}

	get pendingRestart(): string[] {
		return this.res?.pendingRestart ?? [];
	}

	/** Что уйдёт по «Сохранить». */
	get changed(): Record<string, SettingValue> {
		const saved = this.saved;
		return Object.fromEntries(
			Object.entries(this.#edits)
				.map(([key, edit]) => [key, valueOf(key, edit.raw, saved[key])] as const)
				.filter(([key, value]) => !sameValue(value, saved[key])),
		);
	}

	get dirty(): boolean {
		return Object.keys(this.changed).length > 0;
	}

	/** Тронутое здесь изменили и не здесь. */
	get conflict(): boolean {
		return Object.keys(this.changed).some((key) => !sameValue(this.#edits[key].base, this.saved[key]));
	}

	/** Поле, которое назвал `fircd` в отказе. */
	get refused(): string | null {
		const e = this.saveError;
		const at = e instanceof ApiError && e.code === 'firc.daemon' ? e.details?.field : undefined;
		return typeof at === 'string' ? at : null;
	}

	shown = (key: string): Raw => this.#edits[key]?.raw ?? shownOf(key, this.saved[key]);

	/** Значение, каким оно будет записано. */
	value = (key: string): SettingValue => valueOf(key, this.shown(key), this.saved[key]);

	set = (key: string, raw: Raw): void => {
		const base = key in this.#edits ? this.#edits[key].base : this.saved[key];
		this.#edits = { ...this.#edits, [key]: { raw, base } };
		this.saveError = null;
	};

	cancel = (): void => {
		this.#edits = {};
		this.saveError = null;
	};

	/** Чужая правка замечена, своя остаётся в силе. */
	keep = (): void => {
		this.#edits = Object.fromEntries(
			Object.entries(this.#edits).map(([key, edit]) => [key, { raw: edit.raw, base: this.saved[key] }]),
		);
	};

	#accept(res: SettingsRes): void {
		const old = this.saved;
		// Набранное и возвращённое назад — не правка: иначе чужое новое значение выглядело бы спором.
		this.#edits = Object.fromEntries(
			Object.entries(this.#edits).filter(([key, edit]) => !sameValue(valueOf(key, edit.raw, old[key]), old[key])),
		);
		this.res = res;
		this.error = null;
	}

	#read = latest(
		getSettings,
		(res) => this.#accept(res),
		(e) => (this.error = e),
	);
	#ifaces = latest(listInterfaces, (v) => (this.interfaces = v), () => {});

	load = () => Promise.all([this.#read(), this.#ifaces()]).then(() => {});

	start(): () => void {
		void this.load();
		return onFircChange(this.load);
	}

	async save(): Promise<void> {
		const body = this.changed;
		if (this.saving || !this.res || this.conflict) return;
		this.saving = true;
		this.saveError = null;
		try {
			const { pendingRestart } = await putSettings(body);
			this.#edits = {};
			this.res = { ...this.res, settings: { ...this.res.settings, ...body }, pendingRestart };
		} catch (e) {
			this.saveError = e;
		}
		// И после отказа: при 500 `fircd` мог записать файл.
		await this.load();
		this.saving = false;
	}
}
