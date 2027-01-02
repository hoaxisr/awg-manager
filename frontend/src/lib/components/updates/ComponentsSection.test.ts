import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleError, ModuleRow, MenuItem } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { applying, both, catalog, entry, pending, row, single, takes } from './fixtures.test-helper';

const api = vi.hoisted(() => ({
	listModules: vi.fn(),
	getCatalog: vi.fn(),
	abortOperation: vi.fn(),
	installModule: vi.fn(),
	uninstallModule: vi.fn(),
	moduleAction: vi.fn(),
	hideThirdError: vi.fn(),
}));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));

import ComponentsSection from './ComponentsSection.svelte';
import { takeHanded } from './thirdPartyUpload.svelte';
import { ComponentsState } from './componentsState.svelte';

const terminal = (over: Partial<ModuleRow> = {}) => row('terminal', { title: both('Терминал'), description: both('Командная строка'), ...over });

async function show(list: ModuleRow[], cat: Partial<CatalogView> = {}) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(catalog(cat));
	const state = new ComponentsState();
	await state.reload();
	const onpick = vi.fn();
	render(ComponentsSection, { props: { state, onpick } });
	return { state, onpick };
}
const button = (name: string) => screen.getAllByRole<HTMLButtonElement>('button', { name }).at(-1)!;
const click = (name: string) => fireEvent.click(button(name));
const settled = () => new Promise((r) => setTimeout(r));

beforeEach(() => {
	for (const fn of [api.abortOperation, api.installModule, api.uninstallModule, api.moduleAction, api.hideThirdError]) fn.mockResolvedValue(undefined);
});
afterEach(() => Object.values(api).forEach((fn) => fn.mockReset()));

describe('таблица', () => {
	it('renders a row per installed component with state and size', async () => {
		await show([terminal({ menu: [{ href: '/terminal' } as MenuItem] }), row('x-foo', { title: both('Чужой'), source: 'thirdParty', state: 'stopped' })], {
			installed: { terminal: takes(1258291) },
		});
		const cells = screen.getAllByRole('row').slice(1).map((r) => within(r).getAllByRole('cell').map((c) => c.textContent?.replace(/\s+/g, ' ').trim()));
		expect(cells).toEqual([
			['Терминал Командная строка', '3.0.0', 'Работает', '1,2 МБ'],
			['Чужой Сторонний', '3.0.0', 'Остановлен Подробнее', '—'],
		]);
		expect(screen.getByRole('link', { name: 'Терминал' }).getAttribute('href')).toBe('/terminal');
		expect(screen.queryByRole('link', { name: 'Чужой' })).toBeNull();
	});

	it('empty list shows the plate', async () => {
		const { onpick } = await show([]);
		expect(screen.getByText('Компонентов нет')).toBeTruthy();
		expect(screen.queryByRole('table')).toBeNull();
		await click('Изменить набор компонентов');
		expect(onpick).toHaveBeenCalledOnce();
	});

	it('a failed refresh keeps the table and offers a retry', async () => {
		const { state } = await show([terminal()]);
		api.getCatalog.mockRejectedValueOnce(new Error('ядро перезапускается'));
		await state.reload();
		expect((await screen.findByRole('alert')).textContent).toContain('Не удалось обновить список: ядро перезапускается');
		expect(screen.getByRole('table')).toBeTruthy();
		await click('Повторить');
		await settled();
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('окно причины', () => {
	const failed = (over: Partial<ModuleRow> = {}) => terminal({ state: 'failed', actions: ['start', 'reset'], reason: { code: 'refused', message: 'порт занят' }, ...over });

	it('reason link opens the modal with actions from the core', async () => {
		await show([failed()]);
		await click('Терминал: причина');
		const modal = within(screen.getByRole('dialog'));
		expect(modal.getByText('порт занят')).toBeTruthy();
		expect(modal.getAllByRole('button').map((b) => b.textContent?.trim()).filter(Boolean)).toEqual(['Запустить', 'Сбросить настройки']);
	});

	it('an accepted action rereads the list and closes the modal', async () => {
		await show([failed()]);
		await click('Терминал: причина');
		api.listModules.mockResolvedValue([terminal()]);
		await click('Запустить');
		await settled();
		expect(api.moduleAction).toHaveBeenCalledExactlyOnceWith('terminal', 'start');
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByText('Работает')).toBeTruthy();
	});

	it('uninstall asks and sends the chosen settings', async () => {
		await show([failed({ actions: ['reset', 'uninstall'] })]);
		await click('Терминал: причина');
		await click('Удалить');
		await fireEvent.click(screen.getByRole('checkbox'));
		await click('Удалить');
		expect(api.uninstallModule).toHaveBeenCalledExactlyOnceWith('terminal', 'delete');
	});

	it('a damaged component is removed like any other: the core knows what to skip', async () => {
		await show([failed({ actions: ['install', 'uninstall'], hookless: true })]);
		await click('Терминал: причина');
		await click('Удалить');
		await click('Удалить');
		expect(api.uninstallModule).toHaveBeenCalledExactlyOnceWith('terminal', 'keep');
	});

	it('an update without the link tells at once to install from it', async () => {
		await show([failed({ name: 'x-foo', title: both('Чужой'), source: 'thirdParty', actions: ['install'] })]);
		api.installModule.mockRejectedValue(Object.assign(new Error('ссылка не прочитана'), { code: 'conflict', details: { relink: true } }));
		await click('Чужой: причина');
		await click('Обновить');
		await settled();
		expect(screen.getByText('Поставьте компонент заново из файла или по ссылке.').closest('details')).toBeNull();
	});

	it.each([
		['an installation', single('tg', 'install')],
		['a third-party download', single(null, 'probe')],
		['a panel update', single(null, 'core')],
	])('during %s only what the core would refuse is off', async (_, operation) => {
		const { state } = await show([failed({ actions: ['start', 'reset', 'install', 'uninstall'] })]);
		await click('Терминал: причина');
		const off = () => within(screen.getByRole('dialog')).getAllByRole<HTMLButtonElement>('button').filter((b) => b.disabled).map((b) => b.textContent?.trim());
		expect(off()).toEqual([]);
		api.getCatalog.mockResolvedValue(catalog({ operation }));
		await state.reload();
		await settled();
		expect(off()).toEqual(['Переустановить', 'Удалить']);
	});

	it('a refusal stays in the modal with components named by title', async () => {
		await show([failed({ actions: ['uninstall'] }), row('bot', { title: both('Бот') })]);
		api.uninstallModule.mockRejectedValue(Object.assign(new Error('terminal нужен: bot'), { code: 'conflict', details: { dependents: ['bot'] } }));
		await click('Терминал: причина');
		await click('Удалить');
		await click('Удалить');
		await settled();
		expect(within(screen.getByRole('dialog')).getByRole('alert').textContent).toContain('Не выполнено: этот компонент нужен другим: Бот');
		// Следующее открытие — без прежнего отказа.
		await click('Закрыть');
		expect(screen.queryByRole('alert')).toBeNull();
		await click('Терминал: причина');
		expect(screen.queryByRole('alert')).toBeNull();
	});

	describe('a window changed while the core answers', () => {
		const two = [failed({ actions: ['start'] }), failed({ name: 'bot', title: both('Бот'), actions: ['start'] })];
		const later = () => {
			let settle = { resolve: () => {}, reject: (_: Error) => {} };
			api.moduleAction.mockReturnValueOnce(new Promise<void>((resolve, reject) => (settle = { resolve, reject })));
			return settle;
		};
		async function changeWindow() {
			await show(two);
			const answer = later();
			await click('Терминал: причина');
			await click('Запустить');
			await click('Закрыть');
			await click('Бот: причина');
			return answer;
		}

		it('a refusal is told on the page, not in the other window', async () => {
			(await changeWindow()).reject(new Error('порт занят другим'));
			await settled();
			const modal = within(screen.getByRole('dialog', { name: 'Бот' }));
			expect(modal.queryByRole('alert')).toBeNull();
			expect(screen.getByRole('alert').textContent).toContain('Терминал: не выполнено: порт занят другим');
			// Чужое окно отказа не читало: закрытие его не гасит.
			await click('Закрыть');
			expect(screen.getByRole('alert')).toBeTruthy();
		});

		it('a success does not close the other window', async () => {
			(await changeWindow()).resolve();
			await settled();
			expect(screen.getByRole('dialog', { name: 'Бот' })).toBeTruthy();
		});
	});

	it('a refusal about a component that is gone is dropped', async () => {
		await show([failed({ actions: ['uninstall'] }), row('bot')]);
		api.uninstallModule.mockRejectedValue(new Error('обрыв'));
		await click('Терминал: причина');
		await click('Удалить');
		// Ответ потерялся, а ядро удалило.
		api.listModules.mockResolvedValue([row('bot')]);
		await click('Удалить');
		await settled();
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('does not open by itself when the component comes back', async () => {
		const { state } = await show([failed()]);
		await click('Терминал: причина');
		for (const list of [[], [failed()]]) {
			api.listModules.mockResolvedValue(list);
			await state.reload();
			await settled();
		}
		expect(screen.getByRole('table')).toBeTruthy();
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('updating a third-party component leads to the window with its download', async () => {
		const { onpick } = await show([failed({ name: 'x-foo', source: 'thirdParty', actions: ['install'] }), failed({ actions: ['install'] })]);
		await fireEvent.click(screen.getAllByRole('button', { name: 'Терминал: причина' })[0]);
		api.getCatalog.mockResolvedValue(catalog({ operation: single('x-foo', 'probe') }));
		await click('Обновить');
		await settled();
		expect(api.installModule).toHaveBeenLastCalledWith('x-foo');
		expect(onpick).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Терминал: причина' })[1]);
		await click('Переустановить');
		await settled();
		expect(api.installModule).toHaveBeenLastCalledWith('terminal');
		expect(onpick).toHaveBeenCalledOnce();
	});
});

describe('сторонний', () => {
	const third = (over: Partial<ModuleRow> = {}) =>
		row('x-foo', { title: both('Чужой'), source: 'thirdParty', actions: ['stop', 'install', 'uninstall'], ...over });

	it('a running one can be updated', async () => {
		await show([third()]);
		await click('Чужой: подробнее');
		const names = within(screen.getByRole('dialog')).getAllByRole('button').map((b) => b.textContent?.trim());
		expect(names.filter(Boolean)).toEqual(['Остановить', 'Обновить', 'Удалить']);
		await click('Обновить');
		expect(api.installModule).toHaveBeenCalledExactlyOnceWith('x-foo');
	});

	it('a failure of a new one stays on the page', async () => {
		const { state } = await show([], { operation: { ...single('x-foo', 'install'), title: both('Foo') } });
		expect(screen.getByRole('cell', { name: 'Foo Сторонний' })).toBeTruthy();
		api.getCatalog.mockResolvedValue(catalog({ probeError: { kind: 'install', name: 'x-foo', title: both('Foo'), code: 'internal', message: 'E current: занято' } }));
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').querySelector('p')?.textContent).toBe('Не удалось установить «Foo»: внутренняя ошибка AWG Manager.');
		expect(screen.getByRole('alert').querySelector('details')?.textContent).toContain('E current: занято');
	});

	it('a failure met on arrival is shown with its advice', async () => {
		await show([], { probeError: { kind: 'probe', code: 'download_failed', message: 'HTTP 404' } });
		const text = screen.getByRole('alert').textContent;
		expect(text).toContain('Не удалось проверить архив: архив не скачался.');
		expect(text).toContain('Проверьте ссылку и интернет на роутере.');
		expect(text).toContain('HTTP 404');
	});

	it('a failure is named by the core, not by what the page has seen', async () => {
		const { state } = await show([], { pending: pending() });
		// Скачанное отменили и проверили другую ссылку с телефона, пока вкладка спала.
		api.getCatalog.mockResolvedValue(catalog({ probeError: { kind: 'probe', code: 'download_failed', message: 'HTTP 404' } }));
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось проверить архив: архив не скачался.');
		expect(screen.getByRole('alert').textContent).not.toContain('Foo');
	});

	it('a failure can be hidden', async () => {
		await show([], { probeError: { kind: 'probe', code: 'internal', message: 'x' } });
		api.getCatalog.mockResolvedValue(catalog());
		await click('Скрыть');
		await settled();
		expect(api.hideThirdError).toHaveBeenCalledOnce();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('a failure that could not be hidden says why', async () => {
		await show([], { probeError: { kind: 'probe', code: 'internal', message: 'x' } });
		api.hideThirdError.mockRejectedValueOnce(new Error('обрыв'));
		await click('Скрыть');
		await settled();
		expect(screen.getAllByRole('alert')[0].textContent).toContain('Не выполнено: обрыв');
		expect(button('Скрыть').disabled).toBe(false);
	});

	const probeError = (message: string) => ({ probeError: { kind: 'probe' as const, code: 'internal', message } });
	const reloaded = async (state: ComponentsState, over: Partial<CatalogView>) => {
		api.getCatalog.mockResolvedValue(catalog(over));
		await state.reload();
		await settled();
	};

	it('a refusal to hide stays with the failure it was about', async () => {
		const { state } = await show([], probeError('первый'));
		api.hideThirdError.mockRejectedValueOnce(new Error('обрыв'));
		await click('Скрыть');
		await reloaded(state, probeError('первый'));
		expect(document.body.textContent).toContain('Не выполнено: обрыв');
		await reloaded(state, probeError('второй'));
		expect(document.body.textContent).toContain('второй');
		expect(document.body.textContent).not.toContain('обрыв');
	});

	it('the same failure of the next download does not bring the old refusal', async () => {
		const { state } = await show([], probeError('первый'));
		api.hideThirdError.mockRejectedValueOnce(new Error('обрыв'));
		await click('Скрыть');
		await settled();
		await reloaded(state, { operation: single(null, 'probe') });
		await reloaded(state, probeError('первый'));
		expect(document.body.textContent).toContain('первый');
		expect(document.body.textContent).not.toContain('обрыв');
	});

	it('a late refusal is not shown at another failure', async () => {
		const { state } = await show([], probeError('первый'));
		let refuse = (_: Error) => {};
		api.hideThirdError.mockReturnValueOnce(new Promise((_, no) => (refuse = no)));
		await click('Скрыть');
		await reloaded(state, probeError('второй'));
		refuse(new Error('обрыв'));
		await settled();
		expect(document.body.textContent).toContain('второй');
		expect(document.body.textContent).not.toContain('обрыв');
	});

	it.each([
		['a downloaded archive', { pending: pending() }, '«Foo» скачан и ждёт подтверждения.'],
		['an archive with nothing new', { pending: pending({ same: true }) }, 'Обновлений нет: этот архив уже установлен.'],
		['a running download', { operation: single(null, 'probe') }, 'Скачивается…'],
	])('%s leads to the window', async (_, over, text) => {
		const { onpick } = await show([], over);
		expect(screen.getByText(text)).toBeTruthy();
		await click('Открыть');
		expect(onpick).toHaveBeenCalledOnce();
	});

	it('nothing is said without a third-party one', async () => {
		await show([terminal()]);
		expect(screen.queryByRole('button', { name: 'Открыть' })).toBeNull();
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('ход', () => {
	const steps = (kind: 'install' | 'uninstall') => [{ name: 'tg', kind, state: 'running' as const }];

	it('pick button turns into cancel while a cancellable operation runs', async () => {
		await show([], { modules: [entry('tg', { title: both('Телеграм') })], operation: applying(steps('install')) });
		expect(screen.getByText('Телеграм')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Изменить набор компонентов' })).toBeNull();
		expect(button('Отменить установку').disabled).toBe(false);
		expect(screen.getByText('Можно уйти со страницы: установка продолжится.')).toBeTruthy();
	});

	it('not cancellable → no cancel button', async () => {
		await show([terminal({ actions: [] })], { operation: single('terminal', 'install') });
		expect(screen.queryByRole('button', { name: /Отменить|Изменить/ })).toBeNull();
		expect(screen.getByText('Можно уйти со страницы: установка продолжится.')).toBeTruthy();
	});

	it('a removal is not called an installation', async () => {
		await show([terminal({ actions: [] })], { operation: applying([{ name: 'terminal', kind: 'uninstall', state: 'running' }]) });
		expect(button('Отменить удаление')).toBeTruthy();
		expect(screen.getByText('Можно уйти со страницы: удаление продолжится.')).toBeTruthy();
	});

	it('a panel update holds the set and offers no cancel', async () => {
		await show([terminal({ actions: [] })], { operation: single(null, 'core') });
		expect(button('Изменить набор компонентов').disabled).toBe(true);
		expect(screen.queryByRole('button', { name: /Отменить/ })).toBeNull();
		expect(screen.queryByText(/Можно уйти/)).toBeNull();
	});

	it('the core going silent during its own update is not a failure', async () => {
		const { state } = await show([terminal()], { operation: single(null, 'core') });
		api.getCatalog.mockRejectedValueOnce(new Error('ядро перезапускается'));
		await state.reload();
		await settled();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('a third-party download leaves the way to its window', async () => {
		await show([], { operation: single(null, 'probe') });
		expect(button('Изменить набор компонентов')).toBeTruthy();
		expect(screen.queryByText(/Можно уйти/)).toBeNull();
	});

	it('cancel is sent once and stays busy until the operation is gone', async () => {
		const { state } = await show([], { operation: applying(steps('install'), { id: 7 }) });
		api.getCatalog.mockResolvedValue(catalog({ operation: applying(steps('install'), { id: 7, cancellable: false }) }));
		const cancel = button('Отменить установку');
		void fireEvent.click(cancel);
		void fireEvent.click(cancel);
		await settled();
		await fireEvent.click(button('Отменить установку'));
		expect(api.abortOperation).toHaveBeenCalledExactlyOnceWith(7);
		expect(button('Отменить установку').disabled).toBe(true);
		api.getCatalog.mockResolvedValue(catalog());
		await state.reload();
		await settled();
		expect(button('Изменить набор компонентов')).toBeTruthy();
	});

	it.each([
		['is over', null],
		['gave way to another', applying(steps('install'), { id: 8 })],
	])('a cancel late for an operation that %s says nothing', async (_, operation) => {
		await show([], { operation: applying(steps('install'), { id: 7 }) });
		api.abortOperation.mockRejectedValueOnce(new ApiError('not_found', 'операции сейчас нет', 404));
		api.getCatalog.mockResolvedValue(catalog({ operation }));
		await click('Отменить установку');
		await settled();
		expect(api.abortOperation).toHaveBeenCalledOnce();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	// Ядро перезапустилось и начало своё раньше, чем страница увидела конец прерванной.
	it('the next operation can be cancelled even if the end of the cancelled one was missed', async () => {
		const { state } = await show([], { operation: applying(steps('install'), { id: 1 }) });
		await click('Отменить установку');
		await settled();
		api.getCatalog.mockResolvedValue(catalog({ operation: applying(steps('install'), { id: 2 }) }));
		await state.reload();
		await settled();
		await click('Отменить установку');
		expect(api.abortOperation).toHaveBeenLastCalledWith(2);
	});

	it('a refused cancel can be sent again', async () => {
		await show([], { operation: applying(steps('install')) });
		api.abortOperation.mockRejectedValueOnce(new Error('обрыв'));
		await click('Отменить установку');
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: обрыв');
		await click('Отменить установку');
		expect(api.abortOperation).toHaveBeenCalledTimes(2);
	});
});

describe('отказы', () => {
	const errors = (e: Partial<ModuleError>) => ({
		modules: [entry('terminal')],
		errors: { terminal: { code: 'internal', message: 'E x', force: false, settings: 'keep', kind: 'install', ...e } as ModuleError },
	});

	it('failure banner offers force where it helps and warns before sending', async () => {
		await show([terminal()], errors({ code: 'hook_failed', kind: 'uninstall', force: true }));
		expect(screen.getByRole('alert').textContent).toContain('Не удалось удалить «Терминал»: компонент не убрал свои правила.');
		await click('Удалить всё равно');
		expect(api.uninstallModule).not.toHaveBeenCalled();
		expect(screen.getByText(/^Правила компонента могут остаться до перезагрузки роутера\./)).toBeTruthy();
		expect(screen.getByText('Настройки компонента сохранятся.')).toBeTruthy();
		await click('Удалить всё равно');
		expect(api.uninstallModule).toHaveBeenCalledExactlyOnceWith('terminal', 'keep', true);
	});

	it('the choice about the settings survives the failure', async () => {
		await show([terminal()], errors({ code: 'ndms_rejected', kind: 'uninstall', force: true, settings: 'delete' }));
		await click('Повторить');
		expect(api.uninstallModule).toHaveBeenLastCalledWith('terminal', 'delete', undefined);
		await settled();
		await click('Удалить всё равно');
		expect(screen.getByText(/интерфейсы компонента.*Перезагрузка их не уберёт\.$/)).toBeTruthy();
		expect(screen.getByText('Настройки компонента будут удалены.')).toBeTruthy();
		await click('Удалить всё равно');
		expect(api.uninstallModule).toHaveBeenLastCalledWith('terminal', 'delete', true);
	});

	it('a failure force does not get past has no such button', async () => {
		await show([terminal()], errors({ code: 'hook_failed', kind: 'uninstall', force: false }));
		expect(screen.queryByRole('button', { name: 'Удалить всё равно' })).toBeNull();
	});

	it.each([
		['install', 'installModule', ['terminal']],
		['uninstall', 'uninstallModule', ['terminal', 'keep', undefined]],
	] as const)('retry repeats a failed %s', async (kind, fn, args) => {
		await show([terminal()], errors({ kind }));
		await click('Повторить');
		expect(api[fn]).toHaveBeenCalledExactlyOnceWith(...args);
	});

	it('a refused retry says so in its banner, with the numbers', async () => {
		await show([terminal()], errors({ code: 'no_space' }));
		api.installModule.mockRejectedValue(Object.assign(new Error('нужно 9437184'), { code: 'no_space', details: { need: 9437184, have: 6291456 } }));
		await click('Повторить');
		await settled();
		expect(screen.getAllByRole('alert')[0].textContent).toContain('Не выполнено: мало места');
		expect(screen.getAllByRole('alert')[0].textContent).toContain('Нужно 9 МБ, свободно 6 МБ.');
	});

	it('nothing can be repeated while an operation runs', async () => {
		await show([terminal()], { ...errors({ code: 'hook_failed', kind: 'uninstall', force: true }), operation: single('tg', 'install') });
		expect(button('Повторить').disabled).toBe(true);
		expect(button('Удалить всё равно').disabled).toBe(true);
	});
});

describe('сторонний без ссылки', () => {
	const foreign = row('x-foo', { title: both('Чужой'), source: 'thirdParty', state: 'stopped', actions: ['start', 'install', 'uninstall'] });
	const open = async (relink?: true) => {
		const shown = await show([foreign], { installed: { 'x-foo': { ...takes(1), relink } } });
		await click('Чужой: подробнее');
		return shown;
	};

	it('offers a file instead of «Обновить» and hands it to the set window', async () => {
		const { onpick } = await open(true);
		expect(screen.queryByRole('button', { name: 'Обновить' })).toBeNull();
		const input = screen.getByTestId<HTMLInputElement>('component-update-file');
		const clicked = vi.spyOn(input, 'click');
		await click('Обновить из файла');
		expect(clicked).toHaveBeenCalledOnce();

		const file = new File(['x'], 'x-foo.tar.zst');
		await fireEvent.change(input, { target: { files: [file] } });
		expect(takeHanded()).toBe(file);
		expect(onpick).toHaveBeenCalledOnce();
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(api.installModule).not.toHaveBeenCalled();
	});

	it('with a link keeps «Обновить»', async () => {
		await open();
		expect(screen.queryByRole('button', { name: 'Обновить из файла' })).toBeNull();
		await click('Обновить');
		expect(api.installModule).toHaveBeenCalledExactlyOnceWith('x-foo');
	});

	it('is locked while another operation runs', async () => {
		await show([foreign], { installed: { 'x-foo': { ...takes(1), relink: true } }, operation: single('firc', 'install') });
		await click('Чужой: подробнее');
		expect(button('Обновить из файла').disabled).toBe(true);
	});
});

describe('слот держит резервная копия', () => {
	it.each(['backup', 'restore'] as const)('%s: набор не меняется и это не установка', async (kind) => {
		await show([terminal()], { operation: single(null, kind) });
		expect(button('Изменить набор компонентов').disabled).toBe(true);
		expect(screen.queryByText(/уйти со страницы/)).toBeNull();
		expect(screen.queryByRole('button', { name: /Отменить/ })).toBeNull();
	});
});
