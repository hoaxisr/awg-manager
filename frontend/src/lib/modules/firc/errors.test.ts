// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { errorView, withoutUrls } from './errors';

const of = (code: string, details?: Record<string, unknown>) => errorView(new ApiError(code, 'said', 409, details));

describe('errorView', () => {
	// Мутация: убрать код из таблицы → его строка краснеет.
	it.each([
		['firc.not_ready', m.m_firc_error_not_ready()],
		['firc.owner_user', m.m_firc_error_owner_user()],
		['firc.busy', m.m_firc_error_busy()],
		['firc.daemon', m.m_firc_error_daemon()],
		['firc.upstream_unavailable', m.m_firc_error_upstream()],
		['firc.package_failed', m.m_firc_error_package()],
		['firc.launch_failed', m.m_firc_error_launch()],
		['firc.stop_failed', m.m_firc_error_stop()],
		['internal', m.m_firc_error_other()],
	])('%s', (code, text) => {
		expect(of(code)).toEqual({ text, details: 'said', tone: 'error' });
	});

	// Мутация: тон отказа → красный.
	it('the latest version is an answer, not a failure', () => {
		expect(of('firc.up_to_date')).toEqual({ text: m.m_firc_up_to_date(), details: 'said', tone: 'info' });
	});

	// Мутация: убрать любую из двух причин → красный.
	it.each([new TypeError('Failed to fetch'), new ApiError('bad_response', 'said', 504)])('no answer: %s', (e) => {
		expect(errorView(e)?.text).toBe(m.m_firc_error_lost());
	});

	// Мутация: не называть держателя → красный.
	it('names who holds routing', () => {
		expect(of('conflict', { holder: 'shoes' })?.text).toBe(m.m_firc_error_conflict({ name: 'shoes' }));
		expect(of('conflict', { holder: 'shoes', lock: 'X' })?.text).toBe(m.m_firc_error_conflict({ name: 'X' }));
	});

	it('is silent about the lost session', () => {
		expect(of('session_expired')).toBeNull();
	});

	// Мутация: показывать ответ fircd как есть.
	it('keeps addresses with their keys out of the details', () => {
		const e = new ApiError('firc.daemon', 'list "https://x.example/l?key=SECRET" is bad, tls://10.0.0.1 too', 400);
		expect(errorView(e)!.details).toBe('list "…" is bad, … too');
	});

	// Мутации: отдать скобку фразы вместе с адресом; обрезать адрес на его первой скобке.
	it('keeps the bracket of the phrase and hides brackets of the address', () => {
		expect(withoutUrls('403 Forbidden (https://x.example/l?key=SECRET)')).toBe('403 Forbidden (…)');
		expect(withoutUrls('(see (http://h/s)), then')).toBe('(see (…)), then');
		expect(withoutUrls('(http://h/a_(SECRET)) gone')).toBe('(…) gone');
		expect(withoutUrls('http://h/a(b)SECRET and http://h/)SECRET')).toBe('… and …');
	});
});
