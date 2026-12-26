// Отбор для списков с поиском и задержками: туннели, участники подписок.

// Последний положительный замер задержки; пустая история и нулевые/отрицательные
// значения (проба не удалась) считаются отсутствием данных.
export function latestPositiveDelay(history: number[]): number | null {
	const latest = history.length > 0 ? history[history.length - 1] : null;
	return latest && latest > 0 ? latest : null;
}

export function matchQuery(values: Array<string | null | undefined>, query: string): boolean {
	const q = query.trim().toLowerCase();
	if (!q) return true;
	return values.some((value) => String(value ?? '').toLowerCase().includes(q));
}
