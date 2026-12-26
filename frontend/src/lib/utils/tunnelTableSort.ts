export const AWG_TUNNEL_SORT_DEFAULTS = {
	name: true,
	status: false,
	endpoint: true,
	traffic: false,
	handshake: false,
} as const;

export function compareString(a: string | null | undefined, b: string | null | undefined): number {
	return String(a ?? '').localeCompare(String(b ?? ''), 'ru', { sensitivity: 'base', numeric: true });
}

export function compareNullableNumber(
	a: number | null | undefined,
	b: number | null | undefined,
	nullsLast = true,
): number {
	const aNull = a === null || a === undefined || Number.isNaN(a);
	const bNull = b === null || b === undefined || Number.isNaN(b);
	if (aNull && bNull) return 0;
	if (aNull) return nullsLast ? 1 : -1;
	if (bNull) return nullsLast ? -1 : 1;
	return a - b;
}

export function applyDirection(result: number, asc: boolean): number {
	return asc ? result : -result;
}
