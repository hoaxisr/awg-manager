import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { dateFormat, locale } from '$lib/i18n';

const api = vi.hoisted(() => ({ getSettings: vi.fn(), putAuth: vi.fn(), issueKey: vi.fn(), revokeKey: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => api);
const listen = vi.hoisted(() => ({ getListen: vi.fn(), putListen: vi.fn() }));
vi.mock('$lib/api/listen', () => listen);
const access = vi.hoisted(() => ({ listPublications: vi.fn() }));
vi.mock('$lib/api/externalAccess', () => access);
const left = vi.hoisted(() => vi.fn());
vi.mock('$lib/utils/leave', () => ({ leave: left }));
const nav = vi.hoisted(() => ({ url: new URL('http://router:2222/settings'), goto: vi.fn(), method: 'router' }));
vi.mock('$app/state', () => ({
	page: {
		get url() {
			return nav.url;
		},
	},
}));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router:2222/settings') }) };
});
vi.mock('$app/navigation', () => ({ beforeNavigate: vi.fn(), goto: nav.goto }));
vi.mock('$lib/stores/coreAuth', () => ({
	coreAuth: {
		subscribe: (run: (v: unknown) => void) => {
			run({ method: nav.method });
			return () => {};
		},
	},
}));

import Page from './+page.svelte';

vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

const VIEW = {
	port: 2222,
	interfaces: ['Bridge0'],
	addresses: ['127.0.0.1:2222', '192.168.1.1:2222'],
	pending: null,
	choices: [
		{ id: 'Bridge0', label: 'Домашняя сеть', address: '192.168.1.1' },
		{ id: 'Bridge1', label: 'Гостевая сеть', address: '10.1.30.1' },
		{ id: 'Bridge2', label: 'Умный дом', address: null },
	],
	fixed: false,
};
const KEY = 'awgk_0123456789abcdef';
const server = { sessionTtlHours: 24, apiKey: false };

const button = (name: string) => screen.getByRole('button', { name });
const none = (name: string) => screen.queryByRole('button', { name });
const select = (label: string) => screen.getByLabelText(label);
async function pick(label: string, option: string) {
	await fireEvent.click(select(label));
	await fireEvent.click(screen.getByRole('option', { name: option }));
}
const shown = async () => {
	render(Page);
	await screen.findByRole('heading', { name: 'Язык' });
};

beforeEach(() => {
	vi.resetAllMocks();
	nav.url = new URL('http://router:2222/settings');
	nav.method = 'router';
	Object.assign(server, { sessionTtlHours: 24, apiKey: false });
	listen.getListen.mockImplementation(async () => structuredClone(VIEW));
	access.listPublications.mockResolvedValue({ keendns: { configured: true, name: 'example.keenetic.pro' }, items: [], foreign: [] });
	api.getSettings.mockImplementation(async () => ({ auth: { ...server } }));
	api.putAuth.mockImplementation(async (v: { sessionTtlHours: number }) => ({ ...Object.assign(server, v) }));
	api.issueKey.mockImplementation(async () => {
		server.apiKey = true;
		return { key: KEY };
	});
	api.revokeKey.mockImplementation(async () => void (server.apiKey = false));
});
afterEach(() => {
	locale.set('ru');
	dateFormat.set('auto');
});

describe('страница «Настройки панели»', () => {
	it('пять разделов и никаких других', async () => {
		await shown();
		expect(screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent)).toEqual([
			'Язык',
			'Вход в панель',
			'Адрес панели',
			'Ключ API',
			'Работа панели',
		]);
	});

	it('подсказка о логине — по способу входа', async () => {
		await shown();
		expect(screen.getByText('Логин и пароль те же, что у роутера.')).toBeTruthy();
		document.body.innerHTML = '';
		nav.method = 'entware';
		await shown();
		expect(screen.getByText('Логин и пароль — пользователя Entware.')).toBeTruthy();
	});

	it('выбор срока показывает полосу, «Сохранить» пишет его и убирает полосу', async () => {
		await shown();
		expect(none('Сохранить')).toBeNull();
		await pick('Выходить, если панель не открывали', '7 дней');
		expect(api.putAuth).not.toHaveBeenCalled();
		await fireEvent.click(button('Сохранить'));
		expect(api.putAuth).toHaveBeenCalledExactlyOnceWith({ sessionTtlHours: 168 });
		await waitFor(() => expect(none('Сохранить')).toBeNull());
		expect(select('Выходить, если панель не открывали').textContent).toContain('7 дней');
	});

	it('формат даты — через полосу; «Отмена» возвращает прежний', async () => {
		await shown();
		const before = select('Формат даты').textContent;
		const us = new Intl.DateTimeFormat('en-US', { day: '2-digit', month: '2-digit', year: 'numeric' }).format(new Date());
		await pick('Формат даты', us);
		expect(dateFormat.current).toBe('auto');
		await fireEvent.click(button('Отмена'));
		expect(select('Формат даты').textContent).toBe(before);
		expect(none('Сохранить')).toBeNull();
		await pick('Формат даты', us);
		await fireEvent.click(button('Сохранить'));
		await waitFor(() => expect(dateFormat.current).toBe('en-US'));
		expect(api.putAuth).not.toHaveBeenCalled();
	});

	it('отказ сохранения — над полосой, выбор цел', async () => {
		api.putAuth.mockRejectedValue(new Error('нет места'));
		await shown();
		await pick('Выходить, если панель не открывали', '30 дней');
		await fireEvent.click(button('Сохранить'));
		expect((await screen.findByRole('alert')).textContent).toContain('нет места');
		expect(select('Выходить, если панель не открывали').textContent).toContain('30 дней');
		expect(button('Сохранить')).toBeTruthy();
	});

	it('выпущенный ключ виден один раз', async () => {
		await shown();
		expect(none('Отозвать')).toBeNull();
		await fireEvent.click(button('Выпустить'));
		expect((await screen.findByRole('dialog')).textContent).toContain(KEY);
		await waitFor(() => expect(button('Выпустить новый')).toBeTruthy());
		await fireEvent.click(screen.getAllByRole('button', { name: 'Закрыть' }).at(-1)!);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		document.dispatchEvent(new Event('visibilitychange'));
		await waitFor(() => expect(api.getSettings).toHaveBeenCalledTimes(3));
		expect(document.body.innerHTML).not.toContain(KEY);
	});

	it('двойное нажатие — один выпуск', async () => {
		api.issueKey.mockReturnValue(new Promise(() => {}));
		await shown();
		const issue = button('Выпустить');
		issue.click();
		issue.click();
		expect(api.issueKey).toHaveBeenCalledTimes(1);
	});

	it('перевыпуск и отзыв сначала спрашивают', async () => {
		server.apiKey = true;
		await shown();
		await fireEvent.click(button('Выпустить новый'));
		expect((await screen.findByRole('dialog')).textContent).toContain('Прежний ключ перестанет работать.');
		await fireEvent.click(button('Отмена'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await fireEvent.click(button('Отозвать'));
		expect(api.issueKey).not.toHaveBeenCalled();
		expect(api.revokeKey).not.toHaveBeenCalled();
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click([...dialog.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Отозвать')!);
		await waitFor(() => expect(button('Выпустить')).toBeTruthy());
		expect(api.revokeKey).toHaveBeenCalledTimes(1);
		expect(none('Отозвать')).toBeNull();
	});

	it('отказ чтения — с причиной и повтором', async () => {
		api.getSettings.mockRejectedValueOnce(new Error('ядро не отвечает'));
		render(Page);
		expect((await screen.findByRole('alert')).textContent).toContain('ядро не отвечает');
		await fireEvent.click(button('Повторить'));
		expect(await screen.findByRole('heading', { name: 'Ключ API' })).toBeTruthy();
	});

	it('прежняя ссылка на обновления уводит, настройки не читаются', () => {
		nav.url = new URL('http://router:2222/settings?tab=updates');
		render(Page);
		expect(nav.goto).toHaveBeenCalledExactlyOnceWith('/updates', { replaceState: true });
		expect(api.getSettings).not.toHaveBeenCalled();
	});
});
