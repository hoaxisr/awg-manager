import { m, type UiText } from '$lib/i18n';
import { FreevpnApiError, type LicenseWarning } from './api';
import type { ScannerFormErrorCode } from './scannerForms';
import type { WarpFormErrorCode } from './warpForms';

// Коды модуля и исполнителей сводятся к фиксированным текстам i18n: произвольный
// текст ответа сервера (в нём могут быть детали запроса) в интерфейс не попадает.
// Функция-текст вычисляет m.* при показе, поэтому язык интерфейса меняется сразу.

function codeText(code: string | null | undefined): UiText | null {
	if (code === null || code === undefined) return null;
	switch (code.trim().toLowerCase()) {
		case 'invalid_body':
		case 'invalid_input':
		case 'invalid_json':
		case 'too_large':
		case 'freevpn.invalid_input':
		case 'freevpn.incompatible_protocol':
			return () => m.m_freevpn_err_invalid_input();
		case 'rate_limited':
		case 'freevpn.rate_limited':
			return () => m.m_freevpn_err_rate_limited();
		case 'unavailable':
		case 'module_unavailable':
		case 'not_found':
		case 'freevpn.tunnels_unavailable':
			return () => m.m_freevpn_err_unavailable();
		case 'freevpn.scanner_unavailable':
			return () => m.m_freevpn_err_scanner_unavailable();
		case 'conflict':
		case 'busy':
		case 'freevpn.conflict':
		case 'freevpn.scanner_busy':
			return () => m.m_freevpn_err_busy();
		case 'freevpn.run_id_mismatch':
			return () => m.m_freevpn_err_run_id_mismatch();
		case 'freevpn.no_working_attempt':
			return () => m.m_freevpn_err_no_working_attempt();
		case 'timeout':
		case 'deadline':
		case 'deadline_exceeded':
			return () => m.m_freevpn_err_timeout();
		case 'rejected':
		case 'failed':
		case 'error':
			return () => m.m_freevpn_err_rejected();
		case 'invalid_response':
			return () => m.m_freevpn_invalid_response();
		case 'forbidden':
			return () => m.m_freevpn_err_forbidden();
		case 'internal':
		case 'freevpn.storage_error':
			return () => m.m_freevpn_err_server();
		case 'freevpn.invalid_license':
			return () => m.m_freevpn_err_invalid_license();
		case 'freevpn.no_account':
			return () => m.m_freevpn_err_no_account();
		case 'freevpn.key_in_use':
			return () => m.m_freevpn_err_key_in_use();
		case 'freevpn.address_in_use':
			return () => m.m_freevpn_err_address_in_use();
		case 'freevpn.token_required':
			return () => m.m_freevpn_err_token_required();
		case 'freevpn.license_device_limit':
			return () => m.m_freevpn_err_license_device_limit();
		case 'freevpn.not_owned':
			return () => m.m_freevpn_err_not_owned();
		case 'freevpn.proton_no_session':
			return () => m.m_freevpn_err_proton_no_session();
		case 'freevpn.upstream_error':
			return () => m.m_freevpn_err_upstream();
		case 'freevpn.ping_unavailable':
			return () => m.m_freevpn_err_ping_unavailable();
		default:
			return null;
	}
}

export function apiErrorText(e: unknown): UiText {
	if (e instanceof FreevpnApiError) {
		const known = codeText(e.code);
		if (known !== null) return known;
		switch (e.status) {
			case 400:
				return () => m.m_freevpn_err_invalid_input();
			case 403:
				return () => m.m_freevpn_err_forbidden();
			case 404:
			case 503:
				return () => m.m_freevpn_err_unavailable();
			case 409:
				return () => m.m_freevpn_err_busy();
			case 422:
				return () => m.m_freevpn_err_rejected();
			case 429:
				return () => m.m_freevpn_err_rate_limited();
			case 500:
				return () => m.m_freevpn_err_server();
			case 502:
				return () => m.m_freevpn_err_upstream();
			case 504:
				return () => m.m_freevpn_err_timeout();
			default:
				return () => m.m_freevpn_err_unknown();
		}
	}
	return () => m.m_freevpn_err_network();
}

export function licenseWarningText(warning: LicenseWarning): UiText {
	switch (warning) {
		case 'device_limit':
			return () => m.m_freevpn_license_warn_device_limit();
		case 'invalid_key':
			return () => m.m_freevpn_license_warn_invalid_key();
		case 'not_applied':
			return () => m.m_freevpn_license_warn_not_applied();
		case 'unverified':
			return () => m.m_freevpn_license_warn_unverified();
		case 'free_tier':
			return () => m.m_freevpn_license_warn_free_tier();
		case 'no_key':
			return () => m.m_freevpn_license_warn_no_key();
	}
}

export function historyReasonText(reason: string): UiText {
	switch (reason.trim().toLowerCase()) {
		case '':
		case 'manual_swap':
			return () => m.m_freevpn_history_reason_manual();
		case 'autopilot_swap':
			return () => m.m_freevpn_history_reason_autopilot();
		case 'pending_recovered':
		case 'recovered':
			return () => m.m_freevpn_history_reason_recovery();
		default:
			return () => m.m_freevpn_history_reason_other();
	}
}

export function formErrorText(code: WarpFormErrorCode): UiText {
	switch (code) {
		case 'endpoint_required':
			return () => m.m_freevpn_validation_endpoint_required();
		case 'endpoint_invalid':
			return () => m.m_freevpn_validation_endpoint_invalid();
		case 'name_invalid':
			return () => m.m_freevpn_validation_name_invalid();
		case 'address_invalid':
			return () => m.m_freevpn_validation_address_invalid();
		case 'colo_invalid':
			return () => m.m_freevpn_validation_colo_invalid();
		case 'target_required':
			return () => m.m_freevpn_validation_target_required();
		case 'protocol_invalid':
			return () => m.m_freevpn_validation_protocol_invalid();
		case 'mode_invalid':
			return () => m.m_freevpn_validation_mode_invalid();
		case 'awg_jc_invalid':
			return () => m.m_freevpn_validation_awg_jc_invalid();
		case 'awg_jmin_invalid':
			return () => m.m_freevpn_validation_awg_jmin_invalid();
		case 'awg_jmax_invalid':
			return () => m.m_freevpn_validation_awg_jmax_invalid();
		case 'awg_content_padding_invalid':
			return () => m.m_freevpn_validation_awg_content_padding_invalid();
		case 'awg_signature_invalid':
			return () => m.m_freevpn_validation_awg_signature_invalid();
		case 'awg_field_invalid':
			return () => m.m_freevpn_validation_awg_field_invalid();
		case 'profile_name_invalid':
			return () => m.m_freevpn_validation_profile_name_invalid();
		case 'profile_target_required':
			return () => m.m_freevpn_validation_profile_target_required();
		case 'profile_filters_invalid':
			return () => m.m_freevpn_validation_profile_filters_invalid();
		case 'proton_route_pair_required':
			return () => m.m_freevpn_validation_proton_route_pair_required();
		case 'proton_ifname_invalid':
			return () => m.m_freevpn_validation_ifname_invalid();
		case 'proton_dns_invalid':
			return () => m.m_freevpn_validation_proton_dns_invalid();
	}
}

export function scannerFormErrorText(code: ScannerFormErrorCode): UiText {
	switch (code) {
		case 'scan_filters_invalid':
			return () => m.m_freevpn_validation_scan_filters_invalid();
		case 'scan_max_hits_invalid':
			return () => m.m_freevpn_validation_scan_max_hits_invalid();
		case 'scan_max_candidates_invalid':
			return () => m.m_freevpn_validation_scan_max_candidates_invalid();
		case 'scan_timeout_invalid':
			return () => m.m_freevpn_validation_scan_timeout_invalid();
		case 'scan_endpoint_invalid':
			return () => m.m_freevpn_validation_scan_endpoint_invalid();
		case 'scan_endpoints_too_many':
			return () => m.m_freevpn_validation_scan_endpoints_too_many();
		case 'ifname_invalid':
			return () => m.m_freevpn_validation_ifname_invalid();
		case 'junk_i1_invalid':
			return () => m.m_freevpn_validation_junk_i1_invalid();
		case 'junk_host_preset_invalid':
			return () => m.m_freevpn_validation_junk_host_preset_invalid();
		case 'junk_domains_invalid':
			return () => m.m_freevpn_validation_junk_domains_invalid();
		case 'junk_attempts_invalid':
			return () => m.m_freevpn_validation_junk_attempts_invalid();
		case 'junk_threshold_invalid':
			return () => m.m_freevpn_validation_junk_threshold_invalid();
		case 'junk_per_subnet_invalid':
			return () => m.m_freevpn_validation_junk_per_subnet_invalid();
	}
}
