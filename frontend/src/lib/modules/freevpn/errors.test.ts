// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { locale, m } from '$lib/i18n';
import { rustSource } from '$lib/test-utils/rustSource';
import { apiErrorMessage, errorReason, errorText, warningText } from './errors';

// Коды отказов — в `error.rs`, коды `protonErrorCode` и `protonMoveErrorCode` из `/state` — константы `PROTON_ERR_*`.
const moduleCodes = [
	...rustSource('awgm-mod-freevpn/src/error.rs').matchAll(/=> "(freevpn\.[a-z_]+)"/g),
	...rustSource('awgm-mod-freevpn/src').matchAll(/const PROTON_ERR_\w+: &str = "(freevpn\.[a-z_]+)"/g),
].map(([, code]) => code);

afterEach(() => locale.set('ru'));

describe('freevpn errors', () => {


	it('every module code has its own text without the code or the server message', () => {
		expect(moduleCodes.length).toBeGreaterThan(15);
		for (const lang of ['ru', 'en'] as const) {
			locale.set(lang);
			const texts = moduleCodes.map((code) => apiErrorMessage(new ApiError(code, `addressV4 ${code}`, 409)));
			expect(new Set(texts).size).toBe(moduleCodes.length);
			for (const [i, text] of texts.entries()) {
				expect(text, moduleCodes[i]).not.toBe(m.m_freevpn_err_unknown());
				expect(text, moduleCodes[i]).not.toMatch(/addressV4|freevpn\.|[a-z]_[a-z]/);
			}
		}
	});

	it('refusals of the switch are named by the router code', () => {
		const texts = ['ndms_rejected', 'ndms_timeout', 'router_unavailable'].map((code) => apiErrorMessage(new ApiError(code, `x ${code}`, 502)));
		expect(texts).toEqual([m.m_freevpn_err_ndms_rejected(), m.m_freevpn_err_ndms_timeout(), m.m_freevpn_err_router_unavailable()]);
	});

	it('unknown codes, lost connection and a broken answer', () => {
		expect(errorText('freevpn.later')).toBe(m.m_freevpn_err_unknown());
		expect(apiErrorMessage(new ApiError('internal', 'stack', 500))).toBe(m.m_freevpn_err_unknown());
		expect(apiErrorMessage(new TypeError('fetch failed'))).toBe(m.m_freevpn_err_network());
		expect(apiErrorMessage(new ApiError('bad_response', m.api_server_error({ status: 502 }), 502))).toBe(
			m.api_server_error({ status: 502 }),
		);
	});

	it('a reason after a colon starts with a small letter unless it is a name', () => {
		expect(errorReason(new ApiError('freevpn.tunnels_unavailable', 'm', 502))).toMatch(/^роутер не ответил/);
		expect(errorReason(new ApiError('freevpn.upstream_error', 'm', 502))).toMatch(/^Cloudflare не ответил/);
		expect(errorReason(new ApiError('freevpn.proton_upstream_error', 'm', 502))).toMatch(/^Proton не ответил/);
		locale.set('en');
		expect(errorReason(new ApiError('freevpn.tunnels_unavailable', 'm', 502))).toMatch(/^the router did not/);
	});

	it('every license warning has its own text', () => {
		const codes = ['device_limit', 'invalid_key', 'not_applied', 'unverified', 'free_tier', 'no_key'] as const;
		expect(new Set(codes.map(warningText)).size).toBe(codes.length);
	});
});
