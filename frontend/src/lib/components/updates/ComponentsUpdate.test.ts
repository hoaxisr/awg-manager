// Обновление компонентов в таблице: версии, «Что нового», «Обновить все», список не получен.
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogEntry, CatalogView, ModuleRow } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { both, catalog, entry, row, single } from './fixtures.test-helper';

const api = vi.hoisted(() => ({ listModules: vi.fn(), getCatalog: vi.fn(), installModule: vi.fn(), updateAll: vi.fn() }));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));

import ComponentsSection from './ComponentsSection.svelte';
import { ComponentsState } from './componentsState.svelte';

const KB = 1024;
const shoes = row('shoes', { title: both('Shoes'), version: '1.2.0' });
const server = row('awgserver', { title: both('Сервер'), version: '1.1.0' });
const terminal = row('terminal', { title: both('Терминал'), version: '1.0.0' });
const newer = (name: string, version: string, over: Partial<CatalogEntry> = {}) =>
	entry(name, { version, update: true, size: 512 * KB, notes: both(`новое в ${name}\nвторое`), ...over });
const TWO = [newer('shoes', '1.3.0'), newer('awgserver', '1.2.0'), entry('terminal', { version: '1.0.0' })];

async function show(modules: CatalogEntry[], cat: Partial<CatalogView> = {}, list: ModuleRow[] = [shoes, server, terminal]) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(catalog({ modules, receivedAt: 1, ...cat }));
	const state = new ComponentsState();
	await state.reload();
	render(ComponentsSection, { props: { state, onpick: vi.fn() } });
	return state;
}
const line = (name: string) => screen.getByText(name, { selector: 'td.name' }).closest('tr')!;
const cells = (name: string) => within(line(name)).getAllByRole('cell').map((c) => c.textContent?.replace(/\s+/g, ' ').trim());
const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });
const click = (name: string) => fireEvent.click(button(name)!);
const settled = () => new Promise((r) => setTimeout(r));

beforeEach(() => {
	vi.resetAllMocks();
	api.installModule.mockResolvedValue(undefined);
	api.updateAll.mockResolvedValue(undefined);
});

describe('строка', () => {
	it('есть новее — «стоит → новая», размер и «Обновить»; у прочих только версия', async () => {
		await show(TWO);
		expect(cells('Shoes')).toEqual(['Shoes', '1.2.0 → 1.3.0 512 КБ · Что нового', 'Работает', '—', 'Обновить']);
		expect(cells('Терминал')).toEqual(['Терминал', '1.0.0', 'Работает', '—', '']);
	});

	it('обновлять нечего — ни столбца, ни кнопок', async () => {
		await show([entry('shoes', { version: '1.1.0' })]);
		expect(cells('Shoes')).toEqual(['Shoes', '1.2.0', 'Работает', '—']);
		expect(screen.queryByRole('button', { name: /Обновить/ })).toBeNull();
	});

	it('«Обновить» ставит этот компонент', async () => {
		await show(TWO);
		await click('Обновить: Сервер');
		expect(api.installModule).toHaveBeenCalledExactlyOnceWith('awgserver');
		expect(api.updateAll).not.toHaveBeenCalled();
	});

	it('отказ обновить — на странице, с названием', async () => {
		await show(TWO);
		api.installModule.mockRejectedValue(new ApiError('conflict', 'компонент shoes: нужен новее', 409, { core: '3.0.0~beta8' }));
		await click('Обновить: Shoes');
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Shoes: не выполнено: нужен AWG Manager 3.0.0~beta8');
	});

	it('идёт обновление — его строка без кнопки, чужая ждёт', async () => {
		await show(TWO, { operation: single('shoes', 'install') });
		expect(button('Обновить: Shoes')).toBeNull();
		expect(cells('Shoes')[1]).toContain('1.2.0 → 1.3.0');
		expect(button('Обновить: Сервер')!.disabled).toBe(true);
		expect(button('Обновить все (2)')!.disabled).toBe(true);
	});

	it('нужен более новый AWG Manager — строка со ссылкой к нему вместо кнопки', async () => {
		await show([newer('shoes', '1.3.0'), newer('awgserver', '1.2.0', { update: false, needsCore: '3.0.0~beta8' })]);
		expect(cells('Сервер')).toEqual(['Сервер', '1.1.0 → 1.2.0 Нужен AWG Manager 3.0.0~beta8', 'Работает', '—', '']);
		expect(within(line('Сервер')).getByRole('link').getAttribute('href')).toBe('/updates#core');
	});

	it.each([
		['нет версии', { noVersion: true as const }, 'no_version', 'Нет версии для этого AWG Manager'],
		['нужно ядро', { needsCore: '4.0.0' }, 'needs_core', 'Нужен AWG Manager 4.0.0'],
	])('негодный, %s: причина одна и в столбце версии', async (_, over, code, text) => {
		const gone = row('shoes', { title: both('Shoes'), version: '1.0.0', state: 'outdated', actions: ['uninstall'], reason: { code, message: 'слова ядра', details: { core: '4.0.0' } } });
		await show([newer('shoes', '1.0.0', { update: false, ...over })], {}, [gone]);
		expect(cells('Shoes')).toEqual(['Shoes', `1.0.0 ${text}`, 'Ждёт обновления Подробнее', '—']);
	});

	it('стоит новее списка — переустановка из окна сначала спрашивает', async () => {
		await show([entry('shoes', { version: '1.1.0' })], {}, [{ ...shoes, state: 'stopped' }]);
		await click('Shoes: подробнее');
		await click('Переустановить');
		expect(screen.getByText('Стоит 1.2.0, а в списке — более старая 1.1.0: она встанет вместо 1.2.0.')).toBeTruthy();
		expect(api.installModule).not.toHaveBeenCalled();
	});

	it('ставится новый — видно, какая версия', async () => {
		await show([entry('shoes', { title: both('Shoes'), version: '1.3.0' })], { operation: single('shoes', 'install') }, []);
		expect(cells('Shoes')).toEqual(['Shoes', '1.3.0', 'Устанавливается', '—']);
	});
});

describe('«Что нового»', () => {
	it('раскрывается под строкой, закрывается и бывает одно', async () => {
		await show(TWO);
		const link = button('Что нового: Shoes')!;
		expect(link.getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(link);
		expect(link.getAttribute('aria-expanded')).toBe('true');
		const news = document.getElementById(link.getAttribute('aria-controls')!)!;
		expect(news.textContent).toContain('Что нового в 1.3.0');
		expect(within(news).getAllByRole('listitem').map((x) => x.textContent)).toEqual(['новое в shoes', 'второе']);
		expect(line('Shoes').nextElementSibling!.contains(news)).toBe(true);
		await click('Что нового: Сервер');
		expect(screen.queryByText('новое в shoes')).toBeNull();
		await click('Что нового: Сервер');
		expect(screen.queryByRole('list')).toBeNull();
	});

	it('сказать нечего — ссылки нет', async () => {
		await show([newer('shoes', '1.3.0', { notes: undefined })]);
		expect(cells('Shoes')[1]).toBe('1.2.0 → 1.3.0 512 КБ');
	});
});

describe('«Обновить все»', () => {
	it('считает только то, что поставит, и обновляет одним запросом', async () => {
		await show([...TWO.slice(0, 2), newer('terminal', '2.0.0', { update: false, needsCore: '4.0.0' })]);
		expect(screen.getByText('Скачать 1 МБ')).toBeTruthy();
		api.getCatalog.mockResolvedValue(catalog({ modules: TWO, operation: single('shoes', 'install') }));
		await click('Обновить все (2)');
		await settled();
		expect(api.updateAll).toHaveBeenCalledOnce();
		expect(api.installModule).not.toHaveBeenCalled();
		expect(screen.getByText('Устанавливается')).toBeTruthy();
	});

	it('одно обновление — хватает кнопки в строке', async () => {
		await show([newer('shoes', '1.3.0')]);
		expect(button('Обновить: Shoes')).toBeTruthy();
		expect(screen.queryByRole('button', { name: /Обновить все/ })).toBeNull();
	});

	it('отказ виден', async () => {
		await show(TWO);
		api.updateAll.mockRejectedValue(new Error('обрыв'));
		await click('Обновить все (2)');
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: обрыв');
	});
});

describe('список не получен', () => {
	const catalogError = { code: 'download_failed', message: 'repo.example.com: нет ответа' };
	const hour = Math.floor(Date.now() / 1000) - 3600;

	it('прежний список остаётся: сказано, когда он получен, обновить из него можно', async () => {
		await show(TWO, { catalogError, receivedAt: hour });
		expect(screen.getByText('Не удалось узнать о новых версиях компонентов')).toBeTruthy();
		expect(screen.getByText('Показан список, полученный 1 час назад. Установленные компоненты работают как обычно.')).toBeTruthy();
		expect(screen.getByText(catalogError.message).closest('details')).toBeTruthy();
		expect(button('Обновить: Shoes')!.disabled).toBe(false);
		// Кнопка одна и у раздела «AWG Manager».
		expect(screen.queryByRole('button', { name: /Повторить|Проверить/ })).toBeNull();
	});

	it.each([
		['не вышло', catalogError],
		['ещё не спросили', null],
	])('ни разу (%s) — так и сказано; негодному причину не повторяем', async (_, error) => {
		const old = row('shoes', { title: both('Shoes'), version: '1.0.0', state: 'outdated', actions: ['uninstall'], reason: { code: 'catalog_unread', message: 'список компонентов не получен' } });
		await show([], { catalogError: error, receivedAt: null }, [terminal, old]);
		expect(screen.getByText('Список компонентов ещё не получен')).toBeTruthy();
		expect(screen.queryByText(catalogError.message) !== null).toBe(error !== null);
		expect(cells('Терминал')).toEqual(['Терминал', '1.0.0', 'Работает', '—']);
		expect(cells('Shoes')[2]).toBe('Ждёт обновления Подробнее');
		// Не запущенному «работают как обычно» было бы неправдой.
		expect(screen.getByText(/^Компоненты, которые ждут обновления, запустятся после него/)).toBeTruthy();
		expect(screen.queryByText(/^Установленные компоненты работают/)).toBeNull();
	});

	it('список получен — молчим', async () => {
		await show(TWO, { receivedAt: hour });
		expect(screen.queryByText(/список|узнать/i)).toBeNull();
	});
});
