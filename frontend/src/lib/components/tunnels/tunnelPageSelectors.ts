// Отбор для списков с поиском и задержками: туннели, участники подписок.

export function matchQuery(values: Array<string | null | undefined>, query: string): boolean {
	const q = query.trim().toLowerCase();
	if (!q) return true;
	return values.some((value) => String(value ?? '').toLowerCase().includes(q));
}
