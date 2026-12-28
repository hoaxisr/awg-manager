// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { errorView } from './errors';

const of = (code: string, details?: Record<string, unknown>) => errorView(new ApiError(code, 'said', 409, details));

describe('errorView', () => {
	// Мутация: убрать код из таблицы → его строка краснеет.
	it.each([
		['firc.not_ready', m.m_firc_error_not_ready()],
		['firc.owner_user', m.m_firc_error_owner_user()],
		['firc.busy', m.m_firc_error_busy()],
		['firc.daemon', m.m_firc_error_daemon()],
		['firc.upstream_unavailable', m.m_firc_error_upstream()],
		['internal', m.m_firc_error_other()],
	])('%s', (code, text) => {
		expect(of(code)).toEqual({ text, details: 'said' });
	});

	// Мутация: не называть держателя → красный.
	it('names who holds routing', () => {
		expect(of('conflict', { holder: 'shoes' })?.text).toBe(m.m_firc_error_conflict({ name: 'shoes' }));
		expect(of('conflict', { holder: 'shoes', lock: 'X' })?.text).toBe(m.m_firc_error_conflict({ name: 'X' }));
	});

	it('is silent about the lost session', () => {
		expect(of('session_expired')).toBeNull();
	});
});
