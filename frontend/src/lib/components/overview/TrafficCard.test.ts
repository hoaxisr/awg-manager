import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const history = vi.fn();
const list = vi.hoisted(() => ({ set: (_: unknown[]) => {} }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getTraffic: () => history() }));
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: async () => [] }));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const tunnels = writable({ data: [] as unknown[] });
	list.set = (data) => tunnels.set({ data });
	return { tunnels };
});

import { moduleTunnels } from '$lib/stores/moduleTunnels';
import { moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';
import TrafficCard from './TrafficCard.svelte';

const series = (rx: number[], rxTotal: number) => ({ rx, tx: rx.map(() => 0), rxTotal, txTotal: 0 });
const values = (c: HTMLElement) => [...c.querySelectorAll('dd')].map((e) => e.textContent);

beforeEach(() => {
	moduleTunnels.applyMutationResponse([]);
	history.mockReset().mockResolvedValue({
		step: 10,
		start: 1000,
		tunnels: { a: series([0, 1_250_000], 1024), b: series([0, 1_375_000], 2048), off: series([0, 9e9], 9e9) },
	});
});

describe('TrafficCard', () => {
	// Мутации: суммировать все; брать не последний интервал.
	it('сумма только включённых', async () => {
		list.set([
			{ id: 'a', enabled: true },
			{ id: 'b', enabled: true },
			{ id: 'off', enabled: false },
		]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['2,1 Мбит/с', '0 бит/с', '3 КБ', '0 Б']));
		expect(container.querySelector('.t-start')?.textContent).toMatch(/^\d\d:\d\d$/);
	});

	// Мутации: без туннелей компонентов; вместе с выключенными.
	it('туннели компонентов — в той же сумме', async () => {
		list.set([{ id: 'a', enabled: true }]);
		moduleTunnels.applyMutationResponse([moduleTunnel({ id: 'b' }), moduleTunnel({ id: 'off', enabled: false })]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['2,1 Мбит/с', '0 бит/с', '3 КБ', '0 Б']));
	});

	it('включённых туннелей нет — пустое состояние', () => {
		list.set([{ id: 'off', enabled: false }]);
		render(TrafficCard);
		expect(screen.getByText('Нет включённых туннелей')).toBeTruthy();
	});
});
