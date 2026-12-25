import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import type { AutoswapRow, TunnelCheck } from './api';
import { every, latencyText, outage, serverAge } from './outage';
import { NOW, auto, check, down, row } from './rows.test-helper';

const noLink = (c: TunnelCheck, a: AutoswapRow | null = auto()) => outage(row({ status: 'noLink', check: c, auto: a }), 'ru');
const swapping = (c: TunnelCheck) => outage(row({ status: 'swapping', check: c, auto: auto({ phase: 'running' }) }), 'ru');
const failed = (cause: 'skipped_place' | 'not_warp') =>
	down({ last: { at: NOW, ok: false, latencyMs: 41, colo: 'DME', cause } });

describe('outage', () => {
	it('is silent while the server passes checks', () => {
		expect(outage(row(), 'ru')).toBeNull();
		expect(outage(row({ status: 'checking', check: check({ state: 'waiting', last: undefined }) }), 'ru')).toBeNull();
	});

	it('down shows no link with its cause', () => {
		expect(noLink(down())?.title).toBe('Сервер не отвечает 14 минут.');
		expect(noLink(failed('skipped_place'))?.title).toBe('Сервер переехал в другой город (Москва).');
		expect(noLink(failed('skipped_place'))?.text).toContain('Связь есть, но этот город вы пропускаете.');
		expect(noLink(failed('not_warp'))?.title).toBe('Сервер пускает трафик мимо WARP.');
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
			text: 'Похоже, провайдер сейчас не пропускает WARP. Прежний сервер проверяем каждые 30 секунд, новый поиск — примерно через 15 минут.',
		});
		// Числа — из данных: другой срок и порог дают другое время.
		const slower = down({ settings: { intervalSec: 60, failThreshold: 2 } });
		expect(noLink(slower, empty)?.text).toContain('проверяем каждую минуту, новый поиск — примерно через 20 минут.');
	});

	it('a failed search names its reason', () => {
		const a = auto({ nextIn: 1, lastAttempt: { at: NOW, result: 'failed', errorCode: 'freevpn.scanner_unavailable' } });
		expect(noLink(down(), a)?.text).toContain(`Последний поиск не удался. ${m.m_freevpn_err_scanner_unavailable()}`);
	});

	it('promises no search that will not happen', () => {
		const off = noLink(down(), auto({ enabled: false }))?.text;
		expect(off).toBe('Автоматическая смена сервера выключена. Прежний сервер проверяем каждые 30 секунд.');
		expect(noLink(down(), auto({ phase: 'queued' }))?.text).toBe('Сейчас ищем сервер другому подключению, потом — этому.');
		expect(noLink(down(), null)?.text).toBe('Прежний сервер проверяем каждые 30 секунд.');
	});

	it('a running search says why it started', () => {
		expect(swapping(down({ fails: 3 }))?.title).toBe('Сервер не ответил 3 раза подряд. Ищем другой.');
		expect(swapping(failed('skipped_place'))?.title).toBe('Сервер переехал в другой город (Москва). Ищем другой.');
		// Новый сервер уже стоит: прежняя неудача — не о нём.
		expect(swapping(check({ state: 'waiting', last: undefined }))?.title).toBe('Нашли другой сервер, проверяем его.');
	});
});

describe('texts of a row', () => {
	it('server age is shown only while the server works', () => {
		const since = auto({ since: NOW - 2 * 3600 });
		expect(serverAge(row({ auto: since }))).toBe('работает 2 часа');
		expect(serverAge(row())).toBe('');
		expect(serverAge(row({ auto: since, check: check({ state: 'failing', fails: 1 }) }))).toBe('');
		expect(serverAge(row({ auto: since, status: 'noLink', check: down() }))).toBe('');
		// Часы роутера перевели назад.
		expect(serverAge(row({ auto: auto({ since: NOW + 60 }) }))).toBe('');
	});

	it('latency is of the last check, not of a paused one', () => {
		expect(latencyText(check())).toBe('41 мс');
		expect(latencyText(down())).toBe('нет ответа');
		expect(latencyText(check({ state: 'paused' }))).toBe('');
		expect(latencyText(check({ state: 'waiting', last: undefined }))).toBe('');
		expect(latencyText(null)).toBe('');
	});

	it('the interval is said in minutes when it is whole', () => {
		expect([30, 60, 90, 120, 300].map(every)).toEqual(['каждые 30 секунд', 'каждую минуту', 'каждые 90 секунд', 'каждые 2 минуты', 'каждые 5 минут']);
	});
});
