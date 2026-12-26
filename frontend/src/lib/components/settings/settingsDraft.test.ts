import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { dateFormat, formatLocale, locale } from '$lib/i18n';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';

const api = vi.hoisted(() => ({ getSettings: vi.fn(), putAuth: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => api);

import { SettingsDraft, ttlOptions } from './settingsDraft.svelte';

const auth = (sessionTtlHours: number) => ({ sessionTtlHours, apiKey: false });
const loaded = async (hours = 24) => {
	api.getSettings.mockResolvedValue({ auth: auth(hours) });
	const s = new SettingsDraft();
	await s.server.reload();
	return s;
};

beforeEach(() => {
	vi.resetAllMocks();
	api.putAuth.mockImplementation(async (v: { sessionTtlHours: number }) => auth(v.sessionTtlHours));
});
afterEach(() => {
	locale.set('ru');
	dateFormat.set('auto');
	localStorage.clear();
});

describe('черновик настроек', () => {
	it('срок не из списка — отдельной строкой', () => {
		expect(ttlOptions(48).map((o) => o.value)).toEqual(['24', '168', '720', '48']);
		expect(ttlOptions(48).at(-1)!.label).toBe('48 ч');
		expect(ttlOptions(168)).toHaveLength(3);
	});

	it('запрос — только об изменённом сроке', async () => {
		const s = await loaded();
		s.set('locale', 'en');
		expect(locale.current).toBe('ru');
		await s.save();
		expect(api.putAuth).not.toHaveBeenCalled();
		expect(locale.current).toBe('en');
		s.set('sessionTtlHours', 168);
		await s.save();
		expect(api.putAuth).toHaveBeenCalledExactlyOnceWith({ sessionTtlHours: 168 });
		expect(s.dirty).toBe(false);
	});

	it('формат даты применяется сохранением, а не выбором', async () => {
		const s = await loaded();
		const before = formatLocale();
		s.set('dateFormat', 'en-US');
		expect([dateFormat.current, formatLocale(), localStorage.getItem('awg-manager-date-format')]).toEqual(['auto', before, null]);
		s.reset();
		expect(s.draft.dateFormat).toBe('auto');
		s.set('dateFormat', 'en-US');
		await s.save();
		expect([dateFormat.current, formatLocale(), localStorage.getItem('awg-manager-date-format')]).toEqual(['en-US', 'en-US', 'en-US']);
	});

	it('отказ записи: черновик цел, язык и формат прежние', async () => {
		const s = await loaded();
		api.putAuth.mockRejectedValue(new Error('нет места'));
		s.set('sessionTtlHours', 168);
		s.set('locale', 'en');
		s.set('dateFormat', 'en-US');
		await s.save();
		expect([locale.current, dateFormat.current]).toEqual(['ru', 'auto']);
		expect(s.draft).toEqual({ locale: 'en', dateFormat: 'en-US', sessionTtlHours: 168 });
		expect((s.writing.error as Error).message).toBe('нет места');
		expect(s.dirty).toBe(true);
		s.reset();
		expect([s.dirty, s.writing.error, s.draft.sessionTtlHours]).toEqual([false, null, 24]);
	});

	it('перечитывание: тронутое остаётся, нетронутое идёт за сервером', async () => {
		const s = await loaded();
		s.set('locale', 'en');
		api.getSettings.mockResolvedValue({ auth: auth(720) });
		await s.server.reload();
		expect(s.draft).toMatchObject({ locale: 'en', sessionTtlHours: 720 });
		s.set('sessionTtlHours', 168);
		api.getSettings.mockResolvedValue({ auth: auth(48) });
		await s.server.reload();
		expect(s.draft.sessionTtlHours).toBe(168);
	});

	it('вернул выбор на прежний — изменений нет', async () => {
		const s = await loaded();
		s.set('sessionTtlHours', 168);
		s.set('sessionTtlHours', 24);
		expect(s.dirty).toBe(false);
		api.getSettings.mockResolvedValue({ auth: auth(720) });
		await s.server.reload();
		expect(s.draft.sessionTtlHours).toBe(720);
	});

	it('чтение, отправленное до записи, прежний срок не возвращает', async () => {
		const s = await loaded();
		let answer!: (v: unknown) => void;
		api.getSettings.mockReturnValueOnce(new Promise((r) => (answer = r)));
		const late = s.server.reload();
		s.set('sessionTtlHours', 168);
		await s.save();
		answer({ auth: auth(24) });
		await late;
		expect(s.auth!.sessionTtlHours).toBe(168);
	});

	it('перечитывает по ключу settings и по возврату на вкладку, после остановки — нет', async () => {
		vi.useFakeTimers();
		try {
			api.getSettings.mockResolvedValue({ auth: auth(24) });
			const stop = new SettingsDraft().start();
			const hint = async () => {
				invalidateResource('settings');
				await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
			};
			await hint();
			document.dispatchEvent(new Event('visibilitychange'));
			expect(api.getSettings).toHaveBeenCalledTimes(3);
			stop();
			await hint();
			document.dispatchEvent(new Event('visibilitychange'));
			expect(api.getSettings).toHaveBeenCalledTimes(3);
		} finally {
			vi.useRealTimers();
		}
	});
});
