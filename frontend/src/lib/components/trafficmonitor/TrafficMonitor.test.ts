import '$lib/test-utils/dom';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { deferred } from '$lib/test-utils/deferred';

const getTraffic = vi.hoisted(() => vi.fn());
const list = vi.hoisted(() => ({ set: (_: unknown) => {} }));
// Подписка стора туннелей компонентов — на всю жизнь приложения, а не компонента.
vi.mock('$lib/stores/checkStream', () => ({ followChecks: () => {} }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getTraffic }));
const listGuests = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: listGuests }));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const tunnels = writable<unknown>({ data: [] });
	list.set = tunnels.set;
	return { tunnels };
});

import { moduleTunnels } from '$lib/stores/moduleTunnels';
import { moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';
import { fakeStream } from '$lib/stores/fakeStream';
import TrafficMonitor from './TrafficMonitor.svelte';

const MB = 1024 ** 2;
/** Два столбца по минуте: у `a` 6 и 12 МБ, у `b` — 0 и 2 МБ отдачи. */
const history = (start = 6000) => ({
	step: 60,
	start,
	tunnels: {
		a: { rx: [6 * MB, 12 * MB], tx: [0, 0], rxTotal: 0, txTotal: 0 },
		b: { rx: [0, 0], tx: [0, 2 * MB], rxTotal: 0, txTotal: 0 },
	},
	proxies: [] as { id: string; name: string; href: string; through?: string }[],
});
const event = (end: number) => ({ step: 10, start: end - 10, tunnels: { a: { rx: [0], tx: [0], rxTotal: 0, txTotal: 0 } }, proxies: [] });

const slider = () => screen.getByRole('slider');
const press = (key: string) => fireEvent.keyDown(slider(), { key });
const choose = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const clean = (s: string | null | undefined) => s?.replace(/\s+/g, ' ').trim();
const tip = (c: HTMLElement) => clean(c.querySelector('.tip')?.textContent)?.replace(/^\d\d:\d\d(:\d\d)?–\d\d:\d\d(:\d\d)? /, '');
const rows = () => screen.getAllByRole('listitem').map((r) => clean(r.textContent));

async function shown() {
	const { container } = render(TrafficMonitor);
	await screen.findByRole('slider');
	return container;
}

beforeEach(() => {
	getTraffic.mockReset().mockImplementation(async () => history());
	list.set({ data: [{ id: 'a', name: 'WARP' }, { id: 'b', name: 'Дом' }, { id: 'c', name: 'Дача' }] });
});
afterEach(cleanup);
beforeEach(() => {
	listGuests.mockReset().mockResolvedValue([]);
	moduleTunnels.applyMutationResponse([]);
});

describe('что показано', () => {
	it('speed is an average over the period, traffic is a total', async () => {
		await shown();
		expect(getTraffic.mock.calls).toEqual([['1h']]);
		expect(screen.getByRole('heading').textContent).toBe('Средняя скорость за 1 ч');
		// 18 МБ за 120 с — 1,3 Мбит/с.
		expect(rows()).toEqual(['WARP 90 % ↓ 1,3 Мбит/с ↑ 0 бит/с', 'Дом 10 % ↓ 0 бит/с ↑ 139,8 Кбит/с', 'Дача Нет трафика']);
		await choose('Трафик');
		expect(screen.getByRole('heading').textContent).toBe('Всего за 1 ч');
		expect(rows()).toEqual(['WARP 90 % ↓ 18 МБ ↑ 0 Б', 'Дом 10 % ↓ 0 Б ↑ 2 МБ', 'Дача Нет трафика']);
		expect(screen.getByRole('link', { name: 'Дом' }).getAttribute('href')).toBe('/tunnels/b');
	});

	it('туннели компонентов не прочитались — монитор это говорит', async () => {
		await shown();
		expect(screen.queryByText(/Туннели компонентов не прочитаны/)).toBeNull();
		listGuests.mockRejectedValue(new Error('нет связи'));
		await moduleTunnels.refetch();
		expect(await screen.findByText(/Туннели компонентов не прочитаны/)).toBeTruthy();
		expect(slider()).toBeTruthy();
	});

	it('a share under one percent is not zero', async () => {
		getTraffic.mockResolvedValue({ step: 60, start: 0, tunnels: { a: { rx: [1000 * MB], tx: [0] }, b: { rx: [1], tx: [0] } } });
		await shown();
		expect(rows()[1]).toContain('Дом < 1 %');
	});

	it('no traffic: says so, and nothing to pick', async () => {
		getTraffic.mockResolvedValue({ step: 60, start: 6000, tunnels: { a: { rx: [0, 0], tx: [0, 0] } } });
		const c = await shown();
		expect(screen.getByText('За это время трафика не было')).toBeTruthy();
		await press('ArrowRight');
		expect(tip(c)).toBeUndefined();
	});

	it('no tunnels: offers to add one instead of the chart', async () => {
		list.set({ data: [] });
		render(TrafficMonitor);
		expect(await screen.findByText('Туннелей нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить туннель' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Скорость' })).toBeNull();
	});
});

// Мутации: прокси не в списке; без пометки; идущий через туннель — своей линией; «Туннелей нет» при одних прокси.
it('прокси — линия с пометкой, идущий через туннель — строкой под ним', async () => {
	const base = history();
	getTraffic.mockResolvedValue({
		...base,
		tunnels: { ...base.tunnels, 'firc:us': base.tunnels.a, 'firc:tv': base.tunnels.b },
		proxies: [
			{ id: 'firc:us', name: 'США', href: '/engine/firc/proxy' },
			{ id: 'firc:tv', name: 'Кино', href: '/engine/firc/proxy', through: 'a' },
		],
	});
	list.set({ data: [{ id: 'a', name: 'WARP' }] });
	await shown();
	await choose('Трафик');
	expect(rows()).toEqual(['WARP 50 % ↓ 18 МБ ↑ 0 Б в том числе прокси Кино↓ 0 Б ↑ 2 МБ', 'СШАпрокси 50 % ↓ 18 МБ ↑ 0 Б']);
	expect(screen.getByRole('link', { name: 'Кино' }).getAttribute('href')).toBe('/engine/firc/proxy');
});

// Мутации: вложенный туннель — своей линией; назван прокси.
it('туннель через туннель — строкой под ним', async () => {
	list.set({ data: [{ id: 'a', name: 'WARP', wan: 'auto' }, { id: 'b', name: 'Работа', wan: { tunnel: 'a' } }] });
	await shown();
	await choose('Трафик');
	expect(rows()).toEqual(['WARP 100 % ↓ 18 МБ ↑ 0 Б в том числе туннель Работа↓ 0 Б ↑ 2 МБ']);
	expect(screen.getByRole('link', { name: 'Работа' }).getAttribute('href')).toBe('/tunnels/b');
});

it('туннелей нет, а прокси есть — график', async () => {
	getTraffic.mockResolvedValue({ ...history(), proxies: [{ id: 'a', name: 'США', href: '/engine/firc/proxy' }] });
	list.set({ data: [] });
	await shown();
	expect(screen.queryByText('Туннелей нет')).toBeNull();
});

// Мутация: названия только из стора туннелей ядра → красный.
it('туннель компонента — в легенде под своим названием, со ссылкой на свою карточку', async () => {
	moduleTunnels.applyMutationResponse([moduleTunnel({ id: 'b', name: 'Гость' })]);
	list.set({ data: [{ id: 'a', name: 'WARP' }] });
	await shown();
	expect(screen.getByRole('link', { name: 'Гость' }).getAttribute('href')).toBe('/tunnels/module/b');
	expect(screen.getByRole('link', { name: 'WARP' }).getAttribute('href')).toBe('/tunnels/a');
});

describe('подсказка', () => {
	it('arrows start from the near edge, stop at the ends, Escape hides', async () => {
		const c = await shown();
		await choose('Трафик');
		await press('ArrowLeft');
		expect(tip(c)).toBe('14 МБ WARP 12 МБ Дом 2 МБ Дача 0 Б');
		expect(slider().getAttribute('aria-valuetext')).toMatch(/: 14 МБ$/);
		await press('ArrowRight');
		expect(tip(c)).toMatch(/^14 МБ/);
		await press('ArrowLeft');
		await press('ArrowLeft');
		expect(tip(c)).toMatch(/^6 МБ/);
		await press('Escape');
		expect(tip(c)).toBeUndefined();
		await press('ArrowRight');
		expect(tip(c)).toMatch(/^6 МБ/);
	});

	it('the pointer picks the bar under it; a mouse leaving hides, a finger does not', async () => {
		const c = await shown();
		await choose('Трафик');
		slider().getBoundingClientRect = () => ({ left: 100, width: 200 }) as DOMRect;
		const move = (type: string, clientX: number, pointerType = 'mouse') =>
			fireEvent(slider(), Object.assign(new MouseEvent(type, { clientX, bubbles: true }), { pointerType }));
		await move('pointermove', 150);
		expect(tip(c)).toMatch(/^6 МБ/);
		await move('pointermove', 299);
		expect(tip(c)).toMatch(/^14 МБ/);
		await move('pointerleave', 400);
		expect(tip(c)).toBeUndefined();
		await move('pointerdown', 110, 'touch');
		await move('pointerleave', 110, 'touch');
		expect(tip(c)).toMatch(/^6 МБ/);
	});
});

describe('период', () => {
	it('until the new period is read the old chart is dimmed under its own title', async () => {
		const c = await shown();
		const next = deferred<ReturnType<typeof history>>();
		getTraffic.mockReturnValue(next.promise);
		await choose('24 ч');
		expect(getTraffic).toHaveBeenLastCalledWith('24h');
		expect([c.querySelectorAll('.stale').length, screen.getByRole('heading').textContent]).toEqual([1, 'Средняя скорость за 1 ч']);
		next.resolve(history());
		await waitFor(() => expect(screen.getByRole('heading').textContent).toBe('Средняя скорость за 24 ч'));
		expect(c.querySelector('.stale')).toBeNull();
	});

	it('a failed period says so and can be read again; a failed refresh keeps the chart', async () => {
		await shown();
		getTraffic.mockRejectedValue(new Error('нет ответа'));
		fakeStream.emit('connected', null);
		await waitFor(() => expect(getTraffic).toHaveBeenCalledTimes(2));
		await new Promise((r) => setTimeout(r));
		expect(screen.queryByRole('alert')).toBeNull();
		await choose('3 ч');
		expect((await screen.findByRole('alert')).textContent).toContain('Не удалось получить историю трафика');
		expect(screen.queryByRole('slider')).toBeNull();
		getTraffic.mockImplementation(async () => history());
		await choose('Повторить');
		expect(await screen.findByRole('slider')).toBeTruthy();
	});

	it('reads again when the history has moved far enough for the period', async () => {
		await shown();
		// Прочитанное кончается на 6120.
		fakeStream.emit('traffic', event(6170));
		expect(getTraffic).toHaveBeenCalledTimes(1);
		fakeStream.emit('traffic', event(6180));
		expect(getTraffic).toHaveBeenCalledTimes(2);
		fakeStream.emit('traffic', event(5000));
		expect(getTraffic).toHaveBeenCalledTimes(3);
	});

	it('stops listening when closed', async () => {
		await shown();
		cleanup();
		expect(fakeStream.size()).toBe(0);
	});
});
