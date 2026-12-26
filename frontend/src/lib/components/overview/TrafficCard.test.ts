import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

vi.mock('$lib/stores/legacyTunnels', async () => {
	const { writable } = await import('svelte/store');
	const t = { id: 't1', name: 'A', status: 'running', enabled: true, rxBytes: 4096, txBytes: 3072 };
	return { tunnels: writable({ data: { tunnels: [t], external: [], system: [] }, loading: false, error: null }) };
});
vi.mock('$lib/stores/traffic', () => ({
	getTotalTrafficRates: () => ({ rx: [0, 125000], tx: [0, 12500] }),
	// последняя точка прореженного ряда (125000) отличается от текущей сырой (1300 Б/с = 10.4 Кбит/с)
	getTotalCurrentRate: () => ({ rx: 1300, tx: 0 }),
	getTotalTrafficSpanSec: () => 900,
	// как настоящий: нет SSE-снимка — берём начальные значения из REST-списка
	getTotalTrafficBytes: (_ids: string[], initial: Record<string, { rx: number; tx: number }> = {}) => ({ rx: initial.t1?.rx ?? 0, tx: initial.t1?.tx ?? 0 }),
	loadHistory: vi.fn(),
	subscribeTraffic: () => () => {},
}));

import { formatTime } from '$lib/utils/format';
import TrafficCard from './TrafficCard.svelte';

afterEach(() => vi.useRealTimers());

describe('TrafficCard', () => {
	it('время начала = сейчас минус реальный охват истории', () => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date(2026, 0, 1, 12, 0, 0));
		const { container } = render(TrafficCard);
		expect(container.querySelector('.t-start')?.textContent).toBe(formatTime(new Date(2026, 0, 1, 11, 45, 0).toISOString()));
	});

	it('четыре значения под графиком и ссылка на монитор трафика', () => {
		render(TrafficCard);
		for (const l of ['Приём', 'Отдача', 'Принято', 'Отправлено']) expect(screen.getByText(l)).toBeTruthy();
		expect(screen.getByText('4 КБ')).toBeTruthy();
		expect(screen.getByText('3 КБ')).toBeTruthy();
		const a = screen.getByRole('link', { name: 'Монитор трафика' });
		expect(a.getAttribute('href')).toBe('/traffic');
	});

	it('«Приём/Отдача» — текущая скорость, формат как в легенде графика', () => {
		const { container } = render(TrafficCard);
		const legend = container.querySelector('.chart-legend')?.textContent ?? '';
		expect(legend).toContain('Приём: 10 Кбит/с');
		const dd = [...container.querySelectorAll('dd')].map((e) => e.textContent);
		expect(dd[0]).toBe('10 Кбит/с');
		expect(dd[1]).toBe('0 бит/с');
	});
});
