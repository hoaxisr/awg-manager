import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type { ModuleRow } from '$lib/api/coreModules';
import ComponentStateModal from './ComponentStateModal.svelte';
import { both, catalog, entry, row } from './fixtures.test-helper';
import { tableRows } from './view';

function open(over: Partial<ModuleRow>, props = {}) {
	const r = row('terminal', { title: both('Терминал'), state: 'failed', ...over });
	const onaction = vi.fn();
	render(ComponentStateModal, {
		props: { row: r, shown: tableRows([r], catalog(), null, 'ru')[0], busy: false, operating: false, error: null, onaction, onclose: vi.fn(), ...props },
	});
	return onaction;
}
const buttons = () => screen.getAllByRole('button').map((b) => b.textContent?.trim() || b.getAttribute('aria-label'));
const click = (name: string) => fireEvent.click(screen.getAllByRole('button', { name }).at(-1)!);

describe('ComponentStateModal', () => {
	it('shows the state, the reason and the output of the core', () => {
		open({ actions: ['start', 'reset'], reason: { code: 'refused', message: 'порт занят' }, stderrTail: ['I старт', 'E порт занят: 7681'] });
		expect(screen.getByText('Остановился')).toBeTruthy();
		expect(screen.getByText('Компонент отказался запускаться. Обновите или переустановите его, причина — в «Журнале»')).toBeTruthy();
		expect(screen.getByText('Подробности').closest('details')!.textContent).toBe('Подробностипорт занят');
		expect(document.querySelector('pre')?.textContent).toBe('I старт\nE порт занят: 7681');
	});

	it('offers only the actions the core sent, unknown ones are skipped', async () => {
		const onaction = open({ actions: ['start', 'frobnicate', 'reset'] });
		expect(buttons()).toEqual(['Закрыть', 'Запустить', 'Сбросить настройки']);
		await click('Запустить');
		expect(onaction).toHaveBeenCalledExactlyOnceWith('start', 'keep');
	});

	it('reset asks first', async () => {
		const onaction = open({ actions: ['reset'] });
		await click('Сбросить настройки');
		expect(onaction).not.toHaveBeenCalled();
		expect(screen.getByText('Сбросить настройки «Терминал»?')).toBeTruthy();
		await click('Сбросить настройки');
		expect(onaction).toHaveBeenCalledExactlyOnceWith('reset', 'keep');
	});

	// Мутации: спрашивать всегда; не спрашивать; сравнить строками (`1.10.0` < `1.9.0`) → красный.
	it.each([
		['стоит новее списка', { version: '1.10.0' }, { version: '1.9.0' }, true],
		['та же', { version: '1.9.0' }, { version: '1.9.0' }, false],
		['стоящая негодна: меняют не ради отката', { version: '1.10.0', state: 'outdated', update: true }, { version: '1.9.0', update: true }, false],
		['версия не прочитана', { version: undefined }, { version: '1.9.0' }, false],
	] as const)('переустановка: %s', async (_, over, e, asks) => {
		const onaction = open({ actions: ['install'], ...over }, { entry: entry('terminal', e) });
		const name = 'update' in over ? 'Обновить' : 'Переустановить';
		await click(name);
		expect(screen.queryByText('Стоит 1.10.0, а в списке — более старая 1.9.0: она встанет вместо 1.10.0.') !== null).toBe(asks);
		expect(onaction).toHaveBeenCalledTimes(asks ? 0 : 1);
		if (asks) await click(name);
		expect(onaction).toHaveBeenCalledExactlyOnceWith('install', 'keep');
	});

	it('uninstall asks and keeps the settings unless told otherwise', async () => {
		const onaction = open({ actions: ['uninstall'] });
		await click('Удалить');
		const box = () => screen.getByRole<HTMLInputElement>('checkbox', { name: 'Удалить вместе с настройками' });
		expect(box().checked).toBe(false);
		await fireEvent.click(box());
		await click('Отмена');
		// Прежний выбор не помнится.
		await click('Удалить');
		expect(box().checked).toBe(false);
		await click('Удалить');
		expect(onaction).toHaveBeenCalledExactlyOnceWith('uninstall', 'keep');
	});

	it('says what becomes of the settings', async () => {
		open({ actions: ['start', 'reset', 'uninstall'] });
		await click('Удалить');
		expect(screen.getByText('Настройки компонента сохранятся.')).toBeTruthy();
		expect(screen.queryByText(/Убрать за собой/)).toBeNull();
		await fireEvent.click(screen.getByRole('checkbox'));
		expect(screen.getByText('Настройки компонента будут удалены.')).toBeTruthy();
		expect(screen.queryByText('Настройки компонента сохранятся.')).toBeNull();
	});

	it('says once that the files are damaged, the core words are under the details', () => {
		const message = 'файлы компонента повреждены: manifest.json: нет файла';
		open({ actions: ['install', 'uninstall'], reason: { code: 'files_damaged', message }, hookless: true });
		expect(screen.getByText('Файлы повреждены')).toBeTruthy();
		const details = screen.getByText('Подробности').closest('details')!;
		expect([details.open, details.textContent]).toEqual([false, 'Подробностифайлы компонента повреждены: manifest.json: нет файла']);
		expect(document.querySelector('p.reason')).toBeNull();
	});

	it('the reason of an outdated one is told at once: its state does not say it', () => {
		const reason = { code: 'wrong_contract', message: 'нужна версия компонента для контракта 1', details: { contract: 1 } };
		open({ state: 'outdated', actions: ['install', 'uninstall'], reason, hookless: true });
		expect(screen.getByText('Компонент не подходит к этой версии AWG Manager: обновите его (контракт 1)', { selector: 'p' })).toBeTruthy();
		// Слова ядра с технической подробностью — под раскрытием.
		expect(screen.getByText('Подробности')).toBeTruthy();
		expect(screen.getByText('Подробности').closest('details')!.textContent).toContain(reason.message);
	});

	it.each(['failed', 'outdated'] as const)('warns that a %s one the core cannot clean up may leave its rules', async (state) => {
		open({ state, actions: ['uninstall'], hookless: true });
		await click('Удалить');
		expect(screen.getByText('Убрать за собой компонент не сможет: его правила могут остаться до перезагрузки роутера.')).toBeTruthy();
	});

	it('is locked while a request is in flight and shows a refusal', () => {
		open({ actions: ['start', 'install'] }, { busy: true, error: new Error('идёт другая операция') });
		for (const name of ['Запустить', 'Переустановить']) expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(true);
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: идёт другая операция');
	});
});
