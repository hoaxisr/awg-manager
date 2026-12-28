import '$lib/test-utils/dom';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Diagnostics as Data } from '$lib/api/diagnostics';

const api = vi.hoisted(() => ({ getReport: vi.fn(), getDiagnostics: vi.fn(), runDiagnostics: vi.fn() }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/diagnostics', () => api);
const file = vi.hoisted(() => vi.fn());
vi.mock('$lib/utils/download', () => ({ downloadText: file }));
const told = vi.hoisted(() => ({ error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: told }));

import { diagnostics } from '$lib/stores/diagnostics.svelte';
import { fakeStream } from '$lib/stores/fakeStream';
import Diagnostics from './Diagnostics.svelte';

const router = { tunnel: null, checks: [{ id: 'wan', state: 'ok', code: 'answers', args: { wan: 'Провайдер', ms: 12 } }] };
const data = (over: Partial<Data>): Data => ({ state: 'idle', startedAt: null, finishedAt: null, groups: [], ...over });

beforeEach(() => {
	vi.resetAllMocks();
	diagnostics.data = null;
	diagnostics.error = null;
});
afterEach(cleanup);

describe('Diagnostics', () => {
	// Мутации: сведения браузера не отправлены; ссылка на отчёт до конца сбора; группа без итогов не видна.
	it('запуск, ход, итог и отчёт', async () => {
		api.getDiagnostics.mockResolvedValue(data({}));
		render(Diagnostics);
		await fireEvent.click(await screen.findByRole('button', { name: 'Проверить' }));
		expect(Object.keys(api.runDiagnostics.mock.calls[0][0])).toEqual(['client']);
		expect(Object.keys(api.runDiagnostics.mock.calls[0][0].client).sort()).toEqual(['language', 'theme', 'userAgent', 'viewport']);

		const tunnel = { id: 't-aaaaaa', name: 'Германия' };
		fakeStream.emit('diagnostics', data({ state: 'running', startedAt: 1, groups: [router, { tunnel, checks: null }] as Data['groups'] }));
		await screen.findByText('Туннель Германия');
		screen.getByText('Проверяется…');
		screen.getByText(/^Есть, подключение Провайдер, ответ за/);
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Проверить' }).disabled).toBe(true);
		expect(screen.queryByRole('button', { name: 'Скачать отчёт' })).toBeNull();

		fakeStream.emit('diagnostics', data({ state: 'done', startedAt: 1, finishedAt: 1766900000, groups: [router] as Data['groups'] }));
		await screen.findByRole('button', { name: 'Проверить ещё раз' });
		api.getReport.mockRejectedValueOnce(new Error('x'));
		await fireEvent.click(screen.getByRole('button', { name: 'Скачать отчёт' }));
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
		expect(file).not.toHaveBeenCalled();
		api.getReport.mockResolvedValue({ format: 1 });
		await fireEvent.click(screen.getByRole('button', { name: 'Скачать отчёт' }));
		await waitFor(() => expect(file).toHaveBeenCalledWith(expect.stringMatching(/^awg-manager-report-2025-12-2\d\.json$/), '{\n  "format": 1\n}'));
	});

	it('отказ запуска назван', async () => {
		api.getDiagnostics.mockResolvedValue(data({}));
		api.runDiagnostics.mockRejectedValue(new Error('x'));
		render(Diagnostics);
		await fireEvent.click(await screen.findByRole('button', { name: 'Проверить' }));
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
	});
});
