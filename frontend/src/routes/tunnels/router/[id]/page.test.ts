// Карточка туннеля роутера: состояние, маскировка, отказы, перечитывание по подсказке.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { ApiError } from '$lib/api/core';
import type { RouterAsc, RouterTunnelCard } from '$lib/api/routerTunnels';

const h = vi.hoisted(() => ({
	get: vi.fn(),
	list: vi.fn(),
	putAsc: vi.fn(),
	testConnectivity: vi.fn(),
	names: vi.fn(),
	success: vi.fn(),
	error: vi.fn(),
}));
vi.mock('$lib/api/routerTunnels', () => ({ getRouterTunnel: h.get, listRouterTunnels: h.list, putAsc: h.putAsc }));
vi.mock('$lib/api/tunnels', () => ({ BODY_MAX: 4096, testConnectivity: h.testConnectivity }));
vi.mock('$lib/api/externalAccess', () => ({ listPublications: h.names }));
vi.mock('$lib/api/speedtest', () => ({ getSpeedtest: () => new Promise(() => {}) }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ params: { id: 'Wireguard3' }, url: new URL('http://localhost/tunnels/router/Wireguard3') }) };
});

import { event } from '$lib/test-utils/coreStream';
import Page from './+page.svelte';

const asc = (over: Partial<RouterAsc> = {}): RouterAsc => ({
	jc: 5, jmin: 40, jmax: 120, s1: 58, s2: 91, s3: 0, s4: 0,
	h1: '148203311', h2: '902114837', h3: '1530092718', h4: '2047731152',
	i1: '<r 16>', i2: '', i3: '', i4: '', i5: '', ...over,
});
const card = (over: Partial<RouterTunnelCard> = {}): RouterTunnelCard => ({
	id: 'Wireguard3', name: 'Франция', awg: true, endpoint: '203.0.113.20:443', state: 'running', asc: asc(), awg3: false, ...over,
});

const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const type = (label: string, value: string) => fireEvent.input(field(label), { target: { value } });
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const maybe = (name: string | RegExp) => screen.queryByRole('button', { name });
const open = async () => {
	render(Page);
	await screen.findByRole('heading', { level: 1, name: 'Франция' });
};
const hint = async () => {
	await event('router-tunnels');
	flushSync();
};

beforeEach(() => {
	vi.useFakeTimers({ shouldAdvanceTime: true });
	vi.resetAllMocks();
	h.get.mockResolvedValue(card());
	h.list.mockResolvedValue([]);
	h.putAsc.mockResolvedValue(undefined);
	h.names.mockResolvedValue({ keendns: { configured: false }, items: [], foreign: [] });
});
afterEach(() => vi.useRealTimers());

describe('карточка туннеля роутера', () => {
	it('нет чтения — прочерк, не ноль', async () => {
		await open();
		const state = screen.getByRole('region', { name: 'Состояние' });
		const row = (label: string) => within(state).getByText(label).nextElementSibling!.textContent!.trim();
		expect([row('Последняя связь'), row('Трафик'), row('Интерфейс'), row('Сервер')]).toEqual(['—', '—', 'Wireguard3', '203.0.113.20:443']);
	});

	// Мутации: ссылка только у включённого; отказ чтения имён её прячет; имя KeenDNS не доходит.
	it('«Открыть в Keenetic» — и у выключенного, и без имён', async () => {
		h.get.mockResolvedValue(card({ state: 'stopped' }));
		h.names.mockRejectedValue(new ApiError('unavailable', 'x', 503));
		await open();
		expect((await screen.findByRole('link', { name: 'Открыть в Keenetic' })).getAttribute('href')).toBe('http://localhost/');
	});

	it('через KeenDNS роутер — на основном имени', async () => {
		vi.stubGlobal('location', { ...location, hostname: 'awgm.home.keenetic.pro' });
		h.names.mockResolvedValue({ keendns: { configured: true, name: 'home.keenetic.pro' }, items: [], foreign: [] });
		await open();
		expect((await screen.findByRole('link', { name: 'Открыть в Keenetic' })).getAttribute('href')).toBe('https://home.keenetic.pro/');
		vi.unstubAllGlobals();
	});

	it('нули показаны числом, «Сохранить» шлёт все 16 полей', async () => {
		await open();
		expect(field('S3').value).toBe('0');
		expect(maybe('Сохранить')).toBeNull();
		await type('Jc', '7');
		await type('I2', '<t>');
		await type('S4', '');
		expect(screen.getByText('Туннель на несколько секунд отключится')).toBeTruthy();
		await fireEvent.click(button('Сохранить'));
		await waitFor(() => expect(h.putAsc).toHaveBeenCalledWith('Wireguard3', asc({ jc: 7, i2: '<t>' })));
	});

	it('перечитывание не затирает ввод, нетронутое обновляет', async () => {
		await open();
		await type('Jc', '7');
		h.get.mockResolvedValue(card({ asc: asc({ jc: 9, jmin: 41 }) }));
		await hint();
		expect([field('Jc').value, field('Jmin').value]).toEqual(['7', '41']);
		await fireEvent.click(button('Отмена'));
		expect(field('Jc').value).toBe('9');
	});

	it('отказ сохранения — у кнопок, ввод на месте', async () => {
		h.putAsc.mockRejectedValue(new ApiError('invalid_body', 'Jc = 65536: больше 65535', 400));
		await open();
		await type('Jc', '65536');
		await fireEvent.click(button('Сохранить'));
		expect(await screen.findByRole('alert')).toHaveProperty('textContent', expect.stringContaining('Jc = 65536: больше 65535'));
		expect(field('Jc').value).toBe('65536');
		expect(button('Сохранить').disabled).toBe(false);
	});

	it('убрать маскировку — после подтверждения; про 3.x — только когда они есть', async () => {
		h.get.mockResolvedValue(card({ awg3: true }));
		await open();
		expect(screen.getByText(/3\.x заданы и сохранятся/)).toBeTruthy();
		await fireEvent.click(button('Убрать маскировку'));
		const dialog = screen.getByRole('dialog');
		expect(dialog.textContent).toContain('обычным WireGuard');
		expect(dialog.textContent).toContain('AmneziaWG 3.x');
		expect(h.putAsc).not.toHaveBeenCalled();
		h.get.mockResolvedValue(card({ awg: false, awg3: false, asc: asc({ jc: 0, jmin: 0, jmax: 0, s1: 0, s2: 0, h1: '', h2: '', h3: '', h4: '', i1: '' }) }));
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Убрать' }));
		await waitFor(() => expect(h.putAsc).toHaveBeenCalledWith('Wireguard3', {
			jc: 0, jmin: 0, jmax: 0, s1: 0, s2: 0, s3: 0, s4: 0,
			h1: '', h2: '', h3: '', h4: '', i1: '', i2: '', i3: '', i4: '', i5: '',
		}));
		await waitFor(() => expect(maybe('Убрать маскировку')).toBeNull());
		expect(field('Jc').value).toBe('0');
	});

	it('без 3.x подтверждение о них молчит', async () => {
		await open();
		expect(screen.queryByText(/3\.x заданы/)).toBeNull();
		await fireEvent.click(button('Убрать маскировку'));
		expect(screen.getByRole('dialog').textContent).not.toContain('3.x');
	});

	it('из файла берётся только маскировка; файл без неё форму не трогает', async () => {
		await open();
		const pick = (text: string) =>
			fireEvent.change(screen.getByTestId('file-link'), { target: { files: [new File([text], 'a.conf')] } });
		await pick('[Interface]\nPrivateKey = x\n');
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		expect(field('Jc').value).toBe('5');
		await pick('[Interface]\nPrivateKey = x\nJc = 3\nI3 = <t>\n');
		await waitFor(() => expect(field('Jc').value).toBe('3'));
		expect([field('I3').value, field('I1').value]).toEqual(['<t>', '']);
		expect(h.putAsc).not.toHaveBeenCalled();
	});

	it('генератор заполняет I1–I5 и ничего не сохраняет', async () => {
		await open();
		await fireEvent.click(button('Сгенерировать I1–I5'));
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Сгенерировать' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(field('I1').value).not.toBe('<r 16>');
		expect(field('I1').value).not.toBe('');
		expect(h.putAsc).not.toHaveBeenCalled();
	});

	it('проверка связи и замер — только у работающего и подключающегося', async () => {
		h.testConnectivity.mockResolvedValue({ ok: true, latencyMs: 12 });
		await open();
		await fireEvent.click(button('Проверить связь'));
		await waitFor(() => expect(h.testConnectivity).toHaveBeenCalledWith('Wireguard3', 'router-tunnels'));
		expect(button('Измерить скорость')).toBeTruthy();
		h.get.mockResolvedValue(card({ state: 'starting' }));
		await hint();
		expect(maybe('Проверить связь')).toBeTruthy();
		h.get.mockResolvedValue(card({ state: 'stopped' }));
		await hint();
		expect([maybe('Проверить связь'), maybe('Измерить скорость')]).toEqual([null, null]);
	});

	it('записи нет — «Туннеля нет»', async () => {
		h.get.mockRejectedValue(new ApiError('not_found', 'туннеля роутера нет', 404));
		render(Page);
		expect(await screen.findByText('Туннеля нет')).toBeTruthy();
	});

	it('незнакомая маскировка: снять всё равно можно', async () => {
		h.get.mockRejectedValue(new ApiError('unavailable', 'не поддерживается: значение незнакомо', 503));
		h.list.mockResolvedValue([card()]);
		render(Page);
		await fireEvent.click(await screen.findByRole('button', { name: 'Убрать маскировку' }));
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Убрать' }));
		await waitFor(() => expect(h.putAsc).toHaveBeenCalled());
	});
});
