// Список туннелей и «Обзор» на ядре: строки из ответа, набор действий, отказы.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { Tunnel } from '$lib/api/tunnels';

const h = vi.hoisted(() => ({
	refetch: vi.fn(),
	start: vi.fn(),
	stop: vi.fn(),
	remove: vi.fn(),
	testConnectivity: vi.fn(),
	restart: vi.fn(),
	exportConf: vi.fn(),
	download: vi.fn(),
	listModules: vi.fn(),
	success: vi.fn(),
	error: vi.fn(),
	goto: vi.fn(),
	guests: vi.fn(),
	enable: vi.fn(),
}));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const state = writable({ data: null as unknown, status: 'loading', error: null as unknown });
	return { tunnels: { subscribe: state.subscribe, set: state.set, refetch: h.refetch } };
});
vi.mock('$lib/api/tunnels', () => ({
	BODY_MAX: 100,
	start: h.start,
	stop: h.stop,
	remove: h.remove,
	testConnectivity: h.testConnectivity,
	restart: h.restart,
	exportConf: h.exportConf,
	checkNow: vi.fn(),
}));
vi.mock('$lib/api/routerTunnels', () => ({ listRouterTunnels: async () => [] }));
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: h.guests, setModuleTunnelEnabled: h.enable, putModuleTunnelCheck: vi.fn() }));
vi.mock('$lib/api/speedtest', () => ({ getSpeedtest: () => new Promise(() => {}) }));
vi.mock('$lib/utils/download', () => ({ downloadText: h.download }));
vi.mock('$lib/api/coreModules', () => ({ listModules: h.listModules, getCatalog: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => ({ getSettings: async () => ({ checks: { url: 'http://check.test/' } }), putChecks: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/tunnels') }) };
});

import { tunnels } from '$lib/stores/tunnels';
import { moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';
import { tunnel } from '$lib/test-utils/tunnel';
import { moduleTunnels } from '$lib/stores/moduleTunnels';
import Page from './+page.svelte';
import TunnelsCard from '$lib/components/overview/TunnelsCard.svelte';


const set = (data: Tunnel[] | null, status = 'fresh', error: unknown = null) =>
	(tunnels as unknown as { set: (v: unknown) => void }).set({ data, status, error });

const row = (name: string) => screen.getByRole('link', { name }).closest('tr')!;
const openMenu = async (name: string) => {
	await fireEvent.click(within(row(name)).getByRole('button', { name: 'Действия' }));
};
const menuItems = () => screen.queryAllByRole('menuitem').map((i) => i.textContent!.trim());

beforeEach(() => {
	vi.resetAllMocks();
	h.guests.mockResolvedValue([]);
	moduleTunnels.applyMutationResponse([]);
	h.listModules.mockResolvedValue([{ name: 'freevpn', title: { ru: 'Бесплатные VPN', en: 'Free VPN' }, menu: [] }]);
});

describe('список туннелей', () => {
	it('tunnels_list_rows_from_core: вид, состояние, последняя связь, трафик, метка компонента', async () => {
		set([
			tunnel({ handshake: Math.floor(Date.now() / 1000) - 120 }),
			tunnel({ id: 't2', name: 'Free', enabled: false, state: 'stopped', rx: 0, tx: 0, createdBy: 'freevpn' }),
			tunnel({ id: 't3', name: 'Broken', state: 'error', reason: 'нет модуля ядра', stale: true, createdBy: 'nobody', defaultRoute: false }),
		]);
		render(Page);
		const t = row('WARP');
		expect(screen.getByRole('link', { name: 'WARP' }).getAttribute('href')).toBe('/tunnels/t1');
		expect(t.textContent).toContain('AmneziaWG 2.0');
		expect(t.textContent).toContain('Работает');
		expect(t.textContent!.replace(/\u00a0/g, ' ')).toContain('2 минуты назад');
		expect(t.querySelector('.col-traffic')!.textContent!.replace(/ /g, ' ')).toBe('↓ 2 КБ ↑ 1 КБ');
		expect(row('Free').textContent).toContain('Выключен');
		expect(row('Free').querySelector('.col-traffic')!.textContent).toBe('');
		await waitFor(() => expect(row('Free').textContent).toContain('создан компонентом Бесплатные VPN'));
		// Строки компонента в списке нет — само имя.
		expect(row('Broken').textContent).toContain('создан компонентом nobody');
		expect(row('Broken').textContent).toMatch(/Ошибка.*Изменения не применены\s·\sнет модуля ядра/);
	});

	it('tunnels_list_actions: меню строки', async () => {
		set([tunnel()]);
		render(Page);
		await openMenu('WARP');
		expect(menuItems()).toEqual(['Изменить', 'Проверить связь', 'Измерить скорость', 'Скачать .conf с ключами', 'Перезапустить', 'Удалить']);
	});

	it.each([
		['выключен', { enabled: false, state: 'stopped' as const }],
		['поднят не ядром', { enabled: false, state: 'external' as const }],
	])('%s — «Проверить связь» и «Перезапустить» нет: ядро откажет всегда', async (_, over) => {
		set([tunnel(over)]);
		render(Page);
		await openMenu('WARP');
		expect(menuItems()).toEqual(['Изменить', 'Скачать .conf с ключами', 'Удалить']);
	});

	it('переключатель: занят, пока идёт запрос, без переворота; отказ — текст ядра', async () => {
		let fail!: (e: Error) => void;
		h.stop.mockReturnValue(new Promise((_, rej) => (fail = rej)));
		set([tunnel()]);
		render(Page);
		const box = screen.getByRole<HTMLInputElement>('checkbox', { name: 'WARP' });
		await fireEvent.click(box);
		expect(h.stop).toHaveBeenCalledWith('t1');
		expect(box.disabled).toBe(true);
		expect(box.checked).toBe(true);
		fail(new Error('ядро занято'));
		await waitFor(() => expect(box.disabled).toBe(false));
		expect(h.error.mock.calls[0][0]).toBe('Не удалось выключить «WARP»: ядро занято');
	});

	it.each([
		[{ ok: true, latencyMs: 40 }, 'success', 'Связь «WARP» есть: 40 мс'],
		[{ ok: false, reason: 'ответ HTTP 503' }, 'error', 'Не удалось проверить связь «WARP»: ответ HTTP 503'],
	] as const)('проверка связи — итог словами (%o)', async (result, kind, text) => {
		h.testConnectivity.mockResolvedValue(result);
		set([tunnel()]);
		render(Page);
		await openMenu('WARP');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Проверить связь' }));
		await waitFor(() => expect(h[kind]).toHaveBeenCalledWith(text));
	});

	it('«Измерить скорость» открывает окно этого туннеля', async () => {
		set([tunnel()]);
		render(Page);
		await openMenu('WARP');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Измерить скорость' }));
		expect(screen.getByRole('dialog', { name: 'Скорость: WARP' })).toBeTruthy();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Закрыть' })[0]);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('«Скачать .conf» — файл с именем туннеля без запрещённых в имени знаков', async () => {
		h.exportConf.mockResolvedValue({ conf: '[Interface]' });
		set([tunnel({ name: 'Дом/работа' })]);
		render(Page);
		await openMenu('Дом/работа');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Скачать .conf с ключами' }));
		await waitFor(() => expect(h.download).toHaveBeenCalledWith('Дом_работа.conf', '[Interface]'));
		expect(h.exportConf).toHaveBeenCalledWith('t1');
	});

	it('«Перезапустить»: строка занята до ответа; отказ — словами', async () => {
		let fail!: (e: Error) => void;
		h.restart.mockReturnValue(new Promise((_, rej) => (fail = rej)));
		set([tunnel()]);
		render(Page);
		await openMenu('WARP');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Перезапустить' }));
		expect(h.restart).toHaveBeenCalledWith('t1');
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'WARP' }).disabled).toBe(true);
		fail(new Error('туннель выключен'));
		await waitFor(() => expect(h.error.mock.calls[0]?.[0]).toBe('Не удалось перезапустить «WARP»: туннель выключен'));
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'WARP' }).disabled).toBe(false);
	});

	it.each([
		['список', Page],
		['«Обзор»', TunnelsCard],
	] as const)('%s: после удачи переключатель занят до перечитывания списка', async (_, C) => {
		let done!: () => void;
		h.stop.mockResolvedValue(undefined);
		h.refetch.mockReturnValue(new Promise<void>((ok) => (done = ok)));
		set([tunnel()]);
		render(C);
		const box = screen.getByRole<HTMLInputElement>('checkbox', { name: 'WARP' });
		await fireEvent.click(box);
		await waitFor(() => expect(h.refetch).toHaveBeenCalled());
		expect(box.disabled).toBe(true);
		done();
		await waitFor(() => expect(box.disabled).toBe(false));
	});

	it('удаление — только после подтверждения', async () => {
		h.remove.mockResolvedValue(undefined);
		set([tunnel()]);
		render(Page);
		await openMenu('WARP');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(h.remove).not.toHaveBeenCalled();
		const dialog = screen.getByRole('dialog');
		expect(dialog.textContent).toContain('«WARP»');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Удалить' }));
		expect(h.remove).toHaveBeenCalledWith('t1');
	});

	it('поиск по имени и серверу; ничего не нашлось — так и сказано', async () => {
		set([tunnel(), tunnel({ id: 't2', name: 'Home', peer: { ...tunnel().peer, endpoint: 'nl.example:1' } })]);
		render(Page);
		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'nl.example' } });
		expect(screen.queryByRole('link', { name: 'WARP' })).toBeNull();
		expect(screen.getByRole('link', { name: 'Home' })).toBeTruthy();
		await fireEvent.input(search, { target: { value: 'zzz' } });
		expect(screen.getByText('Ничего не найдено')).toBeTruthy();
	});

	it('пустой список — одна кнопка добавления', async () => {
		set([]);
		render(Page);
		const buttons = screen.getAllByRole('button', { name: 'Добавить туннель' });
		expect(buttons).toHaveLength(1);
		await fireEvent.click(buttons[0]);
		expect(h.goto).toHaveBeenCalledWith('/tunnels/new');
	});

	it('отказ первой загрузки — «Повторить»; отказ повторной данные не убирает', async () => {
		set(null, 'error', new Error('ядро не готово'));
		render(Page);
		expect(screen.getByRole('alert').textContent).toContain('ядро не готово');
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(h.refetch).toHaveBeenCalled();
		set([tunnel()], 'error', new Error('обрыв'));
		await waitFor(() => expect(screen.getByRole('link', { name: 'WARP' })).toBeTruthy());
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('«Обзор» и список', () => {
	it.each<[string, Partial<Tunnel>]>([
		['работает', {}],
		['проверка не прошла', { check: { settings: {} as never, state: 'down' as const, fails: 3, target: '' } }],
		['ошибка с правкой', { state: 'error' as const, reason: 'нет модуля ядра', stale: true }],
		['выключен', { enabled: false, state: 'stopped' as const }],
		['поднят не ядром', { enabled: false, state: 'external' as const }],
	])('overview_and_list_show_same_state: %s', (_, over) => {
		set([tunnel(over)]);
		const list = render(Page);
		const cell = list.container.querySelector('td.col-state')!;
		cell.querySelector('.sub-dot')?.remove();
		const state = [cell.querySelector('.state')!.textContent, cell.querySelector('.sub')?.textContent];
		list.unmount();
		const card = render(TunnelsCard);
		expect([card.container.querySelector('.badge')!.textContent!.trim(), card.container.querySelector('.note')?.textContent]).toEqual(state);
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'WARP' }).checked).toBe(over.enabled ?? true);
	});

	it('карточка: переключатель включает, имя и «Все туннели» ведут куда надо; пусто — «Туннелей нет»', async () => {
		set([tunnel({ enabled: false, state: 'stopped' })]);
		render(TunnelsCard);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'WARP' }));
		expect(h.start).toHaveBeenCalledWith('t1');
		expect(screen.getByRole('link', { name: 'WARP' }).getAttribute('href')).toBe('/tunnels/t1');
		expect(screen.getByRole('link', { name: 'Все туннели' }).getAttribute('href')).toBe('/tunnels');
		set([]);
		await waitFor(() => expect(screen.getByText('Туннелей нет')).toBeTruthy());
	});

	it('карточка: отказ загрузки — «Повторить»', async () => {
		set(null, 'error', new Error('tunnels 500'));
		render(TunnelsCard);
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(h.refetch).toHaveBeenCalled();
	});
});

describe('туннели компонентов на странице', () => {
	const show = () => {
		const list = [moduleTunnel()];
		h.guests.mockResolvedValue(list);
		moduleTunnels.applyMutationResponse(list);
	};

	// Мутация: раздел спрятан за `list.length > 0` у туннелей ядра → красный.
	it('раздел виден и при пустом списке ядра, вместе с поиском и адресом проверки', async () => {
		show();
		set([]);
		render(Page);
		expect(screen.getByRole('heading', { name: /Туннели компонентов/ })).toBeTruthy();
		expect(screen.getByRole('link', { name: 'Германия' })).toBeTruthy();
		expect(screen.getByRole('searchbox')).toBeTruthy();
		expect(await screen.findByLabelText('Адрес проверки')).toBeTruthy();
	});

	it('поиск оставляет строку компонента; «ничего не найдено» только когда нет и её', async () => {
		show();
		set([tunnel()]);
		render(Page);
		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'герм' } });
		expect(screen.queryByRole('link', { name: 'WARP' })).toBeNull();
		expect(screen.getByRole('link', { name: 'Германия' })).toBeTruthy();
		expect(screen.queryByText('Ничего не найдено')).toBeNull();
		await fireEvent.input(search, { target: { value: 'zzz' } });
		expect(screen.getByText('Ничего не найдено')).toBeTruthy();
	});

	it('меню: карточка и «Проверить сейчас» только у проверяемого; перезапуска и удаления нет', async () => {
		show();
		set([]);
		render(Page);
		await openMenu('Германия');
		expect(menuItems()).toEqual(['Проверка связи']);
	});

	it('«Обзор»: строка компонента с плашкой, ссылкой и выключателем', async () => {
		show();
		set([]);
		render(TunnelsCard);
		const link = screen.getByRole('link', { name: 'Германия' });
		expect(link.getAttribute('href')).toBe('/tunnels/module/x-wdtt%3Ade');
		const li = link.closest('li')!;
		expect(li.querySelector('.badge')!.textContent!.trim()).toBe('Работает');
		expect(li.querySelector('.meta')!.textContent).toBe('WDTT · компонент x-wdtt');
		await fireEvent.click(within(li).getByRole('checkbox', { name: 'Германия' }));
		expect(h.enable).toHaveBeenCalledWith('x-wdtt:de', false);
	});
});
