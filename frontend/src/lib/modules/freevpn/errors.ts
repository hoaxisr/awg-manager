import { m } from '$lib/i18n';
import { FreevpnApiError, type LicenseWarning } from './api';

// Разбор ошибок API модуля freevpn (WARP):
// - различает конкретные коды 409 (не сводит всё к «Модуль занят» — п. 20);
// - для сетевых отказов upstream показывает реальную причину из stderr загрузчика (п. 19).

function cleanServerMessage(raw: string): string {
	return raw.replace(/[\x00-\x1f\x7f]+/g, ' ').trim();
}

function codeMessage(code: string, serverMessage: string): string | null {
	switch (code.trim().toLowerCase()) {
		case 'invalid_body':
		case 'invalid_input':
		case 'freevpn.invalid_input':
		case 'body_too_large':
			return serverMessage || m.m_freevpn_err_invalid_input();
		case 'freevpn.incompatible_protocol':
			return m.warpscout_modal_native_wg_warn();
		case 'freevpn.invalid_license':
			return m.m_freevpn_err_invalid_license();
		case 'freevpn.not_owned':
			return m.m_freevpn_err_not_owned();
		case 'version_mismatch':
			return m.m_freevpn_err_version_mismatch();
		case 'freevpn.no_account':
			return m.warpscout_err_no_account();
		case 'freevpn.key_in_use':
			return m.m_freevpn_err_key_in_use();
		case 'freevpn.address_in_use':
			return m.m_freevpn_err_address_in_use();
		case 'freevpn.token_required':
			return m.m_freevpn_err_token_required();
		case 'freevpn.license_device_limit':
			return m.m_freevpn_err_license_device_limit();
		case 'freevpn.conflict':
		case 'conflict':
			return serverMessage || m.m_freevpn_err_conflict();
		case 'busy':
		case 'operation_in_progress':
			return m.warpscout_err_op_in_progress();
		case 'rate_limited':
		case 'freevpn.rate_limited':
			return m.m_freevpn_err_rate_limited();
		case 'freevpn.upstream_error':
			return serverMessage
				? m.m_freevpn_err_upstream_reason({ reason: serverMessage })
				: m.m_freevpn_err_upstream();
		case 'freevpn.tunnels_unavailable':
			return m.m_freevpn_err_tunnels_unavailable();
		case 'unavailable':
		case 'module_unavailable':
		case 'not_found':
			return m.m_freevpn_err_unavailable();
		case 'internal':
		case 'freevpn.storage_error':
			return m.m_freevpn_err_storage();
		case 'invalid_response':
			return m.m_freevpn_err_invalid_response();
		default:
			return null;
	}
}

function statusFallback(status: number, serverMessage: string): string {
	switch (status) {
		case 400:
			return serverMessage || m.m_freevpn_err_invalid_input();
		case 403:
			return m.m_freevpn_err_not_owned();
		case 404:
		case 503:
			return m.m_freevpn_err_unavailable();
		case 409:
			return serverMessage || m.m_freevpn_err_conflict();
		case 429:
			return m.m_freevpn_err_rate_limited();
		case 500:
			return m.m_freevpn_err_storage();
		case 502:
		case 504:
			return serverMessage
				? m.m_freevpn_err_upstream_reason({ reason: serverMessage })
				: m.m_freevpn_err_upstream();
		default:
			return serverMessage || m.m_freevpn_err_unknown();
	}
}

/** Текст ошибки для inline-сообщений и уведомлений. */
export function apiErrorMessage(e: unknown): string {
	if (e instanceof FreevpnApiError) {
		const msg = cleanServerMessage(e.message);
		return codeMessage(e.code, msg) ?? statusFallback(e.status, msg);
	}
	if (e instanceof TypeError) return m.m_freevpn_err_network();
	if (e instanceof Error && cleanServerMessage(e.message)) {
		return cleanServerMessage(e.message);
	}
	return m.m_freevpn_err_unknown();
}

/**
 * Причина для `notifyActionFailure` и `LoadError`: понятный текст в заголовке,
 * а если сервер прислал дополнительное пояснение — оно сохраняется в `cause`.
 */
export function warpErrorCause(e: unknown): Error {
	const text = apiErrorMessage(e);
	const lower = text.length > 0 ? text.charAt(0).toLowerCase() + text.slice(1) : m.m_freevpn_err_unknown();
	if (e instanceof FreevpnApiError) {
		const serverMsg = cleanServerMessage(e.message);
		if (serverMsg && serverMsg.toLowerCase() !== text.toLowerCase() && !text.includes(serverMsg)) {
			return new Error(lower, { cause: new Error(serverMsg) });
		}
	}
	return new Error(lower);
}

export function licenseWarningMessage(warning: LicenseWarning): string {
	switch (warning) {
		case 'device_limit':
			return m.warpscout_license_warn_device_limit();
		case 'invalid_key':
			return m.warpscout_license_warn_invalid_key();
		case 'not_applied':
			return m.warpscout_license_warn_not_applied();
		case 'unverified':
			return m.warpscout_license_warn_unverified();
		case 'free_tier':
			return m.warpscout_license_warn_free_tier();
		case 'no_key':
			return m.warpscout_license_warn_no_key();
	}
}
