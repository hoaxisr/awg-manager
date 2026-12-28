// «Последние проверки»: журнал одного туннеля, новые сверху, итог — словами.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { CheckEntry } from '$lib/api/tunnels';
import { stream } from '$lib/test-utils/coreStream';

const h = vi.hoisted(() => ({ log: vi.fn(), clear: vi.fn(), now: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/tunnels', () => ({ getCheckLog: h.log, clearCheckLog: h.clear, checkNow: h.now }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error } }));

import CheckLog from './CheckLog.svelte';
import { checkRow } from './checkRow';

const entry = (over: Partial<CheckEntry> = {}): CheckEntry => ({ n: 1, id: 't1', at: 1766900000, ok: true, latencyMs: 41, threshold: 3, ...over });
const show = (enabled = true) => render(CheckLog, { id: 't1', enabled });
const emit = (e: CheckEntry) => stream.get('pingcheck')!.forEach((fn) => fn({ entry: e, check: {} }));
const results = () => screen.queryAllByRole('row').slice(1).map((r) => r.children[1].textContent!.trim());
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });

beforeEach(() => vi.resetAllMocks());

describe('checkRow', () => {
	it.each<[string, Partial<CheckEntry>, string, string]>([
		['отвечает', {}, 'ok', 'отвечает'],
		['восстановлена', { transition: 'recovered' }, 'ok', 'связь восстановлена'],
		['нет ответа', { ok: false, latencyMs: undefined, cause: 'no_link', error: 'срок вышел' }, 'err', 'нет ответа'],
		['не WARP', { ok: false, cause: 'not_warp' }, 'err', 'WARP не работает'],
		['пауза без пути', { ok: false, transition: 'paused', error: 'срок вышел' }, 'off', 'пауза'],
		['пропущена', { ok: false, latencyMs: undefined, threshold: 0, error: 'пропущено' }, 'off', 'пропущена'],
	])('%s', (_, over, state, result) => {
		expect(checkRow(entry(over))).toMatchObject({ state, result });
	});

	it('подробности: задержка, город, причина; без пробы — почему', () => {
		expect(checkRow(entry({ colo: 'HEL', serverChanged: true })).details).toBe('41 мс · HEL · сменили сервер');
		expect(checkRow(entry({ ok: false, latencyMs: undefined, error: 'срок вышел' })).details).toBe('срок вышел');
		expect(checkRow(entry({ threshold: 0, error: 'пропущено' })).details).toBe('Туннель не работает');
	});
});

describe('CheckLog', () => {
	it('новые сверху, чужие и повторные записи не попадают', async () => {
		h.log.mockResolvedValue({ entries: [entry(), entry({ n: 2, ok: false })], next: 2 });
		show();
		await waitFor(() => expect(results()).toEqual(['нет ответа', 'отвечает']));
		emit(entry({ n: 3, id: 't2' }));
		emit(entry({ n: 2, ok: false }));
		emit(entry({ n: 4, transition: 'recovered' }));
		await waitFor(() => expect(results()).toEqual(['связь восстановлена', 'нет ответа', 'отвечает']));
	});

	it('длинный журнал — по частям', async () => {
		h.log.mockResolvedValue({ entries: Array.from({ length: 25 }, (_, n) => entry({ n })), next: 25 });
		show();
		await waitFor(() => expect(results()).toHaveLength(20));
		await fireEvent.click(button('Показать ещё'));
		expect(results()).toHaveLength(25);
	});

	it('«Проверить сейчас» — этого туннеля; проверка выключена — нельзя', async () => {
		h.log.mockResolvedValue({ entries: [], next: 0 });
		const { rerender } = show(false);
		await waitFor(() => expect(button('Проверить сейчас').disabled).toBe(true));
		await rerender({ id: 't1', enabled: true });
		await fireEvent.click(button('Проверить сейчас'));
		expect(h.now).toHaveBeenCalledWith('t1');
	});

	it('очистка — с вопросом и только этого туннеля', async () => {
		h.log.mockResolvedValue({ entries: [entry()], next: 1 });
		show();
		await waitFor(() => expect(results()).toHaveLength(1));
		await fireEvent.click(button('Очистить'));
		expect(h.clear).not.toHaveBeenCalled();
		h.log.mockResolvedValue({ entries: [], next: 1 });
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click([...dialog.querySelectorAll('button')].find((b) => b.textContent!.trim() === 'Очистить')!);
		await waitFor(() => expect(screen.getByText('Проверок ещё не было.')).toBeTruthy());
		expect(h.clear).toHaveBeenCalledWith('t1');
	});
});
