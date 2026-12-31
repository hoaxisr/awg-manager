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

	it.each([
		['DETOUR_TARGET_INVALID', m.singbox_detour_target_invalid],
		['DETOUR_CYCLE', m.singbox_detour_cycle],
		['DETOUR_WITH_BIND', m.singbox_detour_with_bind],
	] as const)('%s → строка каталога', (code, text) => {
		const err = Object.assign(new Error('raw backend text'), { status: 400, body: { code } });
		expect(uiText(singboxErrorText(err))).toBe(text());
	});

	it('DETOUR_TARGET_MISSING называет, кто и через что подключается', () => {
		const err = Object.assign(new Error('raw backend text'), {
			status: 422,
			body: { code: 'DETOUR_TARGET_MISSING', data: { name: 'Provider', target: 'awg-nl' } },
		});
		const text = uiText(singboxErrorText(err));
		expect(text).toBe(m.singbox_detour_target_missing({ name: 'Provider', target: 'awg-nl' }));
		expect(text).toContain('Provider');
		expect(text).toContain('awg-nl');
	});

	it('другой код — сообщение как есть', () => {
		const err = Object.assign(new Error('текст бэкенда'), { status: 409, body: { code: 'INSTALL_IN_PROGRESS' } });
		expect(singboxErrorText(err)).toBe('текст бэкенда');
	});
});
