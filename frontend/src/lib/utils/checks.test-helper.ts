import type { CheckEntry } from '$lib/api/tunnels';

/** Время последней проверки во всех заготовках. */
export const NOW = 1798124135;

/** Запись журнала проверок; время идёт за номером. */
export const entry = (n: number, over: Partial<CheckEntry> = {}): CheckEntry => ({
	n,
	id: 't-plcaaa',
	at: NOW + n * 30,
	ok: true,
	latencyMs: 40,
	colo: 'HEL',
	threshold: 3,
	...over,
});
