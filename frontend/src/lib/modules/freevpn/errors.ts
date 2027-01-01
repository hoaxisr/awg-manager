// Отказы ядра и модуля — словами. Текст сервера не показываем: он всегда на русском и бывает
// с именами полей.
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { LicenseWarning } from './api';

const TEXTS: Record<string, () => string> = {
	'freevpn.invalid_input': m.m_freevpn_err_invalid_input,
	'freevpn.incompatible_protocol': m.m_freevpn_err_incompatible_protocol,
	'freevpn.invalid_license': m.m_freevpn_err_invalid_license,
	'freevpn.not_owned': m.m_freevpn_err_not_owned,
	'freevpn.tunnel_gone': m.m_freevpn_err_tunnel_gone,
	'freevpn.router_refused': m.m_freevpn_err_router_refused,
	'freevpn.tunnel_error': m.m_freevpn_err_tunnel_error,
	'freevpn.not_connected': m.m_freevpn_err_not_connected,
	'freevpn.key_not_renewed': m.m_freevpn_err_key_not_renewed,
	'freevpn.no_account': m.m_freevpn_err_no_account,
	'freevpn.key_in_use': m.m_freevpn_err_key_in_use,
	'freevpn.address_in_use': m.m_freevpn_err_address_in_use,
	'freevpn.token_required': m.m_freevpn_err_token_required,
	'freevpn.license_device_limit': m.m_freevpn_err_license_device_limit,
	'freevpn.conflict': m.m_freevpn_err_conflict,
	'freevpn.scanner_busy': m.m_freevpn_err_scanner_busy,
	'freevpn.run_id_mismatch': m.m_freevpn_err_run_id_mismatch,
	'freevpn.no_working_attempt': m.m_freevpn_err_no_working_attempt,
	'freevpn.no_faster_server': m.m_freevpn_slow_kept,
	'freevpn.scanner_unavailable': m.m_freevpn_err_scanner_unavailable,
	'freevpn.scan_route_unavailable': m.m_freevpn_err_scan_route_unavailable,
	'freevpn.rate_limited': m.m_freevpn_err_rate_limited,
	'freevpn.upstream_error': m.m_freevpn_err_upstream_error,
	'freevpn.tunnels_unavailable': m.m_freevpn_err_tunnels_unavailable,
	'freevpn.outcome_unknown': m.m_freevpn_err_outcome_unknown,
	'freevpn.storage_error': m.m_freevpn_err_storage_error,
	'freevpn.ping_failed': m.m_freevpn_err_ping_failed,
	'freevpn.proton_rate_limited': m.m_freevpn_err_proton_rate_limited,
	'freevpn.proton_upstream_error': m.m_freevpn_err_proton_upstream_error,
	'freevpn.proton_spoofed': m.m_freevpn_err_proton_spoofed,
	'freevpn.proton_no_session': m.m_freevpn_err_proton_no_session,
	'freevpn.proton_key_expired': m.m_freevpn_err_proton_key_expired,
	'freevpn.proton_need_key': m.m_freevpn_err_proton_need_key,
	'freevpn.proton_clock_skew': m.m_freevpn_err_proton_clock_skew,
	'freevpn.proton_renew_failed': m.m_freevpn_err_proton_renew_failed,
	'freevpn.proton_servers_refresh_failed': m.m_freevpn_err_proton_servers_refresh_failed,
	'freevpn.proton_servers_empty': m.m_freevpn_err_proton_servers_empty,
	invalid_body: m.m_freevpn_err_invalid_input,
	conflict: m.m_freevpn_err_conflict,
	not_found: m.m_freevpn_err_not_found,
	unavailable: m.m_freevpn_err_unavailable,
	module_unavailable: m.m_freevpn_err_module_unavailable,
	ndms_rejected: m.m_freevpn_err_ndms_rejected,
	ndms_timeout: m.m_freevpn_err_ndms_timeout,
	router_unavailable: m.m_freevpn_err_router_unavailable,
};

/** Текст по коду отказа — в том числе из `getWarp.errorCode`, где ошибка приходит без `ApiError`. */
export function errorText(code: string): string {
	return (TEXTS[code] ?? m.m_freevpn_err_unknown)();
}

export function apiErrorMessage(e: unknown): string {
	// Этот текст собрал сам транспорт, на языке панели.
	if (e instanceof ApiError) return e.code === 'bad_response' ? e.message : errorText(e.code);
	// fetch без ответа.
	if (e instanceof TypeError) return m.m_freevpn_err_network();
	return m.m_freevpn_err_unknown();
}

/** Тот же текст после двоеточия: с маленькой буквы, если это не название. */
export function errorReason(e: unknown): string {
	const text = apiErrorMessage(e);
	return /^(Cloudflare|Proton|\p{Lu}{2})/u.test(text) ? text : text.charAt(0).toLowerCase() + text.slice(1);
}

const WARNINGS: Record<LicenseWarning, () => string> = {
	device_limit: m.m_freevpn_warn_device_limit,
	invalid_key: m.m_freevpn_warn_invalid_key,
	not_applied: m.m_freevpn_warn_not_applied,
	unverified: m.m_freevpn_warn_unverified,
	free_tier: m.m_freevpn_warn_free_tier,
	no_key: m.m_freevpn_warn_no_key,
};

/** Подключение получено, но не с тем тарифом. */
export function warningText(code: LicenseWarning): string {
	return (WARNINGS[code] ?? m.m_freevpn_warn_not_applied)();
}
