import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { expectWorded } from '$lib/test-utils/reasonTexts.test-helper';
import { rustReasonCodes } from '$lib/test-utils/rustSource';
import { reasonView } from './componentReason';

afterEach(() => locale.set('ru'));

const codes = rustReasonCodes('awgm-core/src/module/reason.rs', 'ReasonCode');

describe('reasonView', () => {
	it('reads every variant of the core', () => {
		expect(codes).toContainEqual({ code: 'module_missing', params: ['module'] });
	});

	it.each(codes)('$code is worded in both languages', (c) => {
		for (const { text, raw } of expectWorded(reasonView, c)) {
			expect(text).toMatch(/^[A-ZА-ЯЁ]/);
			expect(raw).toBe('слова ядра');
		}
	});

	it('an unknown code is told in the words of the core, once', () => {
		locale.set('en');
		for (const code of ['frobnicated', 'constructor']) expect(reasonView({ code, message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});

	it('the words of the core are not repeated when they say the same', () => {
		expect(reasonView({ code: 'prior_gone', message: 'прошлый запуск компонента закрылся, компонент можно запустить' })).toEqual({
			text: 'Прошлый запуск компонента закрылся, компонент можно запустить',
		});
	});
});
