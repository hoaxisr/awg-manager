import { describe, expect, it, vi } from 'vitest';
import { FreevpnApiError } from './api';
import {
	apiErrorText,
	formErrorText,
	historyReasonText,
	licenseWarningText,
	scannerFormErrorText,
} from './errors';

vi.mock('$lib/i18n', () => {
	const target: Record<string, () => string> = {};
	const m = new Proxy(target, { get: (_target, prop) => () => String(prop) });
	const uiText = (t: string | (() => string) | null | undefined): string =>
		typeof t === 'function' ? t() : (t ?? '');
	return { m, uiText };
});

function text(t: string | (() => string) | null | undefined): string {
	return typeof t === 'function' ? t() : (t ?? '');
}

describe('freevpn error mapping', () => {
	it('maps domain codes to fixed i18n text and never echoes server messages', () => {
		const cases: Array<[string, string]> = [
			['freevpn.invalid_input', 'm_freevpn_err_invalid_input'],
			['freevpn.incompatible_protocol', 'm_freevpn_err_invalid_input'],
			['freevpn.invalid_license', 'm_freevpn_err_invalid_license'],
			['freevpn.not_owned', 'm_freevpn_err_not_owned'],
			['freevpn.no_account', 'm_freevpn_err_no_account'],
			['freevpn.key_in_use', 'm_freevpn_err_key_in_use'],
			['freevpn.address_in_use', 'm_freevpn_err_address_in_use'],
			['freevpn.token_required', 'm_freevpn_err_token_required'],
			['freevpn.license_device_limit', 'm_freevpn_err_license_device_limit'],
			['freevpn.scanner_busy', 'm_freevpn_err_busy'],
			['freevpn.run_id_mismatch', 'm_freevpn_err_run_id_mismatch'],
			['freevpn.no_working_attempt', 'm_freevpn_err_no_working_attempt'],
			['freevpn.proton_no_session', 'm_freevpn_err_proton_no_session'],
			['freevpn.conflict', 'm_freevpn_err_busy'],
			['freevpn.rate_limited', 'm_freevpn_err_rate_limited'],
			['freevpn.upstream_error', 'm_freevpn_err_upstream'],
			['freevpn.tunnels_unavailable', 'm_freevpn_err_unavailable'],
			['freevpn.scanner_unavailable', 'm_freevpn_err_scanner_unavailable'],
			['freevpn.ping_unavailable', 'm_freevpn_err_ping_unavailable'],
			['freevpn.storage_error', 'm_freevpn_err_server'],
		];
		for (const [code, key] of cases) {
			const err = new FreevpnApiError(code, 'raw-secret-detail', 400);
			const mapped = apiErrorText(err);
			expect(text(mapped)).toBe(key);
			expect(text(mapped)).not.toContain('raw-secret-detail');
		}
	});

	it('falls back by HTTP status and never exposes raw network errors', () => {
		const statuses: Array<[number, string]> = [
			[400, 'm_freevpn_err_invalid_input'],
			[403, 'm_freevpn_err_forbidden'],
			[404, 'm_freevpn_err_unavailable'],
			[409, 'm_freevpn_err_busy'],
			[422, 'm_freevpn_err_rejected'],
			[429, 'm_freevpn_err_rate_limited'],
			[500, 'm_freevpn_err_server'],
			[502, 'm_freevpn_err_upstream'],
			[503, 'm_freevpn_err_unavailable'],
			[504, 'm_freevpn_err_timeout'],
			[418, 'm_freevpn_err_unknown'],
		];
		for (const [status, key] of statuses) {
			const mapped = apiErrorText(new FreevpnApiError('some_unknown_code', 'raw-secret', status));
			expect(text(mapped)).toBe(key);
		}
		expect(text(apiErrorText(new Error('Failed to fetch http://secret')))).toBe(
			'm_freevpn_err_network',
		);
		expect(text(apiErrorText('boom'))).toBe('m_freevpn_err_network');
	});

	it('maps form, license warning and history reason codes', () => {
		expect(text(formErrorText('endpoint_required'))).toBe(
			'm_freevpn_validation_endpoint_required',
		);
		expect(text(formErrorText('profile_filters_invalid'))).toBe(
			'm_freevpn_validation_profile_filters_invalid',
		);
		expect(text(formErrorText('proton_route_pair_required'))).toBe(
			'm_freevpn_validation_proton_route_pair_required',
		);
		expect(text(formErrorText('proton_ifname_invalid'))).toBe(
			'm_freevpn_validation_ifname_invalid',
		);
		expect(text(formErrorText('proton_dns_invalid'))).toBe(
			'm_freevpn_validation_proton_dns_invalid',
		);
		expect(text(licenseWarningText('device_limit'))).toBe('m_freevpn_license_warn_device_limit');
		expect(text(licenseWarningText('no_key'))).toBe('m_freevpn_license_warn_no_key');
		expect(text(historyReasonText('manual_swap'))).toBe('m_freevpn_history_reason_manual');
		expect(text(historyReasonText('autopilot_swap'))).toBe('m_freevpn_history_reason_autopilot');
		expect(text(historyReasonText('pending_recovered'))).toBe(
			'm_freevpn_history_reason_recovery',
		);
		expect(text(historyReasonText('unknown secret reason'))).toBe(
			'm_freevpn_history_reason_other',
		);
		expect(text(scannerFormErrorText('scan_filters_invalid'))).toBe(
			'm_freevpn_validation_scan_filters_invalid',
		);
		expect(text(scannerFormErrorText('scan_endpoint_invalid'))).toBe(
			'm_freevpn_validation_scan_endpoint_invalid',
		);
		expect(text(scannerFormErrorText('ifname_invalid'))).toBe(
			'm_freevpn_validation_ifname_invalid',
		);
		expect(text(scannerFormErrorText('junk_domains_invalid'))).toBe(
			'm_freevpn_validation_junk_domains_invalid',
		);
		expect(text(scannerFormErrorText('junk_threshold_invalid'))).toBe(
			'm_freevpn_validation_junk_threshold_invalid',
		);
	});
});
