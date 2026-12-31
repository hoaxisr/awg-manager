// Часть карточки туннеля, которой ведает PhobosWG: черновик полей «Маскировки» поверх состояния компонента и
// сохранение. Сервер живёт в записи туннеля — его даёт карточка.
import { isDirty, mergeForm } from '$lib/utils/formDraft';
import { fieldOf } from '$lib/utils/fieldError';
import { reasonText } from '$lib/utils/failure';
import { m } from '$lib/i18n';
import { saveTunnel, type Row } from './api';
import { bodyOf, formOf, RANGES, type FieldName, type Form } from './form';
import { phobosState } from './state.svelte';

/** Отказ сохранения: `field` — поле на странице, `null` — общий. */
export interface Refusal {
	field: FieldName | null;
	text: string;
}

const FIELDS: ReadonlySet<string> = new Set(['server', 'key', 'masking', 'relayPort', ...Object.keys(RANGES)]);

function fieldText(field: FieldName): string | null {
	if (field === 'key') return m.m_phobos_key_bad();
	if (field === 'server') return m.m_phobos_server_bad();
	return field === 'masking' ? null : RANGES[field]();
}

export class PhobosCard {
	row = $state.raw<Row | null>(null);
	form = $state<Form | null>(null);
	base = $state<Form | null>(null);
	refused = $state.raw<Refusal | null>(null);

	get dirty(): boolean {
		return !!this.form && !!this.base && isDirty(this.form, this.base);
	}

	/** Свежее состояние: тронутые поля остаются за человеком. Другой туннель — всё заново. */
	sync(row: Row | null): void {
		if (row && this.row?.id === row.id && this.form && this.base) mergeForm(this.form, this.base, formOf(row));
		else {
			this.base = row && formOf(row);
			this.form = this.base && { ...this.base };
			this.refused = null;
		}
		this.row = row;
	}

	discard(): void {
		if (this.base) this.form = { ...this.base };
		this.refused = null;
	}

	/** `false` — не принято, причина в `refused`; введённое остаётся. */
	async save(server: string): Promise<boolean> {
		const { row, form } = this;
		if (!row || !form) return false;
		this.refused = null;
		const sent = { ...form };
		const made = bodyOf(sent, row, server);
		if ('field' in made) {
			this.refused = { field: made.field, text: fieldText(made.field) ?? '' };
			return false;
		}
		try {
			await saveTunnel(row.id, made.body);
		} catch (e) {
			const named = fieldOf(e);
			const field = named && FIELDS.has(named) ? (named as FieldName) : null;
			this.refused = { field, text: (field && fieldText(field)) || reasonText(e) };
			return false;
		}
		// Ключ в форме не держим; набранное во время запроса остаётся.
		if (this.form?.key === sent.key) this.form.key = '';
		this.base = { ...sent, key: '' };
		await phobosState.refetch();
		return true;
	}
}
