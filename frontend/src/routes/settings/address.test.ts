// «Адрес панели» на странице настроек: выбор, общая кнопка, переход и отказы.
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { readConfirmHash } from '$lib/utils/panelAddress';

const api = vi.hoisted(() => ({ getSettings: vi.fn(), putAuth: vi.fn(), getListen: vi.fn(), putListen: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => api);
vi.mock('$lib/api/listen', () => api);
const publications = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/externalAccess', () => ({ listPublications: publications }));
const left = vi.hoisted(() => vi.fn());
vi.mock('$lib/utils/leave', () => ({ leave: left }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://localhost/settings') } }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/settings') }) };
});
vi.mock('$app/navigation', () => ({ beforeNavigate: vi.fn(), goto: vi.fn() }));
vi.mock('$lib/stores/coreAuth', () => ({
	coreAuth: { subscribe: (run: (v: unknown) => void) => (run({ method: 'router' }), () => {}) },
}));

import Page from './+page.svelte';

class ResizeObserverStub {
	observe() {}
	unobserve() {}
	disconnect() {}
}
vi.stubGlobal('ResizeObserver', ResizeObserverStub);

const VIEW = {
	port: 2222,
	interfaces: ['Bridge0'],
	addresses: ['127.0.0.1:2222', '192.168.1.1:2222'],
	pending: null as { leftSec: number } | null,
	choices: [
		{ id: 'Bridge0', label: 'Домашняя сеть', address: '192.168.1.1' },
		{ id: 'Bridge1', label: 'Гостевая сеть', address: '10.1.30.1' },
		{ id: 'Bridge2', label: 'Умный дом', address: null },
	],
	fixed: false,
};
let view = structuredClone(VIEW);
const moved = (over = {}) => ({
	token: 'tok',
	leftSec: 60,
	urls: ['http://10.1.30.1:8080', 'http://192.168.1.1:8080'],
	stays: false,
	...over,
});
const refused = (reason: string, message = 'ядро сказало') => new ApiError('conflict', message, 409, { reason });

const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const port = () => screen.getByLabelText<HTMLInputElement>('Порт');
const save = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Сохранить' });
const type = (value: string) => fireEvent.input(port(), { target: { value } });
const shown = async () => {
	const done = render(Page);
	await screen.findByRole('checkbox', { name: 'Домашняя сеть' });
	return done;
};
/** Смена ждёт: прежний выбор строкой, формы и плашек нет. */
const expectWaiting = () => {
	expect(screen.getByText('Сейчас панель работает по адресу http://192.168.1.1:2222')).toBeTruthy();
	expect(screen.queryByLabelText('Порт')).toBeNull();
	expect(screen.queryByRole('checkbox', { name: 'Домашняя сеть' })).toBeNull();
	expect(screen.queryByText(/Отметьте сети/)).toBeNull();
	expect(screen.queryByText(/перестанет открывать/)).toBeNull();
};
const pickTtl = async () => {
	await fireEvent.click(screen.getByLabelText('Выходить, если панель не открывали'));
	await fireEvent.click(screen.getByRole('option', { name: '7 дней' }));
};

beforeEach(() => {
	vi.resetAllMocks();
	view = structuredClone(VIEW);
	api.getSettings.mockResolvedValue({ auth: { sessionTtlHours: 24, apiKey: false } });
	api.putAuth.mockResolvedValue({ sessionTtlHours: 168, apiKey: false });
	api.getListen.mockImplementation(async () => structuredClone(view));
	api.putListen.mockResolvedValue(moved());
	publications.mockResolvedValue({
		keendns: { configured: true, name: 'example.keenetic.pro' },
		items: [],
		foreign: [
			{ name: 'panel', upstream: 'http://192.168.1.1:2222', public: false },
			{ name: 'nas', upstream: 'http://192.168.1.9:2222', public: true },
		],
	});
});
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	// unstubAllGlobals снимает и заглушку из начала файла.
	vi.stubGlobal('ResizeObserver', ResizeObserverStub);
});

describe('«Адрес панели»', () => {
	it('сеть без адреса не отметить; выбранную без адреса и пропавшую — снять можно', async () => {
		view.interfaces = ['Bridge0', 'Bridge2', 'Gone0'];
		await shown();
		expect([box('Умный дом').disabled, box('Gone0').disabled]).toEqual([false, false]);
		expect(screen.getByText('У сети сейчас нет адреса')).toBeTruthy();
		expect(screen.getByText(/Отметьте сети/)).toBeTruthy();
		expect(screen.getByText('Этой сети на роутере больше нет')).toBeTruthy();
		await fireEvent.click(box('Умный дом'));
		await fireEvent.click(box('Gone0'));
		expect([box('Умный дом').disabled, box('Gone0').disabled]).toEqual([true, true]);
	});

	it('строка у «Сохранить» и плашка KeenDNS — по выбранному', async () => {
		await shown();
		expect(screen.queryByText(/перестанет открывать/)).toBeNull();
		await fireEvent.click(box('Гостевая сеть'));
		expect(screen.getByText('После сохранения откройте http://10.1.30.1:2222 и подтвердите новый адрес')).toBeTruthy();
		expect(screen.queryByText(/перестанет открывать/)).toBeNull();
		await type('8080');
		expect(screen.getByText('panel.example.keenetic.pro перестанет открывать панель.')).toBeTruthy();
		expect(screen.queryByText(/nas\.example/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Отмена' }));
		expect([port().value, box('Гостевая сеть').checked]).toEqual(['2222', false]);
	});

	it.each([
		['panel.example.keenetic.pro', true],
		['192.168.1.1', false],
	])('панель открыта по %s — про подтверждение из сети: %s', async (hostname, told) => {
		vi.stubGlobal('location', { hostname, host: hostname, origin: `http://${hostname}` });
		await shown();
		await type('8080');
		expect(screen.getByText('panel.example.keenetic.pro перестанет открывать панель.')).toBeTruthy();
		expect(screen.queryByText(/только из выбранной сети/) !== null).toBe(told);
	});

	it('своё имя KeenDNS само следует за портом; открыли по нему — подтвердить только из сети', async () => {
		const own = 'awgm.example.keenetic.pro';
		publications.mockResolvedValue({
			keendns: { configured: true, name: 'example.keenetic.pro' },
			panel: { name: 'awgm', fqdn: own, state: 'applied' },
			items: [],
			foreign: [],
		});
		const { unmount } = await shown();
		await type('8080');
		expect(screen.queryByText(/awgm\.example/)).toBeNull();
		unmount();
		vi.stubGlobal('location', { hostname: own, host: own, origin: `https://${own}` });
		await shown();
		await fireEvent.click(box('Гостевая сеть'));
		expect(screen.queryByText(/только из выбранной сети/)).toBeNull();
		await type('8080');
		expect(screen.queryByText(/перестанет открывать/)).toBeNull();
		expect(screen.getByText(/только из выбранной сети/)).toBeTruthy();
	});

	it('порт вне 1–65535 не отправить', async () => {
		await shown();
		for (const bad of ['0', '65536', '']) {
			await type(bad);
			expect(save().disabled, bad).toBe(true);
		}
		await type('65535');
		expect(save().disabled).toBe(false);
	});

	it('сначала настройки, затем адрес; настройки не записались — адрес не трогаем', async () => {
		api.putAuth.mockRejectedValueOnce(new Error('нет места'));
		await shown();
		await pickTtl();
		await type('8080');
		await fireEvent.click(save());
		await screen.findByText(/нет места/);
		expect(api.putListen).not.toHaveBeenCalled();
		await fireEvent.click(save());
		await waitFor(() => expect(api.putListen).toHaveBeenCalledExactlyOnceWith({ port: 8080, interfaces: ['Bridge0'] }));
		expect(api.putAuth.mock.invocationCallOrder[1]).toBeLessThan(api.putListen.mock.invocationCallOrder[0]);
	});

	it('адрес другой — без перехода: кнопка на первый, остальные ссылками, отсчёт', async () => {
		await shown();
		await type('8080');
		vi.useFakeTimers();
		await fireEvent.click(save());
		await vi.advanceTimersByTimeAsync(0);
		const [first, second] = moved().urls;
		// Ссылка-кнопка — общий Button с `href`.
		const main = screen.getByRole('button', { name: `Открыть ${first}` });
		expect(main.getAttribute('href')!.startsWith(`${first}/listen/confirm#token=tok&`)).toBe(true);
		const other = screen.getByRole('link', { name: second });
		expect(screen.queryByRole('link', { name: first })).toBeNull();
		const href = new URL(other.getAttribute('href')!);
		expect(href.origin + href.pathname).toBe(`${second}/listen/confirm`);
		expect(readConfirmHash(href.hash)).toEqual({ token: 'tok', until: Date.now() + 60_000, prev: '192.168.1.1:2222' });
		expect(left).not.toHaveBeenCalled();
		expect(screen.getByText(/из выбранной сети и подтвердите его, иначе через 1:00/)).toBeTruthy();
		await vi.advanceTimersByTimeAsync(1000);
		expect(screen.getByText(/через 0:59/)).toBeTruthy();
		expectWaiting();
		expect(screen.queryByRole('button', { name: 'Сохранить' })).toBeNull();
	});

	it('один новый адрес — «Открыть новый адрес», ссылок нет', async () => {
		api.putListen.mockResolvedValue(moved({ urls: ['http://192.168.1.1:8080'] }));
		await shown();
		await type('8080');
		await fireEvent.click(save());
		const main = await screen.findByRole('button', { name: 'Открыть новый адрес' });
		expect(main.getAttribute('href')).toContain('http://192.168.1.1:8080/listen/confirm#');
		expect(screen.queryByRole('link', { name: /^http:\/\// })).toBeNull();
	});

	it.each([
		['не подтвердили', VIEW.port, null, true],
		['подтвердили с нового адреса', 8080, null, false],
		['не прочитался', VIEW.port, new Error('ядро не отвечает'), false],
	])('срок вышел, %s: «вернулся прежний» — %s', async (_, after, failure, told) => {
		await shown();
		await type('8080');
		vi.useFakeTimers();
		await fireEvent.click(save());
		await vi.advanceTimersByTimeAsync(0);
		const reads = api.getListen.mock.calls.length;
		view.port = after;
		if (failure) api.getListen.mockRejectedValue(failure);
		await vi.advanceTimersByTimeAsync(60_000);
		expect(api.getListen.mock.calls.length).toBe(reads + 1);
		expect(screen.queryByText('Новый адрес не подтвердили — вернулся прежний.') !== null).toBe(told);
		expect(screen.queryByRole('button', { name: /^Открыть / })).toBeNull();
	});

	it('подтвердили раньше срока: по ключу listen ссылки уходят, форма открыта', async () => {
		await shown();
		await type('8080');
		vi.useFakeTimers();
		await fireEvent.click(save());
		await vi.advanceTimersByTimeAsync(0);
		view.port = 8080;
		invalidateResource('listen');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(screen.queryByRole('button', { name: /^Открыть / })).toBeNull();
		expect(port().disabled).toBe(false);
	});

	it.each([
		['192.168.1.1', 'сеть добавили', null, 'Панель откроется по адресу http://192.168.1.1 и попросит его подтвердить'],
		['panel.example.keenetic.pro', 'сеть добавили', null, 'Панель откроется по адресу http://panel.example.keenetic.pro и попросит его подтвердить'],
		['192.168.1.1', 'порт сменили', '8080', 'После сохранения откройте http://10.1.30.1:8080 и подтвердите новый адрес'],
		['nas.lan', 'сеть добавили', null, 'После сохранения откройте http://10.1.30.1:2222 и подтвердите новый адрес'],
	])('строка у «Сохранить»: открыта по %s, %s', async (hostname, _, newPort, note) => {
		vi.stubGlobal('location', { hostname, host: hostname, origin: `http://${hostname}` });
		await shown();
		await fireEvent.click(box('Гостевая сеть'));
		if (newPort) await type(newPort);
		expect(screen.getByText(note)).toBeTruthy();
	});

	it('адрес остаётся — подтверждение на нём же', async () => {
		api.putListen.mockResolvedValue(moved({ stays: true }));
		await shown();
		await type('8080');
		await fireEvent.click(save());
		await waitFor(() => expect(left).toHaveBeenCalledTimes(1));
		expect(left.mock.calls[0][0].startsWith(`${location.origin}/listen/confirm#token=tok&`)).toBe(true);
		expect(screen.queryByRole('button', { name: /^Открыть / })).toBeNull();
	});

	it('тот же набор (200) — никуда не уходим, черновика нет', async () => {
		api.putListen.mockResolvedValue({ ...VIEW, port: 8080 });
		await shown();
		await type('8080');
		await fireEvent.click(save());
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Сохранить' })).toBeNull());
		expect(port().value).toBe('8080');
		expect(left).not.toHaveBeenCalled();
	});

	it.each([
		['pending', 'смена адреса уже ждёт подтверждения. Подтвердите её или подождите минуту'],
		['module_port', 'этот порт открыт компонентом, выберите другой'],
		['router', 'роутер не отдал список сетей, попробуйте ещё раз'],
		['новое', 'не получилось: ядро сказало'],
	])('отказ %s — своим текстом, выбор цел', async (reason, text) => {
		api.putListen.mockRejectedValue(refused(reason));
		await shown();
		await type('8080');
		await fireEvent.click(save());
		const alert = await screen.findByRole('alert');
		expect(alert.textContent!.trim()).toBe(`Не сохранено: ${text}`);
		expect(alert.closest('.save-bar')).not.toBeNull();
		expect(screen.queryByText(/После сохранения откройте/)).toBeNull();
		expect(port().value).toBe('8080');
		expect(left).not.toHaveBeenCalled();
	});

	it('задан флагом — только чтение', async () => {
		view.fixed = true;
		await shown();
		expect(screen.getByText(/флагом --listen/)).toBeTruthy();
		expect([port().disabled, box('Домашняя сеть').disabled, box('Гостевая сеть').disabled]).toEqual([true, true, true]);
	});

	it('смену начали в другой вкладке: по ключу listen — отсчёт, форма закрыта', async () => {
		await shown();
		await type('8080');
		vi.useFakeTimers();
		view.pending = { leftSec: 30 };
		invalidateResource('listen');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(screen.getByText(/через 0:30 вернётся прежний/)).toBeTruthy();
		expectWaiting();
		expect(screen.queryByRole('button', { name: 'Сохранить' })).toBeNull();
	});

	it('не прочитался — отказ с повтором, остальная страница на месте', async () => {
		api.getListen.mockRejectedValueOnce(new Error('ядро не отвечает'));
		render(Page);
		expect((await screen.findByRole('alert')).textContent).toContain('ядро не отвечает');
		expect(screen.getByRole('heading', { name: 'Ключ API' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(await screen.findByRole('checkbox', { name: 'Домашняя сеть' })).toBeTruthy();
	});
});
