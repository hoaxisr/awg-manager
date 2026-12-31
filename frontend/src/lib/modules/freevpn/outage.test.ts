import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import type { AutoswapRow, TunnelCheck } from './api';
import { outage, serverAge } from './outage';
import { NOW, auto, check, down, row, status } from './rows.test-helper';

const noLink = (c: TunnelCheck, a: AutoswapRow | null = auto()) => outage(row({ status: status('no_link'), check: c, auto: a }), 'ru');
const swapping = (c: TunnelCheck) => outage(row({ status: status('swapping'), check: c, auto: auto({ phase: 'running' }) }), 'ru');
const failed = (cause: 'skipped_place' | 'not_warp') =>
	down({ last: { at: NOW, ok: false, latencyMs: 41, colo: 'DME', cause } });

describe('outage', () => {
	it('a server that has answered is not told silent while its status is re-read', () => {
		for (const c of [check(), down({ fails: 0, last: check().last })]) expect(noLink(c)).toBeNull();
		for (const code of ['moved', 'not_warp'] as const) expect(outage(row({ status: status(code), check: down() }), 'ru')).not.toBeNull();
	});

	it('is silent while the server passes checks', () => {
		expect(outage(row(), 'ru')).toBeNull();
		expect(outage(row({ status: status('checking'), check: check({ state: 'waiting', last: undefined }) }), 'ru')).toBeNull();
	});

	it('down shows no link with its cause', () => {
		expect(noLink(down())?.title).toBe('Сервер не отвечает 14 минут.');
		expect(noLink(failed('skipped_place'))?.title).toBe('Сервер переехал в другой город (Москва).');
		expect(noLink(failed('skipped_place'))?.text).toContain('Связь есть, но этот город вы пропускаете.');
		expect(noLink(failed('not_warp'))?.title).toBe('Сервер отвечает, но WARP на нём не работает.');
	});

	it('says that the router has given up and does not promise a search', () => {
		const lastAttempt = { at: NOW, cause: 'no_link' as const, result: 'failed' as const, errorCode: 'freevpn.not_connected' };
		const text = noLink(down(), auto({ exhausted: true, lastAttempt }))?.text;
		expect(text).toContain('Больше он их не меняет: выберите сервер сами.');
		expect(text).toContain('провайдер сейчас не пропускает WARP');
		expect(text).not.toContain('Последний поиск не удался');
	});

	it('counts the time from the first failure to the last check', () => {
		const after = (sec: number) => noLink(down({ failingSince: NOW - sec }))?.title;
		expect(after(59)).toBe('Сервер не отвечает меньше минуты.');
		expect(after(60)).toBe('Сервер не отвечает 1 минуту.');
		expect(after(2 * 3600 + 59)).toBe('Сервер не отвечает 2 часа.');
		expect(after(25 * 3600)).toBe('Сервер не отвечает 1 день.');
	});

	it('an empty search is told together with the next one', () => {
		const empty = auto({ nextIn: 10, lastAttempt: { at: NOW, cause: 'no_link', result: 'empty', errorCode: 'freevpn.no_working_attempt' } });
		expect(noLink(down(), empty)).toEqual({
			title: 'Сервер не отвечает 14 минут, другой не нашёлся.',
			text: 'Похоже, провайдер сейчас не пропускает WARP. Нынешний сервер проверяем каждые 30 секунд, новый поиск — примерно через 15 минут.',
		});
		// Числа — из данных: другой срок и порог дают другое время.
		const slower = down({ settings: { intervalSec: 60, failThreshold: 2 } });
		expect(noLink(slower, empty)?.text).toContain('проверяем каждую минуту, новый поиск — примерно через 20 минут.');
	});

	it('a failed search names its reason', () => {
		const a = auto({ nextIn: 1, lastAttempt: { at: NOW, result: 'failed', errorCode: 'freevpn.scanner_unavailable' } });
		expect(noLink(down(), a)?.text).toContain(`Последний поиск не удался. ${m.m_freevpn_err_scanner_unavailable()}`);
	});

	it('no free account while the connection works is not a failed search', () => {
		const lastAttempt = { at: NOW, result: 'failed' as const, errorCode: 'freevpn.key_in_use' };
		const waits = 'Новый поиск прервал бы связь. Ждём, пока освободится аккаунт WARP, или смените сервер вручную.';
		const recheck = 'Нынешний сервер проверяем каждые 30 секунд.';
		expect(noLink(failed('not_warp'), auto({ lastAttempt }))?.text).toBe(`${waits} ${recheck}`);
		expect(noLink(failed('skipped_place'), auto({ lastAttempt }))?.text).toBe(`Связь есть, но этот город вы пропускаете. ${waits} ${recheck}`);
		// Автосмену выключили: ждать нечего.
		expect(noLink(failed('not_warp'), auto({ enabled: false, lastAttempt }))?.text).toBe(`Автоматическая смена сервера выключена. ${recheck}`);
		// Поиск назначен (ключ занят другим туннелем): «ждём» неверно.
		expect(noLink(failed('not_warp'), auto({ lastAttempt, nextIn: 2 }))?.text).toContain(`Последний поиск не удался. ${m.m_freevpn_err_key_in_use()}`);
		// Связи нет: прерывать нечего.
		expect(noLink(down(), auto({ lastAttempt }))?.text).toContain(`Последний поиск не удался. ${m.m_freevpn_err_key_in_use()}`);
	});

	it('a search before this outage is not told about it', () => {
		const failingSince = NOW - 60;
		const tell = (at: number, result: 'empty' | 'failed', over: Partial<AutoswapRow> = {}) => {
			const o = noLink(down({ failingSince }), auto({ lastAttempt: { at, cause: 'no_link', result, errorCode: 'freevpn.scanner_unavailable' }, ...over }));
			return `${o?.title} ${o?.text}`;
		};
		for (const over of [{}, { enabled: false }, { phase: 'queued' as const }]) {
			expect(tell(failingSince - 1, 'empty', over)).not.toMatch(/не нашёлся|провайдер/);
			expect(tell(failingSince - 1, 'failed', over)).not.toContain('Последний поиск');
		}
		expect(tell(failingSince, 'empty')).toContain('другой не нашёлся. Похоже, провайдер');
		expect(tell(failingSince, 'failed')).toContain('Последний поиск не удался.');
		// Искали в этом обрыве, а автосмену выключили потом: это правда.
		expect(tell(NOW, 'empty', { enabled: false })).toContain('другой не нашёлся');
	});

	it('a search is of this outage while the next one is due', () => {
		// Найденные серверы не подключились, прежний вернули: серия неудач началась позже попытки.
		const moved = { ...failed('skipped_place'), failingSince: NOW };
		const lastAttempt = { at: NOW - 1, cause: 'skipped_place' as const, result: 'empty' as const, errorCode: '' };
		expect(noLink(moved, auto({ nextIn: 1, lastAttempt }))?.title).toBe('Сервер переехал в другой город (Москва), другой не нашёлся.');
		expect(noLink(moved, auto({ lastAttempt }))?.title).toBe('Сервер переехал в другой город (Москва).');
	});

	it('a refused saved account does not ask to check the input', () => {
		const a = auto({ nextIn: 1, lastAttempt: { at: NOW, result: 'failed', errorCode: 'freevpn.invalid_input' } });
		expect(noLink(down(), a)?.text).toContain(`Последний поиск не удался. ${m.m_freevpn_fail_saved_data()}`);
	});

	it('promises no search that will not happen', () => {
		const off = noLink(down(), auto({ enabled: false }))?.text;
		expect(off).toBe('Автоматическая смена сервера выключена. Нынешний сервер проверяем каждые 30 секунд.');
		expect(noLink(down(), auto({ phase: 'queued' }))?.text).toBe('Сейчас ищем сервер другому подключению, потом — этому.');
		expect(noLink(down(), null)?.text).toBe('Нынешний сервер проверяем каждые 30 секунд.');
	});

	it('a running search says why it started', () => {
		expect(swapping(down({ fails: 3 }))?.title).toBe('Сервер не ответил 3 раза подряд. Ищем другой.');
		expect(swapping(failed('skipped_place'))?.title).toBe('Сервер переехал в другой город (Москва). Ищем другой.');
		expect(swapping({ ...failed('skipped_place'), fails: 1 })?.title).toBe('Сервер переехал в другой город (Москва). Ищем другой.');
		// Сервер ответил один раз посреди поиска.
		const answered = down({ fails: 0, failingSince: undefined, last: check().last });
		expect(swapping(answered)?.title).toBe('Ищем другой сервер.');
		// И снова пропал: счёт пошёл заново.
		expect(swapping(down({ fails: 1 }))?.title).toBe('Ищем другой сервер.');
		expect(swapping(down({ fails: 2 }))?.title).toBe('Ищем другой сервер.');
		// Новый сервер уже стоит: прежняя неудача — не о нём.
		expect(swapping(check({ state: 'waiting', last: undefined }))?.title).toBe('Нашли другой сервер, проверяем его.');
	});
});

describe('a search being stopped', () => {
	it('is not called a search', () => {
		for (const c of [down(), check({ state: 'waiting', last: undefined })]) {
			expect(outage(row({ status: status('swapping'), check: c, auto: auto({ enabled: false, phase: 'running' }) }), 'ru')).toEqual({ title: 'Останавливаем поиск.', text: '' });
		}
	});
});

describe('texts of a row', () => {
	it('server age is shown only while the server works', () => {
		const since = auto({ since: NOW - 2 * 3600 });
		expect(serverAge(row({ auto: since }))).toBe('работает 2 часа');
		expect(serverAge(row())).toBe('');
		expect(serverAge(row({ auto: since, check: check({ state: 'failing', fails: 1 }) }))).toBe('');
		expect(serverAge(row({ auto: since, status: status('no_link'), check: down() }))).toBe('');
		// Часы роутера перевели назад.
		expect(serverAge(row({ auto: auto({ since: NOW + 60 }) }))).toBe('');
	});
});
