import { expect } from 'vitest';
import { locale } from '$lib/i18n';
import type { ReasonView } from '$lib/utils/reasonView';
import type { OpError } from '$lib/api/coreModules';

/** У кода есть фраза на обоих языках, с параметрами и без русского в английской. Возвращает обе. */
export function expectWorded(
	view: (reason: OpError) => ReasonView,
	{ code, params }: { code: string; params: string[] },
) {
	const details = Object.fromEntries(params.map((p) => [p, `<${p}>`]));
	const [ru, en] = (['ru', 'en'] as const).map((lang) => {
		locale.set(lang);
		return view({ code, message: 'слова ядра', details });
	});
	expect(ru.text).toMatch(/[а-яё]/);
	expect(en.text).not.toMatch(/[А-Яа-яЁё]/);
	for (const { text } of [ru, en]) {
		expect(text).not.toMatch(/undefined|[{}]/);
		for (const p of params) expect(text).toContain(`<${p}>`);
	}
	return [ru, en];
}
