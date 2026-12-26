import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleRow } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { both, catalog, entry, external, pending, row, SHA, single } from './fixtures.test-helper';

const api = vi.hoisted(() => ({
	listModules: vi.fn(),
	getCatalog: vi.fn(),
	probeThirdParty: vi.fn(),
	confirmThirdParty: vi.fn(),
	cancelPending: vi.fn(),
}));
vi.mock('$lib/api/coreModules', () => api);

import { ComponentsState } from './componentsState.svelte';
import ThirdPartySection from './ThirdPartySection.svelte';

const MIB = 1024 * 1024;
const scrolled = vi.fn();
async function show(over: Partial<CatalogView> = {}, list: ModuleRow[] = []) {
	answer(over, list);
	const state = new ComponentsState();
	await state.reload();
	const onconfirmed = vi.fn();
	render(ThirdPartySection, { props: { state, onconfirmed } });
	return { state, onconfirmed };
}
function answer(over: Partial<CatalogView>, list: ModuleRow[] = []) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(catalog(over));
}
const field = () => screen.getByLabelText<HTMLInputElement>('Ссылка на архив');
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const value = (label: string) => screen.queryByText(label)?.nextElementSibling?.textContent?.replace(/\s+/g, ' ').trim();
const settled = () => new Promise((r) => setTimeout(r));
const LINK = 'https://example.org/foo.tar.zst?token=secret';

async function check(link = LINK) {
	await fireEvent.input(field(), { target: { value: link } });
	await fireEvent.click(button('Проверить'));
	await settled();
}

beforeEach(() => {
	Element.prototype.scrollIntoView = scrolled;
	for (const fn of [api.probeThirdParty, api.confirmThirdParty, api.cancelPending]) fn.mockResolvedValue(undefined);
});
afterEach(() => {
	scrolled.mockReset();
	Object.values(api).forEach((fn) => fn.mockReset());
});

describe('ссылка', () => {
	it('probe sends the url and clears the field', async () => {
		await show();
		expect(button('Проверить').disabled).toBe(true);
		await check(` ${LINK} `);
		expect(api.probeThirdParty).toHaveBeenCalledExactlyOnceWith(LINK);
		expect(field().value).toBe('');
		expect(document.body.innerHTML).not.toContain('secret');
	});

	it('a refused link stays in the field with the reason', async () => {
		await show();
		api.probeThirdParty.mockRejectedValue(new ApiError('invalid_body', 'нужен адрес https://', 400));
		await check('http://example.org/a');
		expect(field().value).toBe('http://example.org/a');
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: ссылка не подходит, нужен адрес https://');
	});

	it('is locked while another operation runs', async () => {
		await show({ operation: single('firc', 'install') });
		await fireEvent.input(field(), { target: { value: LINK } });
		expect(button('Проверить').disabled).toBe(true);
	});

	it('probe error is shown', async () => {
		await show({ probeError: { kind: 'probe', code: 'download_failed', message: 'HTTP 404' } });
		const text = screen.getByRole('alert').textContent;
		expect(text).toContain('Не удалось проверить архив: архив не скачался');
		expect(text).toContain('HTTP 404');
		expect(text).toContain('Проверьте ссылку и интернет на роутере.');
	});

	it('a failed check of a link to an installed component is shown here', async () => {
		const list = [row('x-foo', { title: both('Чужой'), source: 'thirdParty' })];
		await show({}, list);
		answer({ probeError: { kind: 'probe', name: 'x-foo', title: both('Чужой'), code: 'version_mismatch', message: 'другой контракт' } }, list);
		await check();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось проверить архив «Чужой»: компонент собран для другой версии AWG Manager');
	});

	it('a failed replacement of an installed component is shown here', async () => {
		const list = [row('x-foo', { title: both('Чужой'), source: 'thirdParty' })];
		await show({ pending: pending({ installed: '0.4' }) }, list);
		answer({ errors: { 'x-foo': { code: 'internal', message: 'файл занят', kind: 'install' } } }, list);
		await fireEvent.click(button('Установить'));
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось обновить «Чужой»: внутренняя ошибка AWG Manager');
	});

	it('a later failure of the updated component keeps its own kind', async () => {
		const list = [row('x-foo', { source: 'thirdParty' })];
		const { state } = await show({ operation: single('x-foo', 'probe') }, list);
		answer({ errors: { 'x-foo': { code: 'internal', message: 'файл занят', kind: 'uninstall', force: false, settings: 'keep' } } }, list);
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось удалить «x-foo»: внутренняя ошибка AWG Manager');
	});

	it('a failed update of an installed component is shown here too', async () => {
		const list = [row('x-foo', { source: 'thirdParty' })];
		const { state } = await show({ operation: single('x-foo', 'probe') }, list);
		answer({ errors: { 'x-foo': { code: 'download_failed', message: 'HTTP 404', kind: 'install' } } }, list);
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось обновить «x-foo»: архив не скачался');
	});

	it('an old failure of a component is not taken for a failed check', async () => {
		await show({ errors: { 'x-foo': { code: 'internal', message: 'x', kind: 'install' } } }, [row('x-foo', { source: 'thirdParty' })]);
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('список сторонних', () => {
	const tg = external('x-tg', { title: both('Телеграм'), description: both('Прокси для Telegram'), author: 'Пётр', url: 'https://h/tg' });
	const vl = external('x-vl', { title: both('Входы'), url: 'https://h/vl' });

	it('lists what is not installed, with author', async () => {
		await show({ external: [tg, vl, external('x-done', { title: both('Уже'), installed: true })] });
		expect(screen.getByText('Телеграм')).toBeTruthy();
		expect(screen.getByText('Прокси для Telegram')).toBeTruthy();
		expect(screen.getByText('Автор: Пётр')).toBeTruthy();
		expect(screen.getByText('Входы')).toBeTruthy();
		expect(screen.queryByText('Уже')).toBeNull();
	});

	it('check of a row probes its url', async () => {
		await show({ external: [tg, vl] });
		await fireEvent.click(button('Проверить «Входы»'));
		await settled();
		expect(api.probeThirdParty).toHaveBeenCalledExactlyOnceWith('https://h/vl');
		expect(api.getCatalog).toHaveBeenCalledTimes(2);
	});

	it('is locked while another operation runs', async () => {
		await show({ external: [tg], operation: single('firc', 'install') });
		expect(button('Проверить «Телеграм»').disabled).toBe(true);
	});

	it('is locked while the request is in flight', async () => {
		await show({ external: [tg, vl] });
		api.probeThirdParty.mockReturnValue(new Promise(() => {}));
		await fireEvent.click(button('Проверить «Телеграм»'));
		expect(button('Проверить «Входы»').disabled).toBe(true);
	});

	it.each([
		['a running check', { operation: single('x-tg', 'probe') }],
		['a downloaded archive', { pending: pending() }],
	])('is hidden with the form during %s', async (_, over) => {
		await show({ external: [tg], ...over });
		expect(screen.queryByText('Телеграм')).toBeNull();
	});
});

describe('загрузка', () => {
	it('shows the progress and can be cancelled', async () => {
		const { state } = await show({ operation: single(null, 'probe') });
		expect(screen.getByText('Скачивается…')).toBeTruthy();
		state.progress = { name: null, step: 'download', done: MIB, total: 2 * MIB };
		await settled();
		expect(screen.getByText('Скачивается, 1 из 2 МБ')).toBeTruthy();
		// Сервер размера не назвал.
		state.progress = { name: null, step: 'download', done: 1.5 * MIB, total: 0 };
		await settled();
		expect(screen.getByText('Скачивается, 1,5 МБ')).toBeTruthy();
		answer({});
		await fireEvent.click(button('Отменить'));
		await settled();
		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(field()).toBeTruthy();
	});

	it.each([
		['a running check', { operation: single('x-foo', 'probe') }, 1],
		['a downloaded archive', { pending: pending() }, 1],
		['nothing', {}, 0],
	])('is brought into view for %s', async (_, over, times) => {
		await show(over);
		await settled();
		expect(scrolled).toHaveBeenCalledTimes(times);
	});
});

describe('скачанное', () => {
	it('shows the source from the core, not the typed url', async () => {
		await show();
		answer({ pending: pending() });
		await check();
		expect(value('Источник')).toBe('https://example.org/foo.tar.zst');
		expect(document.body.innerHTML).not.toContain('secret');
	});

	it('tells everything needed to decide', async () => {
		await show({
			modules: [entry('tg', { title: both('Телеграм') }), entry('firc', { title: both('FIRC') })],
			pending: pending({
				public: ['/api/m/x-foo/hook'],
				requires: { modules: ['firc', 'tg'], kmod: false },
				missing: ['tg'],
				installed: '0.4',
				installedSource: 'https://other.example/foo.tar.zst',
			}),
		});
		expect(value('Название')).toBe('Foo x-foo');
		expect(value('Движок')).toBeUndefined();
		expect(value('Автор')).toBe('Ivan');
		expect(value('Версия')).toBe('0.5 установлена 0.4');
		expect(value('Сейчас установлен из')).toBe('https://other.example/foo.tar.zst');
		expect(value('SHA-256')).toBe(SHA);
		expect(value('Права')).toBe('видит туннели, меняет настройки роутера, future.right');
		expect(value('Открыто без входа')).toBe('/api/m/x-foo/hook');
		expect(value('Нужны компоненты')).toBe('FIRC, Телеграм');
		expect(value('Размер')).toBe('2 МБ, распакованный — 5 МБ');
		expect(screen.getByText('Не хватает: Телеграм. Без этого компонент не запустится.')).toBeTruthy();
		expect(screen.getByText('Компонент получит полный доступ к роутеру.')).toBeTruthy();
	});

	it('an engine says what it does not work with', async () => {
		const shoes = row('shoes', { title: both('Движок прокси'), exclusive: { group: 'routing', holder: 'shoes' } });
		await show({ pending: pending({ title: both('x-foo'), exclusive: { group: 'routing', locks: [] } }) }, [shoes]);
		expect(value('Движок')).toContain('Сейчас включён «Движок прокси», установка его не выключит.');
		// Название и есть имя: второй раз не нужно.
		expect(value('Название')).toBe('x-foo');
	});

	it('confirm sends the shown sha256', async () => {
		const { onconfirmed } = await show({ pending: pending() });
		await fireEvent.click(button('Установить'));
		expect(api.confirmThirdParty).toHaveBeenCalledExactlyOnceWith(SHA);
		await settled();
		expect(onconfirmed).toHaveBeenCalledOnce();
	});

	it('a refused confirm shows the new archive and the reason', async () => {
		const { onconfirmed } = await show({ pending: pending() });
		api.confirmThirdParty.mockRejectedValue(new ApiError('conflict', 'скачан другой архив', 409));
		answer({ pending: pending({ sha256: 'b'.repeat(64) }) });
		await fireEvent.click(button('Установить'));
		await settled();
		expect(onconfirmed).not.toHaveBeenCalled();
		expect(value('SHA-256')).toBe('b'.repeat(64));
		expect(screen.getByRole('alert').textContent).toContain('скачан другой архив');
	});

	it('same archive hides install', async () => {
		await show({ pending: pending({ same: true, installed: '0.5' }) });
		expect(screen.getByText('Обновлений нет: этот архив уже установлен.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Установить' })).toBeNull();
	});

	it('cancel forgets the archive', async () => {
		await show({ pending: pending() });
		answer({});
		await fireEvent.click(button('Отменить'));
		await settled();
		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(field()).toBeTruthy();
	});
});
