import { describe, it, expect } from 'vitest';
import { m, uiText } from '$lib/i18n';
import { singboxErrorText } from './singboxError';

describe('singboxErrorText', () => {
	it('NO_SPACE → отложенная строка каталога, а не текст бэкенда', () => {
		const err = Object.assign(new Error('текст бэкенда'), { status: 409, body: { code: 'NO_SPACE' } });
		const t = singboxErrorText(err);
		expect(typeof t).toBe('function');
		expect(uiText(t)).toBe(m.singbox_error_no_space());
	});

	it('INSTALL_IN_PROGRESS → сообщение о занятости', () => {
		expect(uiText(singboxErrorText({ body: { code: 'INSTALL_IN_PROGRESS' } }))).toBe(m.singbox_sync_busy());
	});

	it('другой код — сообщение как есть', () => {
		const err = Object.assign(new Error('текст бэкенда'), { status: 409, body: { code: 'UNKNOWN' } });
		expect(singboxErrorText(err)).toBe('текст бэкенда');
	});
});

it('shows how to resume an interrupted binary download', () => {
	const err = Object.assign(new Error('timeout'), {
		body: { code: 'DOWNLOAD_PARTIAL', data: { retained: 'partial' } },
	});
	expect(uiText(singboxErrorText(err))).toContain(m.settings_download_partial());
});

it('keeps disk error and confirmed retention separate', () => {
	const err = { body: { code: 'NO_SPACE', data: { retained: 'partial', retryable: false } } };
	expect(uiText(singboxErrorText(err))).toBe(m.singbox_error_no_space() + ' ' + m.settings_download_saved());
	const legacy = Object.assign(new Error('partial download saved: timeout'), {
		body: { code: 'DOWNLOAD_PARTIAL' },
	});
	expect(uiText(singboxErrorText(legacy))).toBe('timeout ' + m.settings_download_interrupted());
});
