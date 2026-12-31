import { describe, expect, it } from 'vitest';
import type { CoreUpdate } from '$lib/api/coreUpdate';
import { releaseUrl, updateRow } from './coreView';

const fmt = { size: (n: number) => `${n} Б`, ago: (s: number) => `at ${s}` };
const base: CoreUpdate = { current: '3.0.0', channel: 'stable', via: null, checking: false, checkedAt: 100 };
const latest = { version: '3.0.1', size: 10 };
const row = (patch: Partial<CoreUpdate>) => updateRow({ ...base, ...patch }, fmt);

describe('updateRow', () => {
	it('есть обновление: плашка, версия с размером, ссылка', () => {
		expect(row({ latest })).toEqual({
			state: 'available',
			badge: { tone: 'warn', text: 'Есть обновление' },
			text: '3.0.1 · 10 Б',
			link: 'https://github.com/hoaxisr/awg-manager/releases/tag/v3.0.1',
		});
	});

	it('обновлений нет: когда проверяли', () => {
		expect(row({})).toMatchObject({ state: 'none', badge: { tone: 'ok' }, text: 'проверено at 100' });
	});

	it('проверяется — поверх прежнего итога', () => {
		expect(row({ checking: true, latest })).toEqual({ state: 'checking', text: 'Проверяется…' });
	});

	it('проверка не удалась: причина словами', () => {
		const checkError = { code: 'download_failed' as const, message: 'repo.hoaxisr.ru: таймаут' };
		expect(row({ checkError })).toMatchObject({ state: 'failed', badge: { tone: 'err' }, text: checkError.message });
	});

	it('пакета в канале нет', () => {
		expect(row({ absent: true })).toEqual({ state: 'absent', text: 'В этом канале версия 3 ещё не выпущена' });
	});

	it('проверки ещё не было', () => {
		expect(row({ checkedAt: undefined })).toEqual({ state: 'unknown', text: '—' });
	});
});

describe('releaseUrl', () => {
	it('тег: ~ → -; у сборки с + выпуска нет', () => {
		expect(releaseUrl('3.0.0~beta3')).toBe('https://github.com/hoaxisr/awg-manager/releases/tag/v3.0.0-beta3');
		expect(releaseUrl('3.0.1+r5')).toBeNull();
	});
});
