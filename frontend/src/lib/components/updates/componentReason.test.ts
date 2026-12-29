import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { rustSource } from '$lib/test-utils/rustSource';
import { reasonView } from './componentReason';

afterEach(() => locale.set('ru'));

/** Коды и их параметры — из самого `ReasonCode` ядра: вариант с `details.x` в описании. */
const body = /pub enum ReasonCode \{\n([^]*?)\n\}/.exec(rustSource('awgm-core/src/module/reason.rs'))![1];
const codes = Array.from(body.matchAll(/((?: +\/\/\/.*\n)*) +(\w+),/g), ([, doc, variant]) => ({
	code: variant.replace(/(?!^)[A-Z]/g, '_$&').toLowerCase(),
	params: Array.from(doc.matchAll(/details\.(\w+)/g), (p) => p[1]),
}));

describe('reasonView', () => {
	it('reads every variant of the core', () => {
		expect(codes).toHaveLength(body.split('\n').filter((l) => !l.includes('///')).length);
		expect(codes).toContainEqual({ code: 'module_missing', params: ['module'] });
	});

	it.each(codes)('$code is worded in both languages', ({ code, params }) => {
		const details = Object.fromEntries(params.map((p) => [p, `<${p}>`]));
		const [ru, en] = (['ru', 'en'] as const).map((lang) => {
			locale.set(lang);
			return reasonView({ code, message: 'слова ядра', details });
		});
		expect(ru.text).toMatch(/^[А-ЯЁ]/);
		expect(en.text).toMatch(/^[A-Z][^А-Яа-яЁё]+$/);
		for (const { text, raw } of [ru, en]) {
			expect(raw).toBe('слова ядра');
			expect(text).not.toMatch(/undefined|[{}]/);
			for (const p of params) expect(text).toContain(`<${p}>`);
		}
	});

	it('an unknown code is told in the words of the core, once', () => {
		locale.set('en');
		for (const code of ['frobnicated', 'constructor']) expect(reasonView({ code, message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});

	it('the words of the core are not repeated when they say the same', () => {
		expect(reasonView({ code: 'exited', message: 'код 1', details: { code: 1 } })).toEqual({ text: 'Код 1' });
	});
});
