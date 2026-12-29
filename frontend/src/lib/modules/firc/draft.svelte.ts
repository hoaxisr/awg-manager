// Черновик одной сущности (группы, туннеля): правки лежат отдельно от прочитанного, поэтому чужие изменения других
// полей видны сразу, а перечитывание своих правок не затирает.
import { refusedField } from './errors';

export interface Refused {
	/** Как его назвал `fircd`: `check`, `rules[2].answer`; пусто — отказ не о поле. */
	field: string;
	error: unknown;
}

export abstract class Draft<T extends object> {
	protected patch = $state.raw<Partial<T>>({});
	/** Какими были правленые поля, когда их начали править. */
	#from = $state.raw<Partial<T>>({});
	saving = $state(false);
	refused = $state.raw<Refused | null>(null);

	/** Сохранённое; `null` — такого нет. */
	abstract readonly base: T | null;
	/** Идёт своя запись мимо черновика. */
	protected abstract busy(): boolean;
	protected abstract same(field: keyof T, a: T[keyof T] | undefined, b: T[keyof T] | undefined): boolean;
	/** Свежее чтение: записывать поверх прочитанного раньше — затирать чужое. */
	protected abstract reread(): Promise<void>;
	/** `fields` — правленые. */
	protected abstract write(base: T, patch: Partial<T>, fields: (keyof T)[]): Promise<void>;
	protected abstract reload(): Promise<void>;

	/** Сохранённое с правками. */
	draft = $derived.by((): T | null => (this.base ? this.merge(this.base) : null));
	dirty = $derived.by(() => this.base !== null && Object.keys(this.patch).length > 0);
	/** То же поле изменил кто-то другой. */
	conflict = $derived.by(() => !this.saving && !this.busy() && this.#overtaken());

	protected merge(base: T): T {
		return { ...base, ...this.patch };
	}

	protected fields = () => Object.keys(this.patch) as (keyof T)[];

	#overtaken(): boolean {
		const { base } = this;
		return base !== null && this.fields().some((f) => !this.same(f, base[f], this.#from[f]) && !this.same(f, base[f], this.patch[f]));
	}

	isEdited = (field: keyof T) => field in this.patch;

	/** `seen` — что было на экране, когда правку начали (окно открыли); без него — сохранённое сейчас. */
	edit = (change: Partial<T>, seen?: T): void => {
		if (!this.base || this.saving) return;
		const patch = { ...this.patch };
		const from = { ...this.#from };
		for (const f of Object.keys(change) as (keyof T)[]) {
			if (!(f in from)) from[f] = (seen ?? this.base)[f];
			// Вернули как было — поле больше не правят.
			if (this.same(f, change[f], from[f])) {
				delete patch[f];
				delete from[f];
			} else patch[f] = change[f];
		}
		this.patch = patch;
		this.#from = from;
		this.refused = null;
	};

	/** Записано мимо черновика: правки перестраиваются вместе с тем, от чего они начаты. */
	protected rebase(change: (part: Partial<T>) => Partial<T>): void {
		this.patch = change(this.patch);
		this.#from = change(this.#from);
	}

	cancel = (): void => {
		this.patch = {};
		this.#from = {};
		this.refused = null;
	};

	/** `force` — поверх чужих изменений. */
	async save(force = false): Promise<void> {
		if (this.saving || this.busy() || !this.dirty) return;
		this.saving = true;
		this.refused = null;
		try {
			await this.reread();
			const { base } = this;
			if (!base || (!force && this.#overtaken())) return;
			await this.write(base, this.patch, this.fields());
			this.cancel();
		} catch (e) {
			this.refused = { field: refusedField(e) ?? '', error: e };
		} finally {
			this.saving = false;
		}
		await this.reload();
	}
}
