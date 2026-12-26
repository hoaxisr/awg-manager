import { beforeEach, describe, expect, it, vi } from 'vitest';

const error = vi.hoisted(() => vi.fn());
vi.mock('$lib/stores/notifications', () => ({ notifications: { error } }));

import { ApiError } from '$lib/api/core';
import { failure, failureText, notifyActionFailure, notifyDeleteFailure, notifyToggleFailure, reasonText } from './failure';

describe('failure', () => {
	it('русский текст сервера — причина как есть', () => {
		expect(failure(new Error('Туннель защищён от изменений'))).toEqual({ reason: 'Туннель защищён от изменений' });
	});

	it('внутренний текст латиницей — в подробности, причина словами', () => {
		expect(failure(new Error('wan down: ndmc exit 1'))).toEqual({ reason: 'роутер вернул ошибку', details: 'wan down: ndmc exit 1' });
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
		expect(reasonText(new TypeError('Failed to fetch'))).toBe('панель не отвечает (Failed to fetch)');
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

	// Мутации: без проверки 401; без AbortError; молчать о любом отказе ядра → красный.
	it('конец входа и оборванный панелью запрос — не уведомление', () => {
		notifyActionFailure('Не вышло', new ApiError('session_expired', 'вход кончился', 401));
		notifyActionFailure('Не вышло', new DOMException('aborted', 'AbortError'));
		expect(error).not.toHaveBeenCalled();
		notifyActionFailure('Не вышло', new ApiError('forbidden', 'нельзя', 403));
		expect(error).toHaveBeenCalledOnce();
	});

	it('удаление и действие без имени', () => {
		notifyDeleteFailure('Дом', new TypeError('Failed to fetch'));
		expect(error).toHaveBeenLastCalledWith('Не удалось удалить «Дом»: панель не отвечает', { details: 'Failed to fetch' });
		notifyActionFailure('Не удалось сменить ключ', new Error('Занято'));
		expect(error).toHaveBeenLastCalledWith('Не удалось сменить ключ: Занято', { details: undefined });
	});
});
