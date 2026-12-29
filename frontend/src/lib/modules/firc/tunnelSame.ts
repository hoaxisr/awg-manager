// Значения полей туннеля одинаковы, если одинаково записываются: порядок ключей и пустое вместо отсутствующего не в счёт.
function canon(value: unknown): unknown {
	if (Array.isArray(value)) return value.length ? value.map(canon) : undefined;
	if (value && typeof value === 'object')
		return Object.fromEntries(
			Object.entries(value)
				.map(([k, v]) => [k, canon(v)] as const)
				.filter(([, v]) => v !== undefined)
				.sort(([a], [b]) => a.localeCompare(b)),
		);
	return value === '' ? undefined : value;
}

export const same = (a: unknown, b: unknown) => JSON.stringify(canon(a)) === JSON.stringify(canon(b));
