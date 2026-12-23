import { beforeEach, describe, expect, it, vi } from 'vitest';

const error = vi.hoisted(() => vi.fn());
vi.mock('$lib/stores/notifications', () => ({ notifications: { error } }));

import { ApiNetworkError, ApiRawResponseError } from '$lib/api/clientCore';
import { failure, failureText, notifyActionFailure, notifyDeleteFailure, notifyToggleFailure, reasonText } from './failure';

describe('failure', () => {
	it('русский текст сервера — причина как есть', () => {
		expect(failure(new Error('Туннель защищён от изменений'))).toEqual({ reason: 'Туннель защищён от изменений' });
	});

	it('внутренний текст латиницей — в подробности, причина словами', () => {
		expect(failure(new Error('wan down: ndmc exit 1'))).toEqual({ reason: 'роутер вернул ошибку', details: 'wan down: ndmc exit 1' });
	});

	it('ответ не от API: код словами, тело — в подробности', () => {
		expect(failure(new ApiRawResponseError(404, '{"title":"Route not resolved"}'))).toEqual({
			reason: 'Ошибка сервера (404)',
			details: '{"title":"Route not resolved"}',
		});
	});

	it('текст сервера, похожий на ответ с кодом, не режется', () => {
		const text = 'Порт занят (443): остановите nginx';
		expect(failure(new Error(text))).toEqual({ reason: text });
	});

	it('причина словами с ответом сервера в cause — ответ в подробностях', () => {
		const raw = new Error('модуль сканера не найден');
		expect(failure(new Error('модуль сканера не установлен', { cause: raw }))).toEqual({
			reason: 'модуль сканера не установлен',
			details: 'модуль сканера не найден',
		});
	});

	it('ответа не было', () => {
		expect(failure(new ApiNetworkError())).toEqual({ reason: 'панель не отвечает' });
		expect(failure(new TypeError('Failed to fetch'))).toEqual({ reason: 'панель не отвечает', details: 'Failed to fetch' });
	});

	it('пустая ошибка — без пустых подробностей', () => {
		expect(failure(new Error(''))).toEqual({ reason: 'роутер вернул ошибку', details: undefined });
		expect(failure(undefined)).toEqual({ reason: 'роутер вернул ошибку', details: undefined });
	});
});

describe('причина одной строкой', () => {
	it('технический текст — в скобках, человеческий — как есть', () => {
		expect(failureText('Не сохранено', new Error('ndmc exit 1'))).toBe('Не сохранено: роутер вернул ошибку (ndmc exit 1)');
		expect(failureText('Не сохранено', new Error('Порт занят'))).toBe('Не сохранено: Порт занят');
		expect(reasonText(new ApiNetworkError())).toBe('панель не отвечает');
	});
});

describe('уведомления об отказе', () => {
	beforeEach(() => error.mockClear());

	it('переключатель: имя, направление и причина, технический текст отдельно', () => {
		notifyToggleFailure('Дом', true, new Error('ndmc exit 1'));
		expect(error).toHaveBeenLastCalledWith('Не удалось включить «Дом»: роутер вернул ошибку', { details: 'ndmc exit 1' });
		notifyToggleFailure('Дом', false, new Error('Порт занят'));
		expect(error).toHaveBeenLastCalledWith('Не удалось выключить «Дом»: Порт занят', { details: undefined });
	});

	it('удаление и действие без имени', () => {
		notifyDeleteFailure('Дом', new TypeError('Failed to fetch'));
		expect(error).toHaveBeenLastCalledWith('Не удалось удалить «Дом»: панель не отвечает', { details: 'Failed to fetch' });
		notifyActionFailure('Не удалось сменить ключ', new Error('Занято'));
		expect(error).toHaveBeenLastCalledWith('Не удалось сменить ключ: Занято', { details: undefined });
	});
});
