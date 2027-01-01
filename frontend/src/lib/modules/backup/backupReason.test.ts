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

	// `not_found` — код ядра не из перечислений: слова ему проверяются здесь.
	it('not_found is worded', () => {
		expectWorded(backupReason, { code: 'not_found', params: [] });
	});

	// Мутация: оставить рядом слова модуля → красный.
	it.each(['deletes_changed', 'not_found', 'connection_lost'])('%s stands alone', (code) => {
		expect(backupReason({ code, message: 'слова модуля' }).raw).toBeUndefined();
	});

	it('the words of the core stay beside the phrase, except where they repeat it', () => {
		expect(backupReason({ code: 'out_of_scope', message: 'слова хука' }).raw).toBe('слова хука');
		expect(backupReason({ code: 'not_installed', message: 'компонент не установлен' }).raw).toBeUndefined();
		expect(backupReason({ code: 'frobnicated', message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});
});
