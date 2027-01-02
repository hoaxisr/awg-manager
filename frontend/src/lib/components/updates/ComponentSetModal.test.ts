import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleRow } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { both, catalog, entry, pending, row, single, takes } from './fixtures.test-helper';

const api = vi.hoisted(() => ({ listModules: vi.fn(), getCatalog: vi.fn(), applySet: vi.fn() }));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));

import ComponentSetModal from './ComponentSetModal.svelte';
import { ComponentsState } from './componentsState.svelte';

const MIB = 1024 * 1024;
const cat = (over: Partial<CatalogView> = {}) =>
	catalog({
		modules: [
			entry('firc', { title: both('FIRC') }),
			entry('terminal', { title: both('Терминал'), group: 'system', description: both('Командная строка в браузере') }),
			entry('tg', { title: both('Телеграм'), diskBytes: 9 * MIB }),
			entry('bot', { title: both('Бот'), requires: ['tg'], diskBytes: MIB }),
		],
		installed: { firc: takes(MIB), terminal: takes(MIB) },
		freeBytes: 41 * MIB,
		...over,
	});
const installed = [row('firc', { title: both('FIRC') }), row('terminal', { title: both('Терминал') })];

async function show(over: Partial<CatalogView> = {}, list: ModuleRow[] = installed) {
	answer(list, over);
	const state = new ComponentsState();
	await state.reload();
	const onclose = vi.fn();
	render(ComponentSetModal, { props: { state, onclose } });
	return { state, onclose };
}
function answer(list: ModuleRow[], over: Partial<CatalogView> = {}) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(cat(over));
}
const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const tick = (name: string) => fireEvent.click(box(name));
const mark = (name: string) => box(name).closest('label')?.previousElementSibling?.textContent;
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const settled = () => new Promise((r) => setTimeout(r));

beforeEach(() => {
	Element.prototype.scrollIntoView = () => {};
	api.applySet.mockResolvedValue({ id: 1 });
});
afterEach(() => Object.values(api).forEach((fn) => fn.mockReset()));

describe('строки', () => {
	it('marks follow the checkbox', async () => {
		await show();
		expect([mark('Терминал'), mark('Телеграм')]).toEqual(['Установлен', 'Не установлен']);
		await tick('Терминал');
		await tick('Телеграм');
		expect([mark('Терминал'), mark('Телеграм')]).toEqual(['Будет удалён', 'Будет установлен']);
	});

	it('name expands the description', async () => {
		await show();
		const name = button('Терминал');
		expect(name.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByText(/Командная строка/)).toBeNull();
		await fireEvent.click(name);
		expect(name.getAttribute('aria-expanded')).toBe('true');
		expect(screen.getByText(/Командная строка/).textContent?.replace(/\s+/g, ' ').trim()).toBe('Командная строка в браузере. Занимает 1 МБ.');
	});

	it('checking a component checks what it requires', async () => {
		await show();
		await tick('Бот');
		expect(box('Телеграм').checked).toBe(true);
		await tick('Телеграм');
		expect(box('Бот').checked).toBe(false);
	});
});

it('an unread catalog is told about', async () => {
	await show();
	expect(screen.queryByText(/ещё не получен/)).toBeNull();
	cleanup();
	await show({ modules: [] });
	expect(screen.getByText('Список компонентов ещё не получен. Новые сейчас не поставить, установленные можно удалить.')).toBeTruthy();
	expect(mark('FIRC')).toBe('Установлен');
});

it('a version for another AWG Manager cannot be ticked, nor can what needs it', async () => {
	await show({ modules: [entry('bot', { title: both('Бот'), requires: ['tg'] }), entry('tg', { title: both('Телеграм'), needsCore: '4.0.0' }), entry('ok', { title: both('Годный') })] });
	expect([box('Бот').disabled, box('Телеграм').disabled, box('Годный').disabled]).toEqual([true, true, false]);
	expect(screen.getAllByText('Нужен AWG Manager 4.0.0')).toHaveLength(2);
	// Установленный снять можно, какой бы ни была версия в списке.
	expect(box('FIRC').disabled).toBe(false);
});

it('says whose rules may stay when an unreadable one is unticked', async () => {
	const broken = row('terminal', { title: both('Терминал'), state: 'failed', hookless: true });
	await show({}, [installed[0], broken]);
	await tick('FIRC');
	expect(screen.queryByText(/убрать за собой/)).toBeNull();
	await tick('Терминал');
	expect(screen.getByText('Не смогут убрать за собой: Терминал. Их правила могут остаться в роутере до его перезагрузки.')).toBeTruthy();
	await tick('Терминал');
	expect(screen.queryByText(/убрать за собой/)).toBeNull();
});

describe('применить', () => {
	it('sends both lists and closes on 202', async () => {
		const { onclose } = await show();
		await tick('Терминал');
		await tick('Бот');
		await fireEvent.click(button('Применить'));
		expect(api.applySet).toHaveBeenCalledExactlyOnceWith(['tg', 'bot'], [{ name: 'terminal', settings: 'keep' }]);
		await settled();
		expect(onclose).toHaveBeenCalledOnce();
	});

	it('erases the settings of every removed component when asked', async () => {
		await show();
		expect(screen.queryByRole('checkbox', { name: 'Удалить вместе с настройками' })).toBeNull();
		await tick('Терминал');
		await tick('FIRC');
		expect(screen.getByText('Настройки снимаемых компонентов сохранятся.')).toBeTruthy();
		await tick('Удалить вместе с настройками');
		expect(screen.getByText('Настройки снимаемых компонентов будут удалены.')).toBeTruthy();
		await fireEvent.click(button('Применить'));
		expect(api.applySet).toHaveBeenCalledWith([], [
			{ name: 'firc', settings: 'delete' },
			{ name: 'terminal', settings: 'delete' },
		]);
	});

	it('the settings choice does not come back by itself', async () => {
		await show();
		await tick('Терминал');
		await tick('Удалить вместе с настройками');
		await tick('Терминал');
		await tick('FIRC');
		expect(box('Удалить вместе с настройками').checked).toBe(false);
	});

	it('the settings choice does not survive a removal made elsewhere', async () => {
		const { state } = await show();
		await tick('Терминал');
		await tick('Удалить вместе с настройками');
		answer([installed[0]]);
		await state.reload();
		await settled();
		await tick('FIRC');
		expect(box('Удалить вместе с настройками').checked).toBe(false);
	});

	it('apply is disabled without changes and while an operation runs', async () => {
		const { state } = await show();
		expect(button('Применить').disabled).toBe(true);
		await tick('Телеграм');
		expect(button('Применить').disabled).toBe(false);
		answer(installed, { operation: single('firc', 'install') });
		await state.reload();
		await settled();
		expect(button('Применить').disabled).toBe(true);
		expect(screen.getByText(/Идёт установка или удаление/)).toBeTruthy();
	});

	it('apply is sent once', async () => {
		await show();
		await tick('Телеграм');
		api.applySet.mockReturnValue(new Promise(() => {}));
		const apply = button('Применить');
		void fireEvent.click(apply);
		void fireEvent.click(apply);
		await settled();
		expect(api.applySet).toHaveBeenCalledOnce();
		expect(apply.disabled).toBe(true);
	});

	it('409 keeps the window, rereads and keeps user ticks', async () => {
		const { onclose } = await show();
		await tick('Терминал');
		await tick('Бот');
		api.applySet.mockRejectedValue(new ApiError('conflict', 'снимаемое нужно: x-foo', 409, { dependents: ['x-foo'] }));
		// Пока окно было открыто, появился сторонний, а FIRC сняли.
		answer([installed[1], row('x-foo', { title: both('Чужой'), source: 'thirdParty' })]);
		await fireEvent.click(button('Применить'));
		await settled();
		expect(onclose).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: удаляемое нужно компонентам: Чужой');
		expect(['Терминал', 'Бот', 'Телеграм', 'Чужой', 'FIRC'].map(mark)).toEqual([
			'Будет удалён',
			'Будет установлен',
			'Будет установлен',
			'Установлен',
			'Не установлен',
		]);
	});

	it('invalidation does not reset ticks', async () => {
		const { state } = await show();
		await tick('Терминал');
		await tick('Телеграм');
		answer([...installed]);
		await state.reload();
		await settled();
		expect([mark('Терминал'), mark('Телеграм')]).toEqual(['Будет удалён', 'Будет установлен']);
	});

	it('closing with unsaved ticks asks first', async () => {
		const { onclose } = await show();
		await tick('Телеграм');
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
		await fireEvent.click(button('Отмена'));
		expect(onclose).toHaveBeenCalledOnce();
	});
});

describe('место', () => {
	const line = () => screen.queryByText(/Свободно на диске/)?.textContent?.trim();

	it('is counted before and after the changes', async () => {
		await show();
		expect(line()).toBe('Свободно на диске 41 МБ.');
		await tick('Телеграм');
		expect(line()).toBe('Свободно на диске 41 МБ, после изменений — 32 МБ.');
	});

	it('no free space line when unknown', async () => {
		await show({ freeBytes: null });
		await tick('Телеграм');
		expect(line()).toBeUndefined();
		expect(document.body.textContent).not.toMatch(/NaN|null/);
		expect(button('Применить').disabled).toBe(false);
	});

	it('negative free space disables apply', async () => {
		await show({ freeBytes: 6 * MIB });
		await tick('Телеграм');
		expect(line()).toBe('Свободно на диске 6 МБ. Не хватает 3 МБ.');
		expect(button('Применить').disabled).toBe(true);
		expect(screen.queryByText(/сотрётся/)).toBeNull();
	});

	it('the reserve and the archive are counted: the core would refuse', async () => {
		await show({ freeBytes: 12 * MIB, reserveBytes: 4 * MIB });
		await tick('Телеграм');
		expect(line()).toBe('Свободно на диске 12 МБ. Не хватает 1 МБ.');
		expect(button('Применить').disabled).toBe(true);
	});

	// Мало и вместе со стёртым — ядро откажет всему набору.
	it('a downloaded archive too small to help does not allow the set', async () => {
		await show({ freeBytes: 6 * MIB, pending: pending({ diskBytes: 3 * MIB + 99, unpackedSize: 9 * MIB }) });
		await tick('Телеграм');
		expect(button('Применить').disabled).toBe(true);
		expect(screen.queryByText(/сотрётся/)).toBeNull();
	});

	it('a downloaded archive goes before the version being replaced', async () => {
		const list = [row('tg', { title: both('Телеграм'), state: 'outdated' })];
		// «Телеграм» — 9 МБ, «Бот» — 1 МБ, архив — 100 байт: с местом прежней версии хватает, без него нет.
		const over = { installed: { tg: takes(8 * MIB) }, freeBytes: 10 * MIB + 99 };
		await show({ ...over, pending: pending() }, list);
		expect(screen.queryByText(/сотрётся/)).toBeNull();
		await tick('Бот');
		expect(line()).toBe('Свободно на диске 10 МБ, после изменений — 8 МБ.');
		expect(screen.getByText(/сначала сотрётся скачанный архив/)).toBeTruthy();
		expect(button('Применить').disabled).toBe(false);
		cleanup();
		await show({ ...over, freeBytes: 10 * MIB + 100, pending: pending() }, list);
		await tick('Бот');
		expect(screen.queryByText(/сотрётся/)).toBeNull();
		cleanup();
		// Стирать нечего.
		await show(over, list);
		await tick('Бот');
		expect(screen.queryByText(/сотрётся/)).toBeNull();
	});

	it('a downloaded archive gives way to the set', async () => {
		// Архив «Телеграма» — 100 байт.
		await show({ freeBytes: 6 * MIB, pending: pending({ diskBytes: 3 * MIB + 100 }) });
		expect(screen.queryByText(/сотрётся/)).toBeNull();
		await tick('Телеграм');
		expect(screen.getByText(/сначала сотрётся скачанный архив/)).toBeTruthy();
		expect(button('Применить').disabled).toBe(false);
		await fireEvent.click(button('Применить'));
		expect(api.applySet).toHaveBeenCalledExactlyOnceWith(['tg'], []);
	});
});

// Переезд окна в <body> сбрасывает прокрутку: раньше него прокручивать без толку.
it('a running probe is scrolled to after the window has settled in body', async () => {
	const parents: (Element | null | undefined)[] = [];
	Element.prototype.scrollIntoView = function () {
		parents.push(this.closest('.modal-backdrop')?.parentElement);
	};
	await show({ operation: { ...single('x-foo', 'install'), kind: 'probe' } });
	await settled();
	expect(parents).toEqual([document.body]);
});
