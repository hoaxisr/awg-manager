// Поля проверки связи в форме — у карточки туннеля ядра и туннеля компонента.
import type { z } from 'zod';
import type { CheckMethod, CheckSettings } from '$lib/api/tunnels';
import { listOf } from '$lib/schemas/tunnel';

export interface CheckFormFields {
	checkEnabled: boolean;
	checkMethod: CheckMethod;
	checkTarget: string;
	checkInterval: number;
	checkThreshold: number;
	excludeColos: string;
	/** «Убирать из политик доступа» — только у туннелей ядра: у компонента поля нет. */
	checkHold?: boolean;
}

export const checkFields = (c: CheckSettings): CheckFormFields => ({
	checkEnabled: c.enabled,
	checkMethod: c.method,
	checkTarget: c.target,
	checkInterval: c.intervalSec,
	checkThreshold: c.failThreshold,
	excludeColos: c.excludeColos.join(', '),
});

/** Числовое поле: пустое — `null`, как у `bind:value` на `type="number"`. */
export const numberOf = (v: string) => (v === '' ? null : Number(v)) as number;

/** Только изменённое. */
export function checkEdit(form: CheckFormFields, base: CheckFormFields): Partial<CheckSettings> {
	const changed = (k: keyof CheckFormFields) => form[k] !== base[k];
	const check: Partial<CheckSettings> = {};
	if (changed('checkEnabled')) check.enabled = form.checkEnabled;
	if (changed('checkMethod')) check.method = form.checkMethod;
	if (changed('checkTarget')) check.target = form.checkTarget.trim();
	if (changed('checkInterval')) check.intervalSec = Number(form.checkInterval);
	if (changed('checkThreshold')) check.failThreshold = Number(form.checkThreshold);
	if (changed('excludeColos')) check.excludeColos = listOf(form.excludeColos.toUpperCase());
	if (changed('checkHold')) check.hold = form.checkHold;
	return check;
}

/** Ошибки тронутых полей; `depends` — от каких ещё полей зависит проверка поля. */
export function touchedErrors<F extends object>(
	schema: z.ZodType,
	form: F,
	base: F,
	depends: Record<string, (keyof F)[]> = {},
): Partial<Record<string, string[]>> {
	const result = schema.safeParse(form);
	if (result.success) return {};
	const errors: Partial<Record<string, string[]>> = {};
	for (const issue of result.error.issues) {
		const field = String(issue.path[0]);
		if (!(depends[field] ?? [field as keyof F]).some((f) => form[f] !== base[f])) continue;
		(errors[field] ??= []).push(issue.message);
	}
	return errors;
}
