import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { m } from '$lib/i18n';
import { NOW, auto, check, down, entry, row, status } from './rows.test-helper';
import { contactText } from './rows';

const { copyToClipboard } = vi.hoisted(() => ({ copyToClipboard: vi.fn(async () => true) }));
vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));

import VpnDetail from './VpnDetail.svelte';

const children = createRawSnippet(() => ({ render: () => '<p>дополнительно</p>' }));

function show(over = {}) {
	const on = { ontoggle: vi.fn(), onswitch: vi.fn(), onautooff: vi.fn(), ontune: vi.fn(), onhistory: vi.fn() };
	const props = { row: row(), checks: [entry(1)], switching: false, stopping: false, locale: 'ru' as const, toggling: false, busy: false, children, ...on, ...over };
	return { ...on, props, ...render(VpnDetail, { props }) };
}
const toggle = () => screen.getByRole<HTMLInputElement>('checkbox', { name: 'Включить «WARP HEL»' });
const switchButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Сменить сервер' });
const value = (label: string) => screen.getByText(label).nextElementSibling?.textContent?.replace(/\s+/g, ' ').trim();

afterEach(() => {
	cleanup();
	copyToClipboard.mockClear();
});

describe('VpnDetail', () => {
	it('detail shows the checks and the rows in order', () => {
		const { container } = show();
		const strip = screen.getByRole('slider', { name: 'Последние проверки' });
		expect(strip.compareDocumentPosition(screen.getByText('Сервер')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect([...container.querySelectorAll('.kv-label')].map((l) => l.textContent)).toEqual([
			'Сервер',
			'Задержка',
			'Последняя связь',
			'Получено / отправлено',
			'Автоматическая смена',
			'Смены сервера',
			'Тариф',
		]);
	});

	it('what the core or the module has not told is not invented', () => {
		const { container } = show({ row: row({ check: null, auto: null }), checks: [] });
		expect(container.textContent).not.toMatch(/Последние проверки|Задержка|Автоматическая смена|Смены сервера/);
	});

	it('no link: the reason and one way out', async () => {
		const { rerender, onswitch, container } = show({ row: row({ status: status('no_link'), check: down() }) });
		const action = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });
		expect(container.textContent).toContain('Сервер не отвечает 14 минут.');
		expect(value('Задержка')).toBe('нет ответа');
		// Второй кнопки с тем же действием внизу нет.
		expect(action('Сменить сервер')).toBeNull();
		await fireEvent.click(action('Искать сейчас')!);
		expect(onswitch).toHaveBeenCalledTimes(1);
		await rerender({ busy: true });
		expect(action('Искать сейчас')?.disabled).toBe(true);
		await rerender({ row: row({ status: status('no_link'), check: down(), auto: auto({ enabled: false }) }) });
		expect(action('Искать сейчас')).toBeNull();
		expect(action('Найти другой сервер')).not.toBeNull();
		// Ход своей смены — над подключением: здесь о ней второй раз не говорится.
		await rerender({ switching: true });
		expect(container.textContent).not.toContain('Сервер не отвечает');
	});

	it('an automatic search can be turned off right there', async () => {
		const searching = { status: status('swapping'), check: down(), auto: auto({ phase: 'running' }) };
		const { onautooff, rerender } = show({ row: row(searching) });
		expect(document.querySelector('.badge')?.textContent?.trim()).toBe('Меняем сервер');
		const link = screen.getByRole<HTMLButtonElement>('button', { name: 'Не менять автоматически' });
		await fireEvent.click(link);
		expect(onautooff).toHaveBeenCalledTimes(1);
		await rerender({ stopping: true });
		expect(link.disabled).toBe(true);
		// Выключили, а поиск ещё останавливается: выключать больше нечего.
		await rerender({ stopping: false, row: row({ ...searching, auto: auto({ enabled: false, phase: 'running' }) }) });
		expect(document.body.textContent).toContain('Останавливаем поиск.');
		expect(document.body.textContent).not.toContain('Ищем');
		expect(screen.queryByRole('button', { name: 'Не менять автоматически' })).toBeNull();
	});

	it('a paused check is told in plain text, not as a failure', () => {
		const { container } = show({ row: row({ status: status('paused'), check: check({ state: 'paused' }) }) });
		expect(container.querySelector('.badge')?.className).toContain('state-off');
		expect(container.querySelector('.badge')?.textContent?.trim()).toBe('Ждёт интернета');
		const note = screen.getByText(/^Проверка на паузе/);
		expect(note.textContent).toBe(
			'Проверка на паузе: у роутера нет интернета или не работает подключение, через которое идёт WARP. Продолжится сама.',
		);
		expect(note.tagName).toBe('P');
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('old checks are not shown as the present ones', () => {
		show({ row: row({ check: check({ state: 'off', last: undefined, settings: { enabled: false } }) }) });
		expect(screen.queryByRole('slider')).toBeNull();
		cleanup();
		show({ row: row({ enabled: false, status: status('off') }) });
		expect(screen.queryByRole('slider')).toBeNull();
	});

	it('promises no swap while the check is off', () => {
		const off = check({ state: 'off', last: undefined, settings: { enabled: false } });
		show({ row: row({ check: off }) });
		expect(value('Автоматическая смена')).toBe('Не сменится: проверка выключена Изменить');
		cleanup();
		show({ row: row({ check: off, auto: auto({ enabled: false }) }) });
		expect(value('Автоматическая смена')).toBe('Выключена Изменить');
	});

	it('a slow server is a note under a working connection', async () => {
		const limited = { slow: true, settings: { maxLatencyMs: 150 }, last: { at: NOW, ok: true, latencyMs: 210 } };
		const { container, rerender } = show({ row: row({ check: check(limited) }) });
		expect(container.querySelector('.badge')?.textContent?.trim()).toBe('Работает');
		expect(container.querySelector('.ui-plate.info')?.textContent).toContain('Задержка 210 мс, больше предела 150 мс.');
		expect(screen.queryByRole('alert')).toBeNull();
		expect(value('Автоматическая смена')).toBe('Включена, и при задержке больше 150 мс Изменить');
		expect(switchButton().disabled).toBe(false);
		// Об этом уже сказано над подключением либо идёт ручная смена.
		for (const said of [{ explained: true, switching: false }, { explained: false, switching: true }]) {
			await rerender(said);
			expect(container.textContent).not.toContain('больше предела');
		}
	});

	it('opens the settings and the history of swaps', async () => {
		const { ontune, onhistory, rerender } = show();
		expect(value('Автоматическая смена')).toBe('Включена Изменить');
		// Смен не было — открывать нечего.
		expect(value('Смены сервера')).toBe('ещё не было');
		await fireEvent.click(screen.getByRole('button', { name: m.common_edit() }));
		expect(ontune).toHaveBeenCalledTimes(1);
		const lastAttempt = { at: NOW, result: 'empty' as const, errorCode: 'freevpn.no_working_attempt' };
		await rerender({ row: row({ auto: auto({ enabled: false, lastAttempt }) }) });
		expect(value('Автоматическая смена')).toBe('Выключена Изменить');
		await fireEvent.click(screen.getByRole('button', { name: 'История' }));
		expect(onhistory).toHaveBeenCalledTimes(1);
	});

	it('detail shows the plate for each status', async () => {
		const { rerender, container } = show();
		const plate = () => container.querySelector('.badge')?.textContent?.trim();
		expect(plate()).toBe('Работает');
		await rerender({ row: row({ status: status('connecting') }) });
		expect(plate()).toBe('Подключается');
		await rerender({ row: row({ status: status('off'), enabled: false }) });
		expect(plate()).toBe('Выключен');
		expect(screen.queryByRole('alert')).toBeNull();
		await rerender({ row: row({ status: status('error'), reason: 'WAN не поднят' }) });
		expect(plate()).toBe('Ошибка');
		// На виду — слова, ответ роутера — под закрытым раскрытием.
		const alert = screen.getByRole('alert');
		const details = alert.querySelector('details')!;
		expect(details.open).toBe(false);
		expect(details.textContent).toContain('WAN не поднят');
		details.remove();
		expect(alert.textContent?.trim()).toBe('Подключение не поднялось.');
	});

	it('an error without a reason has nothing to unfold', () => {
		show({ row: row({ status: status('error'), reason: '' }) });
		expect(screen.getByRole('alert').textContent).toContain('Подключение не поднялось.');
		expect(document.querySelector('details')).toBeNull();
	});

	it('says that a change has not been applied yet', async () => {
		const { rerender, container } = show();
		expect(container.textContent).not.toContain(m.m_freevpn_stale());
		await rerender({ row: row({ stale: true }) });
		expect(container.textContent).toContain(m.m_freevpn_stale());
	});

	it('toggle asks the core and stays disabled until the answer', async () => {
		const { ontoggle, rerender } = show();
		expect(toggle().checked).toBe(true);
		await fireEvent.click(toggle());
		expect(ontoggle.mock.calls).toEqual([[false]]);
		// Ответа ещё нет: положение прежнее, второе нажатие не проходит.
		expect(toggle().checked).toBe(true);
		await rerender({ toggling: true });
		await fireEvent.click(toggle());
		expect(ontoggle).toHaveBeenCalledTimes(1);
		await rerender({ toggling: false, row: row({ enabled: false, status: status('off') }) });
		expect(toggle().checked).toBe(false);
	});

	it('switch button calls back once and is disabled while a run is active', async () => {
		const { onswitch, rerender } = show();
		await fireEvent.click(switchButton());
		expect(onswitch).toHaveBeenCalledTimes(1);
		await rerender({ busy: true });
		expect(switchButton().disabled).toBe(true);
		await rerender({ busy: false, row: row({ enabled: false, status: status('off') }) });
		expect(switchButton().disabled).toBe(true);
	});

	it('server row shows city and country, and copies the address', async () => {
		show();
		expect(value('Сервер')).toBe('Хельсинки, Финляндия 162.159.192.1:2408');
		await fireEvent.click(screen.getByRole('button', { name: 'Копировать адрес сервера' }));
		expect(copyToClipboard.mock.calls).toEqual([['162.159.192.1:2408']]);
	});

	it('server row falls back to the address without place', () => {
		show({ row: row({ colo: '' }) });
		expect(value('Сервер')).toBe('162.159.192.1:2408');
	});

	it('last contact is absolute time, not relative', () => {
		const { container } = show();
		expect(value('Последняя связь')).toBe(contactText(1798124135));
		expect(container.textContent).not.toMatch(/назад|только что/);
		cleanup();
		show({ row: row({ handshake: null }) });
		expect(value('Последняя связь')).toBe('ещё не было');
	});

	it('shows received before sent', () => {
		show();
		expect(value('Получено / отправлено')).toBe('1,57 ГБ / 65,04 МБ');
	});

	it('plan follows the account of the connection', async () => {
		const free = row().account!;
		const { rerender, container } = show();
		expect(value('Тариф')).toBe('Бесплатный');
		await rerender({ row: row({ account: { ...free, warpPlus: true } }) });
		expect(value('Тариф')).toBe('WARP+');
		await rerender({ row: row({ account: { ...free, licenseUnverified: true } }) });
		expect(value('Тариф')).toContain('Не подтверждён');
		await rerender({ row: row({ account: null }) });
		expect(container.textContent).not.toContain('Тариф');
	});

	it('advanced settings are folded until asked for', async () => {
		const { container } = show();
		expect(container.textContent).not.toContain('дополнительно');
		await fireEvent.click(screen.getByRole('button', { name: 'Показать дополнительные настройки' }));
		expect(container.textContent).toContain('дополнительно');
	});
});
