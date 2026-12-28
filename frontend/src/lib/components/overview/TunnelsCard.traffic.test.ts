import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, render, screen } from '@testing-library/svelte';

const NOW = 1_798_450_000;

vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	// Только поля, которые читает карточка.
	const tunnel = (id: string, state: string, rx: number, check: object = { state: 'off' }, upSince?: number) => ({
		id,
		name: id,
		state,
		rx,
		tx: 0,
		upSince,
		backend: 'kernel',
		interface: { awg: {} },
		check,
	});
	const silent = { state: 'down', last: { ok: false } };
	return {
		tunnels: writable({
			data: [
				tunnel('работает', 'running', 1024, { state: 'ok', last: { ok: true, latencyMs: 42 } }, 1_798_450_000 - 101_527),
				tunnel('без связи', 'starting', 0, silent),
				tunnel('подключается', 'starting', 512, { state: 'waiting' }, 1_798_449_990),
				tunnel('выключен', 'stopped', 0),
			],
		}),
	};
});
vi.mock('$lib/stores/traffic.svelte', async (original) => {
	const series = (rx: number, tx: number, rxTotal: number, txTotal: number) => ({ rx: [0, rx], tx: [0, tx], rxTotal, txTotal });
	const tunnels = {
		работает: series(3_000_000, 212_500, 2048, 1024),
		'без связи': series(0, 1500, 0, 4096),
		подключается: series(9, 9, 9999, 9999),
		выключен: series(9, 9, 9999, 9999),
	};
	return { ...(await original<object>()), traffic: { data: { step: 10, start: 0, tunnels } } };
});

import TunnelsCard from './TunnelsCard.svelte';

beforeEach(() => {
	vi.useFakeTimers({ now: NOW * 1000 });
});
afterEach(() => {
	vi.useRealTimers();
});

/** Строка туннеля: рядом с состоянием и справа. */
function row(name: string): [string | undefined, string | undefined] {
	const li = screen.getByRole('link', { name }).closest('li')!;
	const text = (cls: string) => li.querySelector(cls)?.textContent?.replace(/\s+/g, ' ').trim();
	return [text('.live'), text('.rates')];
}

// Мутации: счётчики только из списка; скорость, время или задержка у подключающегося и выключенного → красный.
it('строка показывает время, задержку, скорость и объёмы', () => {
	render(TunnelsCard);
	expect(row('работает')).toEqual(['1 дн. 04:12:07 · 42 мс', '↓ 2,4 Мбит/с ↑ 170 Кбит/с Всего ↓ 2 КБ ↑ 1 КБ']);
	expect(row('без связи')).toEqual(['нет ответа', '↓ 0 бит/с ↑ 1,2 Кбит/с Всего ↓ 0 Б ↑ 4 КБ']);
	expect(row('подключается')).toEqual([undefined, 'Всего ↓ 512 Б ↑ 0 Б']);
	expect(row('выключен')).toEqual([undefined, undefined]);
});

// Мутация: часы без тика → красный.
it('время работы идёт само', async () => {
	const { unmount } = render(TunnelsCard);
	await act(() => vi.advanceTimersByTimeAsync(3000));
	expect(row('работает')[0]).toBe('1 дн. 04:12:10 · 42 мс');
	unmount();
	expect(vi.getTimerCount()).toBe(0);
});
