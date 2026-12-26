import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	// Только поля, которые читает карточка.
	const tunnel = (id: string, state: string, rx: number) => ({
		id,
		name: id,
		state,
		rx,
		tx: 0,
		backend: 'kernel',
		interface: { awg: {} },
		check: { state: 'off' },
	});
	return { tunnels: writable({ data: [tunnel('a', 'running', 1024), tunnel('b', 'stopped', 0)] }) };
});
vi.mock('$lib/stores/traffic.svelte', () => ({
	traffic: { data: { tunnels: { a: { rxTotal: 2048, txTotal: 1024 }, b: { rxTotal: 9999, txTotal: 9999 } } } },
}));

import TunnelsCard from './TunnelsCard.svelte';

describe('TunnelsCard: счётчики из потока', () => {
	// Мутации: счётчики только из списка; брать их и у остановленного.
	it('у работающего — свежие, у остановленного их нет', () => {
		const { container } = render(TunnelsCard);
		expect(screen.getByText(/2\sКБ.*1\sКБ/)).toBeTruthy();
		expect(container.querySelectorAll('.rates')).toHaveLength(1);
	});
});
