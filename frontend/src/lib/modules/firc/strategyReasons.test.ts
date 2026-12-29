// Причины отказа по коду `fircd`: чужой английский текст на экран не выходит.
import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { errorView } from './errors';
import { reasonOf, refusedWay } from './strategyReasons';

describe('причина по коду', () => {
	// Мутации: число приписано словом к причине; имя потеряно; незнакомый код назван.
	it('names the file, counts the extra and drops a bare number', () => {
		expect(reasonOf('file', 'x.bin')).toBe(`${m.m_firc_why_file()}: x.bin`);
		expect(reasonOf('room', '3')).toBe(`${m.m_firc_why_room()}: ${m.m_firc_over_by({ count: '3' })}`);
		expect(reasonOf('size', '3')).toBe(m.m_firc_why_size());
		expect(reasonOf('same', 'golden:3')).toBe(`${m.m_firc_why_same()}: ${m.m_firc_way_golden({ n: '3' })}`);
		expect(reasonOf('incoming', '')).toBe(m.m_firc_why_incoming());
		expect(reasonOf('brand_new', 'a')).toBeNull();
		expect(reasonOf('constructor')).toBeNull();
		expect(reasonOf(undefined)).toBeNull();
	});

	it('keeps the daemon words only when the code says nothing', () => {
		expect(refusedWay({ code: 'incoming', error: 'changes incoming packets' }).raw).toBeNull();
		expect(refusedWay({ code: 'brand_new', error: 'odd' })).toEqual({ text: m.m_firc_found_unknown(), raw: 'odd' });
	});

	// Мутации: статус или текст не сверяются; отказ остаётся общим.
	it('says that the bypass is not running by the exact answer', () => {
		const say = (message: string, status: number) => errorView(new ApiError('firc.daemon', message, status))?.text;
		expect(say('tunnels are not running', 503)).toBe(m.m_firc_error_tunnels_off());
		expect(say('tunnels are not running', 500)).toBe(m.m_firc_error_daemon());
		expect(say('out of memory', 503)).toBe(m.m_firc_error_daemon());
	});

	// Мутации: имя не названо; названо дважды.
	it('names the refused way of a batch', () => {
		const taken = errorView(new ApiError('firc.daemon', 'taken: mine', 409, { code: 'taken', arg: 'mine', name: 'mine' }));
		expect(taken?.text).toBe(m.m_firc_way_refused({ name: 'mine', reason: m.m_firc_why_taken() }));
		const odd = errorView(new ApiError('firc.daemon', 'odd', 400, { name: 'b' }));
		expect(odd?.text).toBe(m.m_firc_way_refused({ name: 'b', reason: m.m_firc_error_daemon() }));
	});

	// Мутации: код из ответа не читается; английский текст стал заголовком; подробности потеряны.
	it('says a daemon refusal in words and keeps the original under details', () => {
		const known = errorView(new ApiError('firc.daemon', 'a strategy already exists: mine', 409, { code: 'taken', arg: 'mine' }));
		expect(known).toEqual({ text: `${m.m_firc_why_taken()}: mine`, details: 'a strategy already exists: mine', tone: 'error' });
		const unknown = errorView(new ApiError('firc.daemon', 'out of memory', 500));
		expect(unknown).toEqual({ text: m.m_firc_error_daemon(), details: 'out of memory', tone: 'error' });
	});
});
