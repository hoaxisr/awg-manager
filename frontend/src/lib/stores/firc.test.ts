import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import type { FircPkgState, FircStatus } from '$lib/types/firc';

const { status } = vi.hoisted(() => ({ status: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { fircGetStatus: status } }));

import { fircOwnsRouting, fircStatus, fircStatusError, refreshFircStatus, watchFircStatus } from './firc';
import { invalidateResource, LISTENER_COALESCE_MS } from './storeRegistry';

const st = (state: FircPkgState, selected: boolean): FircStatus => ({
	state,
	selected,
	running: false,
	minVersion: '1.0',
	webUi: { enabled: false },
	op: { busy: false, busyAction: '', progress: 0 },
});

beforeEach(() => {
	vi.useFakeTimers();
	vi.clearAllMocks();
	fircStatus.set(null);
	fircStatusError.set(null);
});
afterEach(() => vi.useRealTimers());

describe('fircOwnsRouting', () => {
	it('по selected при любом состоянии пакета', () => {
		for (const s of ['absent', 'legacy', 'ready', 'unsupported'] as const) {
			expect(fircOwnsRouting(st(s, true), 'sing-box')).toBe(true);
			expect(fircOwnsRouting(st(s, false), 'firc')).toBe(false);
		}
	});

	it('до статуса — по движку маршрутизации из настроек', () => {
		expect(fircOwnsRouting(null, 'firc')).toBe(true);
		expect(fircOwnsRouting(null, 'sing-box')).toBe(false);
		expect(fircOwnsRouting(null, undefined)).toBe(false);
	});
});

describe('watchFircStatus', () => {
	it('читает статус сразу и перечитывает по подсказке firc', async () => {
		status.mockResolvedValueOnce(st('legacy', false)).mockResolvedValueOnce(st('ready', true));
		const stop = watchFircStatus();
		await vi.waitFor(() => expect(get(fircStatus)?.state).toBe('legacy'));

		invalidateResource('firc', 'migration');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS + 10);
		await vi.waitFor(() => expect(get(fircStatus)?.state).toBe('ready'));
		expect(status).toHaveBeenCalledTimes(2);

		stop();
		invalidateResource('firc', 'migration');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS + 10);
		expect(status).toHaveBeenCalledTimes(2);
	});
});

describe('refreshFircStatus', () => {
	it('сбой запроса — текст ошибки в fircStatusError, успех её снимает', async () => {
		status.mockRejectedValueOnce(new Error('сеть')).mockResolvedValueOnce(st('ready', false));
		await expect(refreshFircStatus()).rejects.toThrow('сеть');
		expect(get(fircStatusError)).toBe('сеть');
		await refreshFircStatus();
		expect(get(fircStatusError)).toBeNull();
		expect(get(fircStatus)?.state).toBe('ready');
	});

	it('подсказка во время запроса — ещё один запрос после него, не больше', async () => {
		let release!: (v: FircStatus) => void;
		status
			.mockImplementationOnce(() => new Promise<FircStatus>((r) => (release = r)))
			.mockResolvedValueOnce(st('ready', true));
		const first = refreshFircStatus();
		void refreshFircStatus();
		void refreshFircStatus();
		release(st('legacy', false));
		await first;
		expect(status).toHaveBeenCalledTimes(2);
		expect(get(fircStatus)?.state).toBe('ready');
	});
});
