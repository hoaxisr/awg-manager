import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const t = { id: 't1', name: 'A', status: 'running', enabled: true };
	return { tunnels: writable({ data: { tunnels: [t], external: [], system: [] }, loading: false, error: null }) };
});
vi.mock('$lib/stores/traffic', () => ({
	getTotalTrafficRates: () => ({ rx: [0, 125000], tx: [0, 12500] }),
	getTotalTrafficBytes: () => ({ rx: 2048, tx: 1024 }),
	loadHistory: vi.fn(),
	subscribeTraffic: () => () => {},
}));

import TrafficCard from './TrafficCard.svelte';

describe('TrafficCard', () => {
	it('четыре значения под графиком и ссылка на монитор трафика', () => {
		render(TrafficCard);
		for (const l of ['Приём', 'Отдача', 'Принято', 'Отправлено']) expect(screen.getByText(l)).toBeTruthy();
		expect(screen.getByText('2 KB')).toBeTruthy();
		expect(screen.getByText('1 KB')).toBeTruthy();
		const a = screen.getByRole('link', { name: 'Монитор трафика' });
		expect(a.getAttribute('href')).toBe('/traffic');
	});
});
