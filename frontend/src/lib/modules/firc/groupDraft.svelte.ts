// Черновик группы поверх прочитанного у `fircd`.
import { Draft } from './draft.svelte';
import { same, wireOf, type Field } from './groupEdit';
import type { GroupsStore } from './groups.svelte';
import { patchOf, putGroup, type GroupEdit } from './groupsApi';
import type { Group } from './groupTypes';

export class GroupDraft extends Draft<Group> {
	constructor(
		private readonly store: GroupsStore,
		private readonly id: string,
	) {
		super();
	}

	/** Сохранённое; `null` — группы нет. */
	base = $derived.by(() => this.store.groups?.find((g) => g.id === this.id) ?? null);

	protected busy = () => this.store.pending.size > 0;
	protected same = (f: keyof Group, a: unknown, b: unknown) => same(f as Field, a as never, b as never);

	protected merge(base: Group): Group {
		const patch = this.patch as GroupEdit;
		const live = new Map(base.lists?.map((l) => [l.id, l]));
		// Скачивание идёт и под черновиком: его ход — из прочитанного.
		const lists = patch.lists?.map((l) => ({ ...l, ...live.get(l.id), url: l.url, interval: l.interval, fetchVia: l.fetchVia }));
		return { ...base, ...patch, ...(lists && { lists }) } as Group;
	}

	protected async reread() {
		// Свежие имя и цель: без них `fircd` стёр бы их, прочитанные раньше затёрли бы чужую правку.
		await this.store.loadGroups();
		if (this.store.error) throw this.store.error;
	}

	protected async write(base: Group, patch: Partial<Group>, fields: (keyof Group)[]) {
		const next = { ...base, ...patch } as Group;
		await putGroup(this.id, { ...patchOf(next), ...wireOf(patch as GroupEdit, fields as Field[]) });
		this.store.update(this.id, () => this.draft!);
	}

	protected reload = () => this.store.load();

	/** Выключатель правила пишется сразу, мимо черновика; у ещё не сохранённого правила — в черновик. */
	async toggleRule(rule: string, on: boolean): Promise<void> {
		if (this.saving) return;
		const flip = (group: GroupEdit): GroupEdit =>
			group.rules ? { ...group, rules: group.rules.map((r) => (r.id === rule ? { ...r, enable: on } : r)) } : group;
		if (!this.base?.rules?.some((r) => r.id === rule)) return this.edit({ rules: flip((this.draft ?? {}) as GroupEdit).rules });
		await this.store.toggleRule(this.id, rule, on, () => {
			this.store.update(this.id, (g) => ({ ...g, rules: flip(g as GroupEdit).rules }) as Group);
			this.rebase((part) => flip(part as GroupEdit) as Partial<Group>);
		});
	}
}
