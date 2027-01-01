import { beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';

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
const proxy = (id: string, name: string, through?: string) => ({ id, name, href: '/engine/firc/proxy', through });
const rows = (c: HTMLElement) => [...c.querySelectorAll('li')].map((e) => e.textContent?.replace(/\s+/g, ' ').trim());
const values = (c: HTMLElement) => [...c.querySelectorAll('dd')].map((e) => e.textContent);

beforeEach(() => {
	moduleTunnels.applyMutationResponse([]);
	history.mockReset().mockResolvedValue({
		step: 10,
		start: 1000,
		tunnels: { a: series([0, 1_250_000], 1024), b: series([0, 1_375_000], 2048), off: series([0, 9e9], 9e9) },
		proxies: [],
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
		expect(container.querySelector('li')).toBeNull();
	});

	// Мутации: без туннелей компонентов; вместе с выключенными.
	it('туннели компонентов — в той же сумме', async () => {
		list.set([{ id: 'a', enabled: true }]);
		moduleTunnels.applyMutationResponse([moduleTunnel({ id: 'b' }), moduleTunnel({ id: 'off', enabled: false })]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['2,1 Мбит/с', '0 бит/с', '3 КБ', '0 Б']));
	});

	// Мутации: без прокси в сумме; прокси внутри туннеля — второй раз; в строке «Прокси» не все.
	it('прокси — в сумме и отдельной строкой, идущий через туннель учтён один раз', async () => {
		history.mockResolvedValue({
			step: 10,
			start: 1000,
			tunnels: { a: series([0, 1_250_000], 1024), 'firc:us': series([0, 1_375_000], 2048), 'firc:tv': series([0, 500_000], 512) },
			proxies: [proxy('firc:us', 'США'), proxy('firc:tv', 'Кино', 'a')],
		});
		list.set([{ id: 'a', name: 'Дом', enabled: true }]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['2,1 Мбит/с', '0 бит/с', '3 КБ', '0 Б']));
		expect(rows(container)).toEqual([
			'Туннели ↓ 1 Мбит/с ↑ 0 бит/с Всего ↓ 1 КБ ↑ 0 Б',
			'Прокси ↓ 1,5 Мбит/с ↑ 0 бит/с Всего ↓ 2,5 КБ ↑ 0 Б',
		]);
		expect(screen.getByText(/Прокси «Кино» идёт через туннель «Дом»/)).toBeTruthy();
	});

	// Мутации: сложить оба туннеля; строка «Туннели» — все подряд; примечание только при прокси.
	it('туннель через туннель учтён один раз', async () => {
		list.set([
			{ id: 'a', name: 'Дом', enabled: true, wan: 'auto' },
			{ id: 'b', name: 'Работа', enabled: true, wan: { tunnel: 'a' } },
		]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['1 Мбит/с', '0 бит/с', '1 КБ', '0 Б']));
		expect(container.querySelector('.note')?.textContent).toMatch(/^Туннель «Работа» идёт через туннель «Дом»/);
		history.mockResolvedValue({ ...(await history()), proxies: [proxy('firc:us', 'США')] });
		cleanup();
		const again = render(TrafficCard).container;
		await vi.waitFor(() => expect(rows(again)[0]).toBe('Туннели ↓ 1 Мбит/с ↑ 0 бит/с Всего ↓ 1 КБ ↑ 0 Б'));
	});

	// Мутация: в строке «Прокси» складывать все подряд.
	it('прокси через прокси в строке «Прокси» считается один раз', async () => {
		history.mockResolvedValue({
			step: 10,
			start: 1000,
			tunnels: { 'firc:us': series([0, 0], 2048), 'firc:tv': series([0, 0], 1024) },
			proxies: [proxy('firc:us', 'США'), proxy('firc:tv', 'Кино', 'firc:us')],
		});
		list.set([]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(rows(container)).toEqual(['Прокси ↓ 0 бит/с ↑ 0 бит/с Всего ↓ 2 КБ ↑ 0 Б']));
	});

	// Мутации: без туннелей — пустое состояние; строка «Туннели» из нулей.
	it('туннелей нет, а прокси есть — график и только «Прокси»', async () => {
		history.mockResolvedValue({ step: 10, start: 1000, tunnels: { 'firc:us': series([0, 1_375_000], 2048) }, proxies: [proxy('firc:us', 'США')] });
		list.set([]);
		const { container } = render(TrafficCard);
		await vi.waitFor(() => expect(values(container)).toEqual(['1,1 Мбит/с', '0 бит/с', '2 КБ', '0 Б']));
		expect(rows(container)).toHaveLength(1);
		expect(container.querySelector('.note')).toBeNull();
	});

	// Стор общий: что прокси были, карточка забывает по свежему ответу.
	it('включённых туннелей и прокси нет — пустое состояние', async () => {
		list.set([{ id: 'off', enabled: false }]);
		render(TrafficCard);
		expect(await screen.findByText('Нет включённых туннелей')).toBeTruthy();
	});
});
