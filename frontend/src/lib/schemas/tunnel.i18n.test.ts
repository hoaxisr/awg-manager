import { describe, it, expect, afterEach } from 'vitest';
import { locale } from '$lib/i18n';
import { tunnelNameError } from '$lib/utils/tunnelName';
import { editTunnelSchema } from '$lib/schemas/tunnel';
import { awgParamHints } from '$lib/utils/awgParamHints';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('tunnel i18n', () => {


	it('tunnelNameError: сообщение с параметром на двух языках', () => {
		const long = 'ж'.repeat(128) + 'a';
		expect(tunnelNameError(long)).toBe('имя туннеля длиннее 256 байт (ограничение роутера)');
		locale.set('en');
		expect(tunnelNameError(long)).toBe('tunnel name is longer than 256 bytes (router limit)');
	});

	it('подсказки AWG берут текст при вызове', () => {
		expect(awgParamHints().jc).toContain('перед подключением');
		locale.set('en');
		expect(awgParamHints().jc).toContain('before connecting');
	});


	it('editTunnelSchema: сообщение валидации формируется в момент проверки', () => {
		const messageFor = () => {
			const res = editTunnelSchema.safeParse({ name: '', endpoint: 'h:1', mtu: 1280 });
			return res.success ? '' : res.error.issues.find((i) => i.path[0] === 'name')?.message;
		};
		expect(messageFor()).toBe('Название обязательно');
		locale.set('en');
		expect(messageFor()).toBe('Name is required');
	});
});
