// Черновик формы поверх перечитываемой записи. Значения — только простые (строки, числа, флаги):
// поле сравнивается с пришедшим одним `!==`.

export function isDirty<T extends object>(form: T, base: T): boolean {
	return (Object.keys(base) as (keyof T)[]).some((k) => form[k] !== base[k]);
}

/** Пришла свежая запись: тронутые поля остаются за человеком, прочие обновляются. */
export function mergeForm<T extends object>(form: T, base: T, next: T): void {
	for (const k of Object.keys(next) as (keyof T)[]) {
		if (form[k] === base[k]) form[k] = next[k];
		base[k] = next[k];
	}
}
