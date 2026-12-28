// Черновик «Настроек панели»: помнит только тронутое — остальное идёт за сервером и браузером.
import { getSettings, putAuth } from '$lib/api/coreSettings';
import { Request } from '$lib/utils/request.svelte';
import { dateFormat, locale, m, type DateFormat, type Locale } from '$lib/i18n';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { Loaded } from '$lib/utils/loaded.svelte';
import { onTabVisible } from '$lib/utils/onTabVisible';

export interface Fields {
	locale: Locale;
	dateFormat: DateFormat;
	sessionTtlHours: number;
}

/** Срок, заданный через API, — отдельной строкой: страница не подменяет его молча. */
export function ttlOptions(current: number): { value: string; label: string }[] {
	const known = [
		{ value: '24', label: m.settings_ttl_day() },
		{ value: '168', label: m.settings_ttl_week() },
		{ value: '720', label: m.settings_ttl_month() },
	];
	if (known.some((o) => o.value === String(current))) return known;
	return [...known, { value: String(current), label: m.settings_ttl_hours({ hours: current }) }];
}

export class SettingsDraft {
	server = new Loaded(getSettings);
	writing = new Request();
	#edits = $state.raw<Partial<Fields>>({});

	get auth() {
		return this.server.data?.auth ?? null;
	}

	get saved(): Fields {
		return {
			locale: locale.current,
			dateFormat: dateFormat.current,
			sessionTtlHours: this.auth?.sessionTtlHours ?? 24,
		};
	}

	get draft(): Fields {
		return { ...this.saved, ...this.#edits };
	}

	get dirty(): boolean {
		const saved = this.saved;
		return Object.entries(this.#edits).some(([k, v]) => saved[k as keyof Fields] !== v);
	}

	set<K extends keyof Fields>(key: K, value: Fields[K]): void {
		const next = { ...this.#edits, [key]: value };
		if (value === this.saved[key]) delete next[key];
		this.#edits = next;
	}

	reset = (): void => {
		this.#edits = {};
		this.writing.error = null;
	};

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const reload = () => void this.server.reload();
		const off = [onResourceInvalidated('settings', reload), onTabVisible(reload)];
		reload();
		return () => {
			for (const fn of off) fn();
		};
	}

	/** `true` — записано. */
	async save(): Promise<boolean> {
		const next = this.draft;
		return this.writing.run(async () => {
			if (next.sessionTtlHours !== this.saved.sessionTtlHours) {
				const auth = await putAuth({ sessionTtlHours: next.sessionTtlHours });
				this.server.set({ ...this.server.data!, auth });
			}
			// Язык и формат даты живут в браузере; после отказа записи не меняются.
			if (next.locale !== locale.current) locale.set(next.locale);
			if (next.dateFormat !== dateFormat.current) dateFormat.set(next.dateFormat);
			this.#edits = {};
		});
	}
}
