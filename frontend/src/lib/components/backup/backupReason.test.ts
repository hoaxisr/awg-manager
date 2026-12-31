import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { expectWorded } from '$lib/test-utils/reasonTexts.test-helper';
import { rustReasonCodes } from '$lib/test-utils/rustSource';
import { backupReason } from './backupReason';

afterEach(() => locale.set('ru'));

const codes = rustReasonCodes('awgm-core/src/backup/reason.rs', 'ReasonCode');
/** Коды по плану: часть из них в ядро ещё не добавлена. */
const planned = (
	'not_installed not_ready newer_schema:have,need out_of_scope lock_busy not_regular_file:path file_too_large:path ' +
	'unlisted_path:path stop_failed write_failed interrupted tunnels_failed engine_not_enabled stopping'
)
	.split(' ')
	.map((x) => ({ code: x.split(':')[0], params: x.split(':')[1]?.split(',') ?? [] }));

describe('backupReason', () => {
	it.each([...codes, ...planned])('$code is worded in both languages', (c) => {
		expectWorded(backupReason, c);
	});

	it('the words of the core stay beside the phrase, except where they repeat it', () => {
		expect(backupReason({ code: 'out_of_scope', message: 'слова хука' }).raw).toBe('слова хука');
		expect(backupReason({ code: 'not_installed', message: 'компонент не установлен' }).raw).toBeUndefined();
		expect(backupReason({ code: 'frobnicated', message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});
});
