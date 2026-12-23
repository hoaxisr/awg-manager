// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { FreevpnApiError } from './api';
import { apiErrorMessage, licenseWarningMessage, warpErrorCause } from './errors';

describe('freevpn errors (items #19 and #20)', () => {
	it('shows the actual network failure reason from awgm-fetch stderr (item #19)', () => {
		const err = new FreevpnApiError(
			'freevpn.upstream_error',
			'dns lookup failed: no route to host',
			502,
		);
		const text = apiErrorMessage(err);
		expect(text).toContain('dns lookup failed: no route to host');
		expect(text.toLowerCase()).not.toContain('awgm-fetch');
		expect(text.toLowerCase()).not.toContain('code 10');
	});

	it('distinguishes 409 error codes instead of collapsing all 409 into busy (item #20)', () => {
		const cases: Array<[string, string, string]> = [
			['freevpn.no_account', 'no account', m.warpscout_err_no_account()],
			['freevpn.key_in_use', 'key in use', m.m_freevpn_err_key_in_use()],
			['freevpn.address_in_use', 'addr in use', m.m_freevpn_err_address_in_use()],
			['freevpn.token_required', 'no token', m.m_freevpn_err_token_required()],
			['freevpn.license_device_limit', 'limit', m.m_freevpn_err_license_device_limit()],
			['freevpn.conflict', 'Операция уже выполняется над туннелем', 'Операция уже выполняется над туннелем'],
		];
		const seen = new Set<string>();
		for (const [code, msg, expected] of cases) {
			const text = apiErrorMessage(new FreevpnApiError(code, msg, 409));
			expect(text).toBe(expected);
			seen.add(text);
		}
		expect(seen.size).toBe(cases.length);
	});

	it('falls back to specific conflict message rather than generic busy on unknown 409', () => {
		const text = apiErrorMessage(new FreevpnApiError('unknown', '', 409));
		expect(text).toBe(m.m_freevpn_err_conflict());
	});

	it('does not expose internal names in error strings', () => {
		const codes = [
			'freevpn.invalid_input',
			'freevpn.incompatible_protocol',
			'freevpn.invalid_license',
			'freevpn.not_owned',
			'freevpn.no_account',
			'freevpn.key_in_use',
			'freevpn.address_in_use',
			'freevpn.token_required',
			'freevpn.license_device_limit',
			'freevpn.conflict',
			'freevpn.rate_limited',
			'freevpn.upstream_error',
			'freevpn.tunnels_unavailable',
			'freevpn.storage_error',
		];
		for (const code of codes) {
			const text = apiErrorMessage(new FreevpnApiError(code, '', 500)).toLowerCase();
			expect(text).not.toContain('awgm-fetch');
			expect(text).not.toContain('find-junk');
			expect(text).not.toContain('colos');
			expect(text).not.toContain('код colo');
		}
	});

	it('warpErrorCause attaches server details as cause when distinct from label', () => {
		const err = new FreevpnApiError('freevpn.key_in_use', 'Занят туннелем WARP Main', 409);
		const causeErr = warpErrorCause(err);
		expect(causeErr.message.toLowerCase()).toContain(m.m_freevpn_err_key_in_use().toLowerCase());
		expect((causeErr.cause as Error).message).toBe('Занят туннелем WARP Main');
	});

	it('maps all license warnings to localized strings', () => {
		expect(licenseWarningMessage('device_limit')).toBe(m.warpscout_license_warn_device_limit());
		expect(licenseWarningMessage('invalid_key')).toBe(m.warpscout_license_warn_invalid_key());
		expect(licenseWarningMessage('not_applied')).toBe(m.warpscout_license_warn_not_applied());
		expect(licenseWarningMessage('unverified')).toBe(m.warpscout_license_warn_unverified());
		expect(licenseWarningMessage('free_tier')).toBe(m.warpscout_license_warn_free_tier());
		expect(licenseWarningMessage('no_key')).toBe(m.warpscout_license_warn_no_key());
	});
});
