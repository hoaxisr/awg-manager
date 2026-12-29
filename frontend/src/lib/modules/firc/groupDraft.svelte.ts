// Черновик группы: правки лежат отдельно от прочитанного, поэтому чужие изменения других полей видны сразу,
// а перечитывание своих правок не затирает.
import { ApiError } from '$lib/api/core';
import { same, wireOf, type Field } from './groupEdit';
import type { GroupsStore } from './groups.svelte';
import { getRule, patchOf, putGroup, putRule, type GroupEdit } from './groupsApi';
import type { Group } from './groupTypes';

export interface Refused {
	/** Как его назвал `fircd`: `check`, `rules[2].answer`; пусто — отказ не о поле. */
	field: string;
	error: unknown;
}

export class GroupDraft {
	#patch = $state.raw<GroupEdit>({});
	/** Какими были правленые поля, когда их начали править. */
	#from = $state.raw<GroupEdit>({});
	saving = $state(false);
	refused = $state.raw<Refused | null>(null);
	/** Правила, выключатели которых пишутся. */
	toggling = $state.raw<ReadonlySet<string>>(new Set());

	constructor(
		private readonly store: GroupsStore,
		private readonly id: string,
	) {}

	/** Сохранённое; `null` — группы нет. */
	base = $derived.by(() => this.store.groups?.find((g) => g.id === this.id) ?? null);
	draft = $derived.by((): Group | null => {
		if (!this.base) return null;
		const live = new Map(this.base.lists?.map((l) => [l.id, l]));
		// Скачивание идёт и под черновиком: его ход — из прочитанного.
		const lists = this.#patch.lists?.map((l) => ({ ...l, ...live.get(l.id), url: l.url, interval: l.interval, fetchVia: l.fetchVia }));
		return { ...this.base, ...this.#patch, ...(lists && { lists }) };
	});
	dirty = $derived(this.base !== null && Object.keys(this.#patch).length > 0);
	/** То же поле изменил кто-то другой. */
	conflict = $derived(!this.saving && this.toggling.size === 0 && this.#overtaken());

	#fields = () => Object.keys(this.#patch) as Field[];

	#overtaken(): boolean {
		const { base } = this;
		return base !== null && this.#fields().some((f) => !same(f, base[f], this.#from[f]) && !same(f, base[f], this.#patch[f]));
	}

	isEdited = (field: Field) => field in this.#patch;

	edit = (change: GroupEdit): void => {
		if (!this.base || this.saving) return;
		const patch = { ...this.#patch };
		const from = { ...this.#from };
		for (const f of Object.keys(change) as Field[]) {
			if (!(f in from)) Object.assign(from, { [f]: this.base[f] });
			// Вернули как было — поле больше не правят.
			if (same(f, change[f], from[f])) {
				delete patch[f];
				delete from[f];
			} else Object.assign(patch, { [f]: change[f] });
		}
		this.#patch = patch;
		this.#from = from;
		this.refused = null;
	};

	cancel = (): void => {
		this.#patch = {};
		this.#from = {};
		this.refused = null;
	};

	/** `force` — поверх чужих изменений. */
	async save(force = false): Promise<void> {
		if (this.saving || this.toggling.size || !this.dirty) return;
		this.saving = true;
		this.refused = null;
		try {
			// Свежие имя и цель: без них `fircd` стёр бы их, прочитанные раньше затёрли бы чужую правку.
			await this.store.loadGroups();
			if (this.store.error) throw this.store.error;
			const { base } = this;
			if (!base || (!force && this.#overtaken())) return;
			const next = { ...base, ...this.#patch };
			await putGroup(this.id, { ...patchOf(next), ...wireOf(this.#patch, this.#fields()) });
			this.store.update(this.id, () => this.draft!);
			this.cancel();
		} catch (e) {
			const field = e instanceof ApiError && e.code === 'firc.daemon' ? e.details?.field : undefined;
			this.refused = { field: typeof field === 'string' ? field : '', error: e };
		} finally {
			this.saving = false;
		}
		await this.store.load();
	}

	/** Выключатель правила пишется сразу, мимо черновика; у ещё не сохранённого правила — в черновик. */
	async toggleRule(rule: string, on: boolean): Promise<void> {
		if (this.toggling.has(rule) || this.saving) return;
		const flip = (group: GroupEdit): GroupEdit =>
			group.rules ? { ...group, rules: group.rules.map((r) => (r.id === rule ? { ...r, enable: on } : r)) } : group;
		if (!this.base?.rules?.some((r) => r.id === rule)) return this.edit({ rules: flip(this.draft ?? {}).rules });
		this.toggling = new Set([...this.toggling, rule]);
		this.store.actionError = null;
		try {
			const fresh = await getRule(this.id, rule);
			await putRule(this.id, { ...fresh, enable: on });
			this.store.update(this.id, (g) => ({ ...g, rules: flip(g).rules }));
			this.#patch = flip(this.#patch);
			this.#from = flip(this.#from);
		} catch (e) {
			this.store.actionError = e;
		}
		await this.store.load();
		this.toggling = new Set([...this.toggling].filter((x) => x !== rule));
	}
}
