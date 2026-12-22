import { describe, expect, it } from 'vitest';
import { failure } from './failure';

describe('failure', () => {
	it('русский текст сервера — причина как есть', () => {
		expect(failure(new Error('Туннель защищён от изменений'))).toEqual({ reason: 'Туннель защищён от изменений' });
	});

	it('внутренний текст латиницей — в подробности, причина словами', () => {
		expect(failure(new Error('wan down: ndmc exit 1'))).toEqual({ reason: 'роутер вернул ошибку', details: 'wan down: ndmc exit 1' });
	});

	it('ответа не было', () => {
		expect(failure(new TypeError('Failed to fetch'))).toEqual({ reason: 'панель не отвечает', details: 'Failed to fetch' });
	});

	it('пустая ошибка — без пустых подробностей', () => {
		expect(failure(new Error(''))).toEqual({ reason: 'роутер вернул ошибку', details: undefined });
		expect(failure(undefined)).toEqual({ reason: 'роутер вернул ошибку', details: undefined });
	});
});
