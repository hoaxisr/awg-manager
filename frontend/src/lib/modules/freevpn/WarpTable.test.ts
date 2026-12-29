import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { check, down, entry, row, status } from './rows.test-helper';
import WarpTable from './WarpTable.svelte';

const rows = [
	row(),
	row({ id: 't-2', name: 'WARP 2', colo: 'FRA', status: status('error'), reason: 'WAN не поднят', handshake: null }),
	row({ id: 't-3', name: 'WARP 3', colo: '', status: status('off'), enabled: false }),
];

function show(over = {}) {
	const on = { ontoggle: vi.fn(), onopen: vi.fn(), onadd: vi.fn() };
	return { ...on, ...render(WarpTable, { props: { rows, checks: { 't-plcaaa': [entry(1)] }, locale: 'ru', toggling: null, busy: false, ...on, ...over } }) };
}
const cells = (i: number) =>
	[...document.querySelectorAll('tbody tr')[i].querySelectorAll('td')].map((td) => td.textContent?.replace(/\s+/g, ' ').trim());
const toggles = () => screen.getAllByRole<HTMLInputElement>('checkbox');

afterEach(cleanup);

describe('WarpTable', () => {
	it('table opens the detail by name and adds by button', async () => {
		const { onopen, onadd, rerender } = show();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP 2' }));
		expect(onopen.mock.calls).toEqual([['t-2']]);
		const add = screen.getByRole<HTMLButtonElement>('button', { name: '+ Добавить WARP' });
		await fireEvent.click(add);
		expect(onadd).toHaveBeenCalledTimes(1);
		await rerender({ busy: true });
		expect(add.disabled).toBe(true);
	});

	it('table has a strip of checks for each connection', () => {
		show();
		expect(screen.getAllByRole('columnheader').map((th) => th.textContent)).toEqual([
			'Подключение',
			'Состояние',
			'Проверки',
			'Сервер',
			'Последняя связь',
		]);
		// У остальных проверок ещё не было.
		expect(screen.getAllByRole('img')).toHaveLength(1);
	});

	it('one failed check does not argue with "working"', () => {
		show({ rows: [row({ check: check({ state: 'failing', fails: 1, last: down().last }) })] });
		expect(cells(0)[1]).toBe('Работает');
	});

	it('a paused check is grey and says what it waits for', () => {
		show({ rows: [row({ status: status('paused'), check: check({ state: 'paused' }) })] });
		expect(cells(0)[1]).toMatch(/^Ждёт интернета Проверка на паузе: у роутера нет интернета или не работает подключение/);
	});

	it('old checks are not shown as the present ones', () => {
		show({ rows: [row({ enabled: false, status: status('off') })] });
		expect(screen.queryByRole('img')).toBeNull();
		cleanup();
		show({ rows: [row({ check: check({ state: 'off', last: undefined, settings: { enabled: false } }) })] });
		expect(screen.queryByRole('img')).toBeNull();
	});

	it('a connection without a link says why', () => {
		show({ rows: [row({ status: status('no_link'), check: down() })] });
		expect(cells(0)[1]).toBe('Нет связи Сервер не отвечает 14 минут.');
	});

	it('row shows state, city and last contact', () => {
		show();
		expect(cells(0).slice(0, 4)).toEqual(['WARP HEL', 'Работает, 41 мс', '', 'Хельсинки']);
		expect(cells(1)).toEqual(['WARP 2', 'Ошибка Подключение не поднялось. Подробности WAN не поднят', '', 'Франкфурт', 'Последняя связь: ещё не было']);
		expect(document.querySelectorAll('details')).toHaveLength(1);
		expect(document.querySelector('details')!.open).toBe(false);
		expect(cells(2).slice(1, 4)).toEqual(['Выключен', '', '162.159.192.1:2408']);
	});

	it('toggle names its connection and only one request runs at a time', async () => {
		const { ontoggle, rerender } = show();
		await fireEvent.click(toggles()[2]);
		expect(ontoggle.mock.calls).toEqual([['t-3', true]]);
		expect(toggles()[2].checked).toBe(false);
		await rerender({ toggling: 't-3' });
		expect(toggles().map((t) => t.disabled)).toEqual([true, true, true]);
	});
});
