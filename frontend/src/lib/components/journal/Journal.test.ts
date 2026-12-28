import '$lib/test-utils/dom';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LogEntry } from '$lib/api/logs';

const api = vi.hoisted(() => ({ getLogs: vi.fn(), clearLogs: vi.fn() }));
const file = vi.hoisted(() => vi.fn());
vi.mock('$app/environment', () => ({ version: '3.0.0', browser: true }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/logs', () => api);
vi.mock('$lib/utils/download', () => ({ downloadText: file }));
const store = vi.hoisted(() => (data: unknown) => ({ subscribe: (fn: (v: unknown) => void) => (fn({ data }), () => {}) }));
vi.mock('$lib/stores/tunnels', () => ({ tunnels: store([{ id: 't-aaaaaa', name: 'Германия' }]) }));
vi.mock('$lib/stores/modules', () => ({ modules: store([]) }));
const told = vi.hoisted(() => ({ error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: told }));

import { fakeStream } from '$lib/stores/fakeStream';
import { logs } from '$lib/stores/logs.svelte';
import Journal from './Journal.svelte';

const now = Math.floor(Date.now() / 1000);
const entry = (id: number, over: Partial<LogEntry> = {}): LogEntry => ({ id, rev: id, at: now, lastAt: now, count: 1, level: 'I', source: 'core', area: 'main', text: `запись ${id}`, ...over });
const send = (...entries: LogEntry[]) => fakeStream.emit('log', { rev: entries.at(-1)!.rev, cleared: false, entries });

const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => fireEvent.click(button(name));
const texts = () => [...document.querySelectorAll('tbody .text')].map((c) => c.textContent!.replace(/\s+/g, ' ').trim());

async function shown(entries: LogEntry[]) {
	api.getLogs.mockResolvedValue({ rev: entries[0]?.rev ?? 0, entries });
	render(Journal);
	await screen.findByRole('searchbox');
}

beforeEach(() => {
	vi.resetAllMocks();
	logs.data = null;
	logs.error = null;
});
afterEach(cleanup);

describe('Journal', () => {
	it('новое сверху, повтор — счётом, поиск сужает', async () => {
		await shown([entry(1, { area: 'tunnel', level: 'W', text: 'туннель t-aaaaaa: связи нет' })]);
		send(entry(2), entry(1, { area: 'tunnel', level: 'W', text: 'туннель t-aaaaaa: связи нет', count: 3, rev: 3 }));
		await waitFor(() => expect(texts()).toHaveLength(2));
		expect(texts()[0]).toBe('запись 2');
		expect(texts()[1]).toMatch(/^Германия: связи нет · повторилось 2 раза, последний — \d\d:\d\d:\d\d$/);
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'герм' } });
		expect(texts()).toHaveLength(1);
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'нет такого' } });
		screen.getByText('Ничего не найдено');
	});

	// Мутации: пауза останавливает и поток; «Продолжить» показывает старое.
	it('на паузе таблица стоит, а новое считается', async () => {
		await shown([entry(1)]);
		await press('Приостановить');
		send(entry(2), entry(3));
		await screen.findByText('Новых записей: 2');
		expect(texts()).toEqual(['запись 1']);
		await press('Продолжить');
		expect(texts()).toEqual(['запись 3', 'запись 2', 'запись 1']);
		expect(screen.queryByText(/Новых записей/)).toBeNull();
	});

	it('длинный журнал рисуется частями, в файл идёт весь', async () => {
		await shown(Array.from({ length: 250 }, (_, i) => entry(250 - i)));
		expect(texts()).toHaveLength(200);
		await press('Показать ещё');
		expect(texts()).toHaveLength(250);
		expect(screen.queryByRole('button', { name: 'Показать ещё' })).toBeNull();
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'запись 7' } });
		await press('Скачать');
		const [name, text] = file.mock.calls[0];
		expect(name).toMatch(/^awg-manager-log-\d{4}-\d\d-\d\d\.txt$/);
		expect(text.split('\n')).toHaveLength(252);
		expect(text).toMatch(/^AWG Manager 3\.0\.0\n.* I core\/main: запись 1\n/);
	});

	// Мутации: без вопроса; таблица пустеет до события ядра и при отказе.
	it('очистка — после вопроса; отказ журнал не трогает', async () => {
		await shown([entry(1)]);
		await press('Очистить');
		expect(api.clearLogs).not.toHaveBeenCalled();
		api.clearLogs.mockRejectedValueOnce(new Error('x'));
		const confirm = () => fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Очистить' }));
		await confirm();
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
		expect(texts()).toEqual(['запись 1']);
		await press('Приостановить');
		await press('Очистить');
		api.clearLogs.mockResolvedValueOnce(undefined);
		await confirm();
		fakeStream.emit('log', { rev: 2, cleared: true, entries: [] });
		await screen.findByText('Записей пока нет');
		expect(button('Очистить').disabled).toBe(true);
	});

	it('не загрузился — отказ и повтор', async () => {
		api.getLogs.mockRejectedValue(new Error('x'));
		render(Journal);
		await screen.findByText(/^Журнал не загрузился/);
		api.getLogs.mockResolvedValue({ rev: 1, entries: [entry(1)] });
		await press('Повторить');
		await waitFor(() => expect(texts()).toEqual(['запись 1']));
	});
});
