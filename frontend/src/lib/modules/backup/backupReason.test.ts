import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { expectWorded } from '$lib/test-utils/reasonTexts.test-helper';
import { rustReasonCodes } from '$lib/test-utils/rustSource';
import { backupReason } from './backupReason';

afterEach(() => locale.set('ru'));

// Коды ставят двое: ядро и сам компонент.
const codes = [
	...new Map(
		['awgm-core/src/backup/reason.rs', 'awgm-mod-backup/src/view.rs'].flatMap((f) => rustReasonCodes(f, 'ReasonCode')).map((c) => [c.code, c]),
	).values(),
];

describe('backupReason', () => {
	it.each(codes)('$code is worded in both languages', (c) => {
		expectWorded(backupReason, c);
	});

	// Коды модуля названы и здесь: без них тест зависел бы от того, какой `view.rs` лежит рядом.
	// Мутации: убрать слова кода; оставить рядом слова ядра → красный.
	it.each(['deletes_changed', 'not_found'])('%s is worded and stands alone', (code) => {
		for (const { raw } of expectWorded(backupReason, { code, params: [] })) expect(raw).toBeUndefined();
	});

	it('the words of the core stay beside the phrase, except where they repeat it', () => {
		expect(backupReason({ code: 'out_of_scope', message: 'слова хука' }).raw).toBe('слова хука');
		expect(backupReason({ code: 'not_installed', message: 'компонент не установлен' }).raw).toBeUndefined();
		expect(backupReason({ code: 'frobnicated', message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});
});
